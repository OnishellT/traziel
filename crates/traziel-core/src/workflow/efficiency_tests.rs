//! Agent context efficiency: what a ticket's agent is told (dependencies only,
//! bounded, the rest by reference), what a retry is told and when retrying
//! stops, what later runs reuse, and the local measure of all of it.
use super::checks::{Case, CaseState, CheckRun, Format, ProcessEnd, Scope};
use super::context::{self, ERROR_CHARS, REPORT_MAX_CHARS};
use super::engine::{Config, Engine, Intent, IntentState};
use super::engine_tests::{engine, fp, no_docs, spec};
use super::facts::{Facts, KnownTest, Prior};
use super::log::{EventLog, MemoryLog};
use super::measure::{self, Measure};
use super::settings::{Role, TestCommand};
use super::ticket::{Handover, Outcome, Status, TicketSpec};
use crate::orchestration::{worker_prompt, Finished, Task};
use std::collections::BTreeMap;

fn files(list: &[(&str, &str)]) -> BTreeMap<String, String> {
    list.iter()
        .map(|(p, h)| ((*p).to_string(), (*h).to_string()))
        .collect()
}

/// Dispatches `id` and hands in version `code` with a report.
fn hand_in<L: EventLog>(
    e: &mut Engine<L>,
    id: &str,
    code: &str,
    report: &str,
    listing: &[(&str, &str)],
) {
    e.schedule(20).unwrap();
    let key = e
        .state()
        .intents
        .iter()
        .find(|(_, r)| {
            r.intent.ticket() == id
                && r.state == IntentState::Requested
                && matches!(r.intent, Intent::Dispatch { .. })
        })
        .map(|(k, _)| k.clone())
        .unwrap_or_else(|| panic!("{id} not dispatched"));
    e.complete_intent(&key, Some(&format!("s-{id}")), 21)
        .unwrap();
    let handover = Handover {
        summary: context::summarize(report),
        report: Some(format!("/data/reports/{id}.txt")),
        files: files(listing),
    };
    e.submit_with(id, fp(code), Some(handover), 22).unwrap();
}

/// A ticket handed in and closed by an independent verifier.
fn done<L: EventLog>(e: &mut Engine<L>, id: &str, report: &str) {
    hand_in(e, id, "v1", report, &[]);
    super::engine_tests::pass_all(e, id, &format!("review:{id}"));
    e.close_ticket(id, 25).unwrap();
}

fn pack(e: &Engine<MemoryLog>, id: &str, role: Role) -> context::Package {
    context::package(e.state(), None, id, role).unwrap()
}

fn chain(n: usize) -> Vec<TicketSpec> {
    (1..=n)
        .map(|i| {
            let deps = if i > 1 {
                vec![format!("t{}", i - 1)]
            } else {
                vec![]
            };
            let deps: Vec<&str> = deps.iter().map(String::as_str).collect();
            spec(&format!("t{i}"), &format!("src/t{i}"), &deps)
        })
        .collect()
}

// ----- the package ------------------------------------------------------------

#[test]
fn an_independent_ticket_receives_no_foreign_reports() {
    let mut e = engine(
        MemoryLog::default(),
        no_docs(),
        &[spec("a", "src/a", &[]), spec("x", "src/x", &[])],
    );
    done(&mut e, "a", "FOREIGN-REPORT-OF-A changed the parser");
    let pkg = pack(&e, "x", Role::Implement);
    assert!(pkg.dependencies.is_empty());
    let prompt = pkg.to_prompt();
    assert!(!prompt.contains("FOREIGN-REPORT-OF-A"), "{prompt}");
    assert!(!prompt.contains("/data/reports/a.txt"), "{prompt}");
    let m = pkg.measure(&prompt);
    assert_eq!((m.reports_included, m.reports_referenced), (0, 0));
}

#[test]
fn a_dependent_ticket_receives_only_its_direct_dependencies_and_points_to_the_rest() {
    let mut specs = chain(3);
    specs.push(spec("x", "src/x", &[]));
    let mut e = engine(MemoryLog::default(), no_docs(), &specs);
    for (id, text) in [
        ("t1", "REPORT-ONE"),
        ("t2", "REPORT-TWO"),
        ("x", "REPORT-X"),
    ] {
        done(&mut e, id, text);
    }
    // t2 is done; t3 depends on it directly and on t1 through it.
    let pkg = pack(&e, "t3", Role::Implement);
    let prompt = pkg.to_prompt();
    assert!(prompt.contains("REPORT-TWO"), "{prompt}");
    assert!(!prompt.contains("REPORT-ONE"), "{prompt}");
    assert!(!prompt.contains("REPORT-X"), "{prompt}");
    assert!(prompt.contains("full report of t2: /data/reports/t2.txt"));
    assert!(
        prompt.contains("report of t1 (indirect dependency): /data/reports/t1.txt"),
        "{prompt}"
    );
    assert!(!prompt.contains("/data/reports/x.txt"));
    let m = pkg.measure(&prompt);
    assert_eq!((m.reports_included, m.reports_referenced), (1, 1));
    assert_eq!(m.report_chars, pkg.dependencies[0].chars().count());
}

#[test]
fn a_dependencys_report_is_bounded_whatever_it_said() {
    let mut e = engine(
        MemoryLog::default(),
        no_docs(),
        &[spec("a", "src/a", &[]), spec("b", "src/b", &["a"])],
    );
    done(&mut e, "a", &"x".repeat(12_000));
    let pkg = pack(&e, "b", Role::Implement);
    assert!(pkg.dependencies[0].chars().count() < REPORT_MAX_CHARS + 100);
    assert!(pkg.to_prompt().chars().count() < 4_000);
}

#[test]
fn the_verifier_gets_no_dependency_reports_only_the_pointers() {
    let mut e = engine(
        MemoryLog::default(),
        no_docs(),
        &[spec("a", "src/a", &[]), spec("b", "src/b", &["a"])],
    );
    done(&mut e, "a", "REPORT-A");
    let pkg = pack(&e, "b", Role::Review);
    assert!(pkg.dependencies.is_empty());
    assert!(!pkg.to_prompt().contains("REPORT-A"));
    assert!(pkg.references.contains(&"ticket a (Done)".to_string()));
}

#[test]
fn constraints_and_references_travel_with_the_ticket_that_needs_them() {
    let (_, contract, _) =
        super::engine_tests::contract_with(super::spec::Profile::Medium, super::spec::Level::Low);
    let mut e = engine(
        MemoryLog::default(),
        no_docs(),
        &[spec("a", "src/a", &[]), spec("b", "src/b", &["a"])],
    );
    done(&mut e, "a", "report");
    for (id, scope) in [("a", "src/a"), ("b", "src/b")] {
        let pkg = context::package(e.state(), Some(&contract), id, Role::Implement).unwrap();
        assert!(
            pkg.rules.contains(&"I1: Quotes are escaped".to_string()),
            "{id}: {:?}",
            pkg.rules
        );
        assert_eq!(pkg.scope, [scope]);
        assert!(pkg.references.iter().any(|r| r.starts_with("contract ")));
        let prompt = pkg.to_prompt();
        assert!(
            prompt.contains("report back in at most 10 lines"),
            "{prompt}"
        );
    }
}

// ----- retries ----------------------------------------------------------------

/// Attempt `n` hands in `code`, and the verifier rejects it with `note`.
fn rejected<L: EventLog>(
    e: &mut Engine<L>,
    code: &str,
    listing: &[(&str, &str)],
    note: &str,
    n: u64,
) {
    hand_in(e, "a", code, "attempt report", listing);
    let current = e.state().ticket("a").unwrap().fingerprint().unwrap();
    e.record_verdict("a", &format!("review:s{n}"), false, &current, note, 30 + n)
        .unwrap();
}

#[test]
fn a_retry_is_told_what_changed_since_the_last_attempt_and_the_newest_failure_only() {
    let mut e = engine(MemoryLog::default(), no_docs(), &[spec("a", "src", &[])]);
    rejected(
        &mut e,
        "v1",
        &[("src/a.rs", "h1"), ("src/b.rs", "h1")],
        "first problem",
        1,
    );
    // One attempt so far: nothing to compare against yet.
    assert_eq!(e.state().ticket("a").unwrap().scope_diff, None);
    rejected(
        &mut e,
        "v2",
        &[("src/a.rs", "h2"), ("src/b.rs", "h1"), ("src/c.rs", "h1")],
        "second problem",
        2,
    );
    let pkg = pack(&e, "a", Role::Implement);
    assert!(
        pkg.changes.contains(
            &"since the previous handed-in version: changed src/a.rs; added src/c.rs".to_string()
        ),
        "{:?}",
        pkg.changes
    );
    let errors = pkg.errors.join("\n");
    assert!(errors.contains("second problem"), "{errors}");
    assert!(!errors.contains("first problem"), "{errors}");
    assert!(
        errors.contains("1 earlier, different failure(s)"),
        "{errors}"
    );
}

#[test]
fn a_failure_that_repeats_is_reported_once_with_its_count() {
    let mut e = engine(MemoryLog::default(), no_docs(), &[spec("a", "src", &[])]);
    rejected(&mut e, "v1", &[], "missing escape", 1);
    rejected(&mut e, "v2", &[], "missing escape", 2);
    let errors = pack(&e, "a", Role::Implement).errors.join("\n");
    assert_eq!(errors.matches("missing escape").count(), 1, "{errors}");
    assert!(errors.contains("same failure happened in the 1 attempt(s) before"));
}

#[test]
fn a_long_failure_is_cut_to_the_lines_that_matter() {
    let mut e = engine(MemoryLog::default(), no_docs(), &[spec("a", "src", &[])]);
    let noisy = (0..200)
        .map(|i| format!("line {i} {}", "y".repeat(80)))
        .collect::<Vec<_>>()
        .join("\n");
    rejected(&mut e, "v1", &[], &noisy, 1);
    let errors = pack(&e, "a", Role::Implement).errors.join("\n");
    assert!(
        errors.chars().count() <= ERROR_CHARS + 120,
        "{}",
        errors.chars().count()
    );
}

#[test]
fn the_same_failure_of_the_same_code_stops_the_retries_and_shows_the_blocker() {
    let mut e = engine(MemoryLog::default(), no_docs(), &[spec("a", "src", &[])]);
    rejected(&mut e, "v1", &[], "missing escape", 1);
    assert_eq!(e.state().ticket("a").unwrap().status, Status::Pending);
    // Another chat, another verifier, nothing changed, the same finding.
    rejected(&mut e, "v1", &[], "missing escape", 2);
    let t = e.state().ticket("a").unwrap();
    assert_eq!(t.status, Status::Blocked);
    assert!(t
        .blocked
        .as_deref()
        .unwrap()
        .contains("failed exactly like the one before"));
    let (id, why) = e.state().needs_user()[0];
    assert_eq!(id, "a");
    assert!(why.contains("same error, same inputs, same code"), "{why}");
    assert!(why.contains("missing escape"), "{why}");
    assert!(e.schedule(100).unwrap().is_empty(), "no third attempt");
}

#[test]
fn progress_is_never_mistaken_for_a_loop() {
    // Same error text, but the code changed: that is an attempt that tried something.
    let mut e = engine(MemoryLog::default(), no_docs(), &[spec("a", "src", &[])]);
    rejected(&mut e, "v1", &[], "missing escape", 1);
    rejected(&mut e, "v2", &[], "missing escape", 2);
    assert_eq!(e.state().ticket("a").unwrap().status, Status::Pending);

    // Same code, but a different error: the problem moved.
    let mut e = engine(MemoryLog::default(), no_docs(), &[spec("a", "src", &[])]);
    rejected(&mut e, "v1", &[], "missing escape", 1);
    rejected(&mut e, "v1", &[], "wrong delimiter", 2);
    assert_eq!(e.state().ticket("a").unwrap().status, Status::Pending);

    // Same code and error but other inputs (the tests changed): not the same run.
    let mut e = engine(MemoryLog::default(), no_docs(), &[spec("a", "src", &[])]);
    rejected(&mut e, "v1", &[], "missing escape", 1);
    hand_in(&mut e, "a", "v1", "report", &[]);
    let mut other = fp("v1");
    other.test_config = "changed tests".into();
    e.submit("a", other, 40).unwrap();
    let current = e.state().ticket("a").unwrap().fingerprint().unwrap();
    e.record_verdict("a", "review:s2", false, &current, "missing escape", 41)
        .unwrap();
    assert_eq!(e.state().ticket("a").unwrap().status, Status::Pending);
}

#[test]
fn a_loop_needs_a_version_to_compare_and_the_user_can_still_decide_to_go_on() {
    // Attempts that handed nothing in (a chat that died) are bounded by the retry limit, as before.
    let mut e = engine(
        MemoryLog::default(),
        Config::default(),
        &[spec("a", "src", &[])],
    );
    for _ in 0..2 {
        let intents = e.schedule(20).unwrap();
        e.complete_intent(&intents[0].key(), Some("s"), 21).unwrap();
        e.fail_attempt("a", "chat ended without a result", 22)
            .unwrap();
    }
    assert_eq!(e.state().ticket("a").unwrap().status, Status::Pending);

    // After a stop, the user's retry is not held against the earlier failure.
    let mut e = engine(MemoryLog::default(), no_docs(), &[spec("a", "src", &[])]);
    rejected(&mut e, "v1", &[], "missing escape", 1);
    rejected(&mut e, "v1", &[], "missing escape", 2);
    let escalated = e
        .state()
        .ticket("a")
        .unwrap()
        .escalation
        .as_ref()
        .unwrap()
        .at;
    e.resolve_escalation("a", escalated, super::ticket::Decision::Retry, 50)
        .unwrap();
    rejected(&mut e, "v1", &[], "missing escape", 3);
    assert_eq!(e.state().ticket("a").unwrap().status, Status::Pending);
}

#[test]
fn a_failing_check_counts_in_the_signature_by_its_case_and_error() {
    let fail = |e: &mut Engine<MemoryLog>, summary: &str| {
        e.record_check(
            &e.stamp("a", 30).unwrap(),
            "unit",
            Outcome::Fail,
            None,
            Some("ev/unit.log"),
            Some(summary),
            30,
        )
        .unwrap();
        e.fail_attempt("a", "mandatory checks did not pass", 31)
            .unwrap();
    };
    let mut e = engine(MemoryLog::default(), no_docs(), &[spec("a", "src", &[])]);
    hand_in(&mut e, "a", "v1", "r", &[]);
    fail(&mut e, "csv_quotes: expected 2 got 3");
    hand_in(&mut e, "a", "v1", "r", &[]);
    // The same test fails with another message: not the same failure.
    fail(&mut e, "csv_quotes: expected 2 got 4 and panicked");
    assert_eq!(e.state().ticket("a").unwrap().status, Status::Pending);
    hand_in(&mut e, "a", "v1", "r", &[]);
    // Digits differ (a duration, a count) but the failure is the same one.
    fail(&mut e, "csv_quotes: expected 2 got 4 and panicked");
    assert_eq!(e.state().ticket("a").unwrap().status, Status::Blocked);
}

// ----- discoveries ------------------------------------------------------------

fn known(name: &str, check: &str, failed_before: bool) -> KnownTest {
    KnownTest {
        name: name.into(),
        check: check.into(),
        failing: false,
        failed_before,
        evidence: failed_before.then(|| format!("/logs/{check}.log")),
    }
}

fn bug_fix() -> TicketSpec {
    let mut t = spec("a", "crates/core/src/csv_export.rs", &[]);
    t.title = "Fix quotes escaped wrongly in csv export".into();
    t
}

#[test]
fn what_earlier_runs_found_travels_by_reference_into_the_next_pack() {
    let mut e = engine(MemoryLog::default(), no_docs(), &[bug_fix()]);
    hand_in(&mut e, "a", "v1", "r", &[]);
    let facts = Facts {
        tests: vec![
            known("export::csv_export::escapes_quotes", "unit", true),
            known("export::csv_export::keeps_header", "unit", false),
            known("render::table::draws_borders", "unit", false),
            known("export::json::nested_arrays", "e2e", true),
        ],
        decisions: vec![Prior {
            run: "run0".into(),
            ticket: "t9".into(),
            title: "Csv export always quotes text fields".into(),
            report: Some("/data/reports/t9.txt".into()),
        }],
        commands: vec![TestCommand {
            id: "unit".into(),
            command: "cargo test".into(),
            mandatory: true,
            inputs: vec![],
        }],
    };
    let pkg = context::package_with(e.state(), None, "a", Role::Implement, &facts).unwrap();
    let refs = pkg.references.join("\n");
    assert!(refs.contains("test command unit: cargo test"), "{refs}");
    assert!(
        refs.contains("test that failed before: export::csv_export::escapes_quotes [unit] (log: /logs/unit.log)"),
        "{refs}"
    );
    // A bug fix is pointed to the closest existing tests, by words they share.
    assert!(
        refs.contains("closest existing test: export::csv_export::keeps_header [unit]"),
        "{refs}"
    );
    assert!(!refs.contains("draws_borders"), "{refs}");
    // Failures of a check the ticket does not use are not carried.
    assert!(!refs.contains("nested_arrays"), "{refs}");
    assert!(
        refs.contains("earlier decision Csv export always quotes text fields (run run0, ticket t9): /data/reports/t9.txt"),
        "{refs}"
    );
    // The verifier gets the commands, not the hints for the implementer.
    let review = context::package_with(e.state(), None, "a", Role::Review, &facts).unwrap();
    let refs = review.references.join("\n");
    assert!(refs.contains("test command unit"));
    assert!(!refs.contains("closest existing test") && !refs.contains("earlier decision"));
}

#[test]
fn only_a_fix_is_pointed_to_the_closest_test() {
    let mut feature = spec("a", "crates/core/src/csv_export.rs", &[]);
    feature.title = "Add csv export of quotes".into();
    feature.body = "Add the export".into();
    let mut e = engine(MemoryLog::default(), no_docs(), &[feature]);
    hand_in(&mut e, "a", "v1", "r", &[]);
    let facts = Facts {
        tests: vec![known("export::csv_export::escapes_quotes", "unit", false)],
        ..Facts::default()
    };
    let pkg = context::package_with(e.state(), None, "a", Role::Implement, &facts).unwrap();
    assert!(!pkg.references.join("\n").contains("closest existing test"));
}

fn run_of(check: &str, evidence: &str, cases: &[(&str, CaseState)]) -> CheckRun {
    CheckRun {
        check: check.into(),
        ticket: String::new(),
        reused_from: None,
        command: "cargo test".into(),
        executed: "cargo test".into(),
        cwd: "/p".into(),
        mandatory: true,
        fingerprint: "fp".into(),
        format: Format::Libtest,
        attempt: 1,
        scope: Scope::All,
        state: CaseState::Pass,
        reused: false,
        ended: ProcessEnd::Exited,
        exit_code: Some(0),
        incomplete: None,
        started_at: 1,
        finished_at: 2,
        duration_ms: 1,
        cases: cases
            .iter()
            .map(|(name, state)| Case {
                name: (*name).into(),
                group: false,
                label: (*name).into(),
                state: *state,
                reused: false,
                duration_ms: None,
                failure: None,
                evidence: None,
            })
            .collect(),
        evidence: evidence.into(),
        note: None,
    }
}

#[test]
fn a_finished_run_teaches_the_project_which_tests_exist_and_which_failed() {
    let mut facts = Facts::default();
    assert!(facts.learn(&run_of(
        "unit",
        "/logs/1.log",
        &[("a::x", CaseState::Pass), ("a::y", CaseState::Fail)]
    )));
    // The failing test is remembered with its log, even once it passes again.
    assert!(facts.learn(&run_of("unit", "/logs/2.log", &[("a::y", CaseState::Pass)])));
    let y = facts.tests.iter().find(|k| k.name == "a::y").unwrap();
    assert!(!y.failing && y.failed_before);
    assert_eq!(y.evidence.as_deref(), Some("/logs/1.log"));
    // Nothing new, nothing to rewrite.
    assert!(!facts.learn(&run_of("unit", "/logs/3.log", &[("a::y", CaseState::Pass)])));
    assert_eq!(facts.tests.len(), 2);
}

#[test]
fn the_list_of_tests_is_bounded_and_keeps_the_ones_that_failed() {
    let mut facts = Facts::default();
    facts.learn(&run_of("unit", "/l", &[("flaky", CaseState::Fail)]));
    let many: Vec<(String, CaseState)> = (0..super::facts::MAX_TESTS + 50)
        .map(|i| (format!("t{i}"), CaseState::Pass))
        .collect();
    let many: Vec<(&str, CaseState)> = many.iter().map(|(n, s)| (n.as_str(), *s)).collect();
    facts.learn(&run_of("unit", "/l", &many));
    assert_eq!(facts.tests.len(), super::facts::MAX_TESTS);
    assert!(facts.tests.iter().any(|k| k.name == "flaky"));
}

#[test]
fn facts_survive_in_the_store_and_load_with_the_projects_commands() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(&dir.path().join("traziel.db")).unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    super::facts::learn_run(
        &store,
        &project,
        &run_of("unit", "/l", &[("a::y", CaseState::Fail)]),
    );
    super::facts::learn_decision(
        &store,
        &project,
        Prior {
            run: "r".into(),
            ticket: "t".into(),
            title: "Title".into(),
            report: None,
        },
    );
    let commands = [TestCommand {
        id: "unit".into(),
        command: "x".into(),
        mandatory: true,
        inputs: vec![],
    }];
    let facts = super::facts::load(&store, &project, &commands);
    assert_eq!(
        (
            facts.tests.len(),
            facts.decisions.len(),
            facts.commands.len()
        ),
        (1, 1, 1)
    );
}

#[test]
fn a_test_that_failed_before_and_passes_now_is_recorded_as_a_pair() {
    use super::checks::{HistoryEntry, Registry};
    let dir = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(&dir.path().join("traziel.db")).unwrap();
    let entry = |evidence: &str, failed: &[&str], state: CaseState| HistoryEntry {
        check: "unit".into(),
        ticket: String::new(),
        attempt: 1,
        scope: Scope::All,
        state,
        reused: false,
        ended: ProcessEnd::Exited,
        incomplete: None,
        evidence: evidence.into(),
        at: 1,
        failed: failed.iter().map(|s| (*s).to_string()).collect(),
        passed: 0,
        total: 2,
    };
    let registry = Registry {
        history: vec![
            entry("/logs/1.log", &["a::y", "a::z"], CaseState::Fail),
            entry("/logs/2.log", &[], CaseState::Pass),
        ],
        ..Registry::default()
    };
    let path = super::checks::registry_path(dir.path(), "run1");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_vec(&registry).unwrap()).unwrap();
    let now = run_of(
        "unit",
        "/logs/2.log",
        &[("a::y", CaseState::Pass), ("a::z", CaseState::Fail)],
    );
    let pair = super::grid::fixed_since(&store, "run1", &now).unwrap();
    assert_eq!(
        pair,
        "failed before / passes now: a::y (it failed in /logs/1.log)"
    );
    // Nothing failed before that passes now: no pair.
    let none = run_of("unit", "/logs/2.log", &[("a::q", CaseState::Pass)]);
    assert_eq!(super::grid::fixed_since(&store, "run1", &none), None);
}

#[test]
fn the_pair_reaches_the_pack_as_a_change() {
    let mut e = engine(MemoryLog::default(), no_docs(), &[spec("a", "src", &[])]);
    hand_in(&mut e, "a", "v1", "r", &[]);
    e.record_check(
        &e.stamp("a", 30).unwrap(),
        "unit",
        Outcome::Pass,
        None,
        Some("ev/unit.log"),
        Some("failed before / passes now: a::y (it failed in /logs/1.log)"),
        30,
    )
    .unwrap();
    let pkg = pack(&e, "a", Role::Review);
    assert!(pkg.changes.contains(
        &"check unit: failed before / passes now: a::y (it failed in /logs/1.log)".to_string()
    ));
    assert!(pkg.errors.is_empty());
}

// ----- measure ----------------------------------------------------------------

fn chain_tasks(n: usize) -> Vec<Task> {
    (1..=n)
        .map(|i| Task {
            id: format!("task-{i}"),
            title: format!("Assignment {i}"),
            prompt: "Work".into(),
            files: vec![format!("src/{i}")],
            depends_on: if i > 1 {
                vec![format!("task-{}", i - 1)]
            } else {
                vec![]
            },
        })
        .collect()
}

fn finished_of(tasks: &[Task], reports: &[String]) -> Vec<Finished> {
    tasks
        .iter()
        .zip(reports)
        .map(|(t, r)| Finished {
            id: t.id.clone(),
            title: t.title.clone(),
            report: r.clone(),
            depends_on: t.depends_on.clone(),
            path: Some(format!("/reports/{}.txt", t.id)),
        })
        .collect()
}

/// The prompt the Orchestrator sent before: every finished report, in full.
fn legacy_prompt(task: &Task, previous: &str) -> String {
    format!(
        "You are completing assignment {} in a Traziel orchestration.\n{}\n\n{}\n\nWrite only within these project-relative scopes: {}. Other agents may work in this checkout; preserve their changes and do not reset the repository. If you need a change outside your scopes, report the blocker. Run focused checks and report your changes, validation and any remaining issues.\n\nDependency reports:\n{}",
        task.id,
        task.title,
        task.prompt,
        task.files.join(", "),
        previous
    )
}

#[test]
fn a_chain_of_twelve_sends_eleven_report_copies_instead_of_sixty_six() {
    let tasks = chain_tasks(12);
    // An ordinary report: a short paragraph of what changed.
    let reports: Vec<String> = (1..=12)
        .map(|i| {
            format!(
                "Task {i}: changed module {i}. {}",
                "It now validates its input and returns early. ".repeat(10)
            )
        })
        .collect();
    let (mut old_copies, mut included, mut referenced) = (0, 0, 0);
    let (mut old_chars, mut new_chars) = (0, 0);
    eprintln!("| task | old copies | new copies | old prompt chars | new prompt chars |");
    for (k, task) in tasks.iter().enumerate() {
        let done = finished_of(&tasks[..k], &reports[..k]);
        // What the old dispatch did: every task got every report finished so far.
        let previous = done
            .iter()
            .map(|f| format!("{}: {}", f.title, f.report))
            .collect::<Vec<_>>()
            .join("\n\n");
        let old = legacy_prompt(task, &previous).chars().count();
        let (prompt, m) = worker_prompt(task, &done);
        eprintln!(
            "| {} | {k} | {} | {old} | {} |",
            task.id, m.reports_included, m.chars
        );
        assert_eq!(m.reports_included, usize::from(k > 0));
        assert_eq!(m.chars, prompt.chars().count());
        (old_copies, included, referenced) = (
            old_copies + k,
            included + m.reports_included,
            referenced + m.reports_referenced,
        );
        (old_chars, new_chars) = (old_chars + old, new_chars + m.chars);
    }
    eprintln!("| total | {old_copies} | {included} | {old_chars} | {new_chars} |");
    assert_eq!(old_copies, 66);
    assert_eq!(included, 11);
    // The other 55 reports are named with where they are, not copied.
    assert_eq!(referenced, 55);
    assert!(new_chars < old_chars);
}

/// The first four notes of the design document, as the research used them.
fn design_notes() -> Vec<String> {
    let text = include_str!("../../../../docs/native/engineering-workflow.md");
    let tail = text.split("## Estado de las tareas").last().unwrap();
    let mut notes: BTreeMap<u32, String> = BTreeMap::new();
    for line in tail.lines() {
        if let Some(n) = line
            .strip_prefix("- **task-")
            .and_then(|r| r.split_once("**"))
            .and_then(|(n, _)| n.parse::<u32>().ok())
            .filter(|n| *n <= 4)
        {
            notes.entry(n).or_insert_with(|| line.to_string());
        }
    }
    notes.into_values().collect()
}

#[test]
fn the_design_note_chain_sends_fewer_characters_with_direct_dependencies_only() {
    let notes = design_notes();
    assert_eq!(notes.len(), 4);
    let lens: Vec<usize> = notes.iter().map(|n| n.chars().count()).collect();
    // Old dispatch: task k got the notes of tasks 1..k-1. New: only task k-1.
    let all: usize = (0..4).map(|i| lens[..i].iter().sum::<usize>()).sum();
    let direct: usize = lens[..3].iter().sum();
    assert!(direct < all);
    let tasks = chain_tasks(4);
    let mut sent = 0;
    let mut sent_unbounded = 0;
    for k in 1..4 {
        let done = finished_of(&tasks[..k], &notes[..k]);
        let (_, m) = worker_prompt(&tasks[k], &done);
        sent += m.report_chars;
        sent_unbounded += notes[k - 1].chars().count();
    }
    // The research's numbers, when the first notes are the ones it measured.
    assert_eq!(sent_unbounded, direct);
    // Bounding each summary can only reduce what is sent further.
    assert!(sent <= direct, "{sent} vs {direct}");
    assert!(sent < all);
    eprintln!("design notes: old {all} chars, direct {direct} chars, direct bounded {sent} chars");
}

#[test]
fn the_measure_of_each_dispatch_is_kept_per_ticket() {
    let dir = tempfile::tempdir().unwrap();
    let entry = |ticket: &str, attempt: u32, m: Measure| measure::Entry {
        ticket: ticket.into(),
        role: "implement".into(),
        attempt,
        measure: m,
    };
    let first = Measure::of("prompt text", &["abc", "de"], 3);
    assert_eq!(
        first,
        Measure {
            chars: 11,
            reports_included: 2,
            report_chars: 5,
            reports_referenced: 3
        }
    );
    measure::record(dir.path(), "run1", &entry("a", 1, first.clone())).unwrap();
    measure::record(dir.path(), "run1", &entry("b", 2, Measure::default())).unwrap();
    let kept = measure::load(dir.path(), "run1");
    assert_eq!(kept.len(), 2);
    assert_eq!(
        (kept[0].ticket.as_str(), kept[0].attempt, &kept[0].measure),
        ("a", 1, &first)
    );
    assert!(measure::load(dir.path(), "other").is_empty());
}

// ----- resume -----------------------------------------------------------------

#[test]
fn the_resume_lists_the_decision_that_holds_back_most_then_what_can_continue() {
    let mut e = engine(
        MemoryLog::default(),
        no_docs(),
        &[
            spec("a", "src/a", &[]),
            spec("b", "src/b", &["a"]),
            spec("c", "src/c", &["b"]),
            spec("d", "src/d", &[]),
        ],
    );
    assert_eq!(
        super::report::resume(e.state()),
        ["Can continue now: a, d"],
        "nothing is blocked yet"
    );
    rejected_on(&mut e, "a");
    let lines = super::report::resume(e.state());
    assert!(lines[0].starts_with("Decision needed: a, "), "{lines:?}");
    assert!(lines[0].contains("holds back 2 more"), "{lines:?}");
    assert!(
        lines.contains(&"In progress or in review: d".to_string()),
        "{lines:?}"
    );
    assert!(super::report::render(e.state()).contains("## Where it stands"));
}

/// Fails ticket `id` twice in the same way so that it escalates.
fn rejected_on(e: &mut Engine<MemoryLog>, id: &str) {
    for n in 1..=2u64 {
        hand_in(e, id, "v1", "report", &[]);
        let current = e.state().ticket(id).unwrap().fingerprint().unwrap();
        e.record_verdict(
            id,
            &format!("review:s{n}"),
            false,
            &current,
            "same finding",
            30 + n,
        )
        .unwrap();
    }
}
