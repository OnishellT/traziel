//! Organization and parallelism: one derived state per ticket (a finished
//! agent turn is never Done), file-level reservation, what holds back the
//! most tickets, the summary for coming back, and the bug-fix baseline.
use super::engine::{Config, Intent, IntentState};
use super::engine_tests::{engine, engine_with, fp, implement, no_docs, pass_all, spec};
use super::log::MemoryLog;
use super::resume;
use super::settings::Role;
use super::spec::{Level, Profile};
use super::ticket::{Baseline, Outcome, Status};
use super::work::Work;
use crate::orchestration::outside_scope;
use crate::store::Store;
use std::path::Path;

fn dispatched(e: &mut super::engine::Engine<MemoryLog>) -> Vec<String> {
    e.schedule(20)
        .unwrap()
        .iter()
        .filter_map(|i| match i {
            Intent::Dispatch { ticket, .. } => Some(ticket.clone()),
            _ => None,
        })
        .collect()
}

// ----- one authority -------------------------------------------------------------

#[test]
fn a_finished_agent_turn_hands_in_and_only_the_engine_makes_it_done() {
    let mut e = engine(
        MemoryLog::default(),
        no_docs(),
        &[spec("a", "src/a.rs", &[])],
    );
    let work = |e: &super::engine::Engine<MemoryLog>| e.state().ticket("a").unwrap().work();
    assert_eq!(work(&e), Work::Queued);
    e.schedule(20).unwrap();
    e.complete_intent("dispatch:a:1", Some("s1"), 21).unwrap();
    assert_eq!(work(&e), Work::Working);

    // The agent's turn ended: its version is handed in, nothing more.
    e.submit("a", fp("v1"), 22).unwrap();
    assert_eq!(work(&e), Work::HandedIn);
    assert_eq!(work(&e).summary_status(), "handed");
    assert_ne!(work(&e).summary_status(), "completed");
    assert_eq!(work(&e).label(), "Checks pending");

    // A failing mandatory check keeps it handed in.
    e.record_check(
        &e.stamp("a", 23).unwrap(),
        "unit",
        Outcome::Fail,
        None,
        Some("ev/unit.log"),
        None,
        23,
    )
    .unwrap();
    assert_eq!(work(&e), Work::HandedIn);
    // Checks passed: a verifier decides; still not done.
    e.record_check(
        &e.stamp("a", 24).unwrap(),
        "unit",
        Outcome::Pass,
        None,
        Some("ev/unit.log"),
        None,
        24,
    )
    .unwrap();
    assert_eq!(work(&e), Work::InReview);
    assert_eq!(work(&e).summary_status(), "review");
    // Only the close, behind the gate, says verified.
    pass_all(&mut e, "a", "review:a");
    assert_eq!(work(&e), Work::InReview);
    e.close_ticket("a", 25).unwrap();
    assert_eq!(work(&e), Work::Verified);
    assert_eq!(work(&e).summary_status(), "completed");
    assert_eq!(work(&e).label(), "Verified");
}

#[test]
fn a_new_version_is_handed_in_again_until_its_checks_pass() {
    let mut e = engine(
        MemoryLog::default(),
        no_docs(),
        &[spec("a", "src/a.rs", &[])],
    );
    implement(&mut e, "a", "s1", "v1");
    pass_all(&mut e, "a", "review:a");
    assert_eq!(e.state().ticket("a").unwrap().work(), Work::InReview);
    // Another version replaces it before the close: results of the old one
    // do not make the new one checked, and the ticket says so.
    e.submit("a", fp("v2"), 30).unwrap();
    assert_eq!(e.state().ticket("a").unwrap().work(), Work::OtherVersion);
    // With no result at all for an older version it is plainly pending.
    let mut e = engine(
        MemoryLog::default(),
        no_docs(),
        &[spec("a", "src/a.rs", &[])],
    );
    implement(&mut e, "a", "s1", "v1");
    e.submit("a", fp("v2"), 30).unwrap();
    assert_eq!(e.state().ticket("a").unwrap().work(), Work::HandedIn);
}

// ----- file-level reservation ------------------------------------------------------

#[test]
fn siblings_on_different_files_of_one_crate_run_together_and_overlaps_wait() {
    let run = |scopes: &[&str]| {
        let tickets: Vec<_> = scopes
            .iter()
            .enumerate()
            .map(|(i, s)| spec(&format!("t{i}"), s, &[]))
            .collect();
        let config = Config {
            max_agents: 4,
            ..no_docs()
        };
        let mut e = engine_with(
            MemoryLog::default(),
            config,
            &tickets,
            Profile::Medium,
            Level::Low,
        );
        dispatched(&mut e)
    };
    // Same directory, different files: not widened to the crate or module.
    assert_eq!(
        run(&["src/a.rs", "src/b.rs", "tests/x.rs"]),
        ["t0", "t1", "t2"]
    );
    // The same file written two ways is one file.
    assert_eq!(run(&["src/a.rs", "./src//a.rs"]), ["t0"]);
    // A directory holds every file below it.
    assert_eq!(run(&["src/a.rs", "src"]), ["t0"]);
    assert_eq!(run(&["src/a.rs", "src/b.rs", "src"]), ["t0", "t1"]);
}

#[test]
fn files_edited_outside_the_declared_scope_are_found() {
    let scope = vec!["src/a.rs".to_string(), "docs".to_string()];
    // `/p` names no drive on Windows, where it is not a whole path.
    let root = if cfg!(windows) { "C:/p" } else { "/p" };
    let (a, b) = (format!("{root}/src/a.rs"), format!("{root}/src/b.rs"));
    let touched = |paths: &[&str]| {
        outside_scope(
            Path::new(root),
            &scope,
            &paths.iter().map(|p| (*p).to_string()).collect::<Vec<_>>(),
        )
    };
    // Inside: the file itself (absolute or relative) and anything under a folder.
    assert!(touched(&[&a, "src/a.rs", "./src/a.rs", "docs/x/y.md"]).is_empty());
    // Outside: a sibling file, listed once, relative to the project.
    assert_eq!(touched(&[&b, "src/b.rs", "src/a.rs"]), ["src/b.rs"]);
    // Not about the project: another folder entirely.
    let elsewhere = if cfg!(windows) { "C:/tmp/x" } else { "/tmp/x" };
    assert!(touched(&[elsewhere]).is_empty());
    // A name that may be the same file on a case-insensitive disk is not
    // certain, so it is reported.
    assert_eq!(touched(&["src/A.rs"]), ["src/A.rs"]);
    // No declared scope, nothing to be outside of.
    assert!(outside_scope(Path::new(root), &[], &["src/b.rs".to_string()]).is_empty());
}

// ----- what holds back the most -----------------------------------------------------

fn ranked(e: &super::engine::Engine<MemoryLog>) -> Vec<(String, usize)> {
    e.state()
        .blockers()
        .into_iter()
        .map(|b| (b.ticket, b.held_back))
        .collect()
}

#[test]
fn blockers_are_ranked_by_the_unfinished_tickets_they_hold_back() {
    let mut e = engine(
        MemoryLog::default(),
        no_docs(),
        &[
            spec("a", "src/a", &[]),
            spec("b", "src/b", &["a"]),
            spec("c", "src/c", &["a"]),
            spec("d", "src/d", &["b"]),
            spec("e", "src/e", &[]),
            spec("f", "src/f", &["e"]),
        ],
    );
    // a holds back b, c and d (one of them only through b); b holds back d;
    // e holds back f. d, c and f hold nothing back.
    assert_eq!(
        ranked(&e),
        [("a".into(), 3), ("b".into(), 1), ("e".into(), 1)]
    );
    assert_eq!(e.state().held_back("a"), 3);
    assert_eq!(e.state().held_back("d"), 0);

    // Among equals the one that waits for the user comes first.
    e.schedule(20).unwrap();
    e.complete_intent("dispatch:e:1", Some("s9"), 21).unwrap();
    e.environment_blocked("e", "quota reached", 22).unwrap();
    assert_eq!(
        ranked(&e),
        [("a".into(), 3), ("e".into(), 1), ("b".into(), 1)]
    );
    assert!(e.state().blockers()[1].needs_user);

    // A finished ticket holds nothing back and is no blocker.
    let mut done = engine(
        MemoryLog::default(),
        no_docs(),
        &[spec("a", "src/a", &[]), spec("b", "src/b", &["a"])],
    );
    implement(&mut done, "a", "s1", "v1");
    pass_all(&mut done, "a", "review:a");
    done.close_ticket("a", 30).unwrap();
    assert!(ranked(&done).is_empty());
}

// ----- coming back ------------------------------------------------------------------

#[test]
fn the_summary_says_what_changed_since_last_seen_and_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("native.sqlite3");
    let project = Path::new("/p");
    let first;
    {
        let store = Store::open(&db).unwrap();
        let mut e = super::engine_tests::engine_with(
            &store,
            no_docs(),
            &[
                spec("a", "src/a", &[]),
                spec("b", "src/b", &["a"]),
                spec("c", "src/c", &["b"]),
            ],
            Profile::Medium,
            Level::Low,
        );
        implement(&mut e, "a", "s1", "v1");
        let seen = resume::since_last_seen(&store, project).unwrap().unwrap();
        // The first time: everything of the open run counts.
        assert_eq!(seen.since, 0);
        assert!(seen.changed.contains(&("new", 3)));
        assert!(seen.changed.contains(&("handed in", 1)));
        first = seen.last;
        // Shown once: asking again says nothing of what was already shown.
        let again = resume::since_last_seen(&store, project).unwrap();
        assert!(again.is_none_or(|r| r.changed.is_empty()));

        // Work goes on while the user is away.
        pass_all(&mut e, "a", "review:a");
        e.close_ticket("a", 40).unwrap();
        e.schedule(41).unwrap();
        e.complete_intent("dispatch:b:1", Some("s2"), 42).unwrap();
        e.environment_blocked("b", "quota reached", 43).unwrap();
    }
    // The app restarts: the marker was kept in the store.
    let store = Store::open(&db).unwrap();
    let back = resume::since_last_seen(&store, project).unwrap().unwrap();
    assert_eq!(back.since, first);
    assert!(back.last > first);
    assert_eq!(
        back.changed,
        [("need you", 1), ("verified", 1)],
        "only what happened since: the earlier hand-in and the new tickets are not repeated"
    );
    assert!(back.top[0].starts_with("b needs you"));
    assert_eq!(back.top[1], "a verified");
    // The decision that waits, with what it holds back, and the next step.
    assert_eq!(back.decisions.len(), 1);
    assert!(back.decisions[0].starts_with("b, ") && back.decisions[0].contains("quota reached"));
    assert!(back.decisions[0].contains("holds back 1"));
    assert_eq!(back.next.as_deref(), Some("unblock b (holds back 1)"));
    assert!(back
        .brief()
        .contains("Since you were last here: 1 need you, 1 verified"));
}

#[test]
fn the_next_step_is_the_unblock_that_frees_the_most() {
    let mut e = engine(
        MemoryLog::default(),
        no_docs(),
        &[
            spec("a", "src/a", &[]),
            spec("b", "src/b", &["a"]),
            spec("c", "src/c", &["a"]),
        ],
    );
    e.schedule(20).unwrap();
    e.complete_intent("dispatch:a:1", Some("s1"), 21).unwrap();
    e.environment_blocked("a", "no network", 22).unwrap();
    let events = e.events_since(0).unwrap();
    let state = e.state().clone();
    let summary = resume::summarize(&[(state, events)], 0);
    assert_eq!(summary.next.as_deref(), Some("unblock a (holds back 2)"));
    assert!(summary.decisions[0].contains("holds back 2"));
}

// ----- the bug-fix baseline ------------------------------------------------------------

fn fix_spec() -> super::ticket::TicketSpec {
    let mut s = spec("a", "src/csv.rs", &[]);
    s.title = "Fix the CSV export header".into();
    s.body = "The header row is wrong.".into();
    s
}

fn baseline(outcome: Outcome, failed: &[&str]) -> Baseline {
    Baseline {
        outcome,
        failed: failed.iter().map(|s| (*s).into()).collect(),
        evidence: Some("/data/baseline.log".into()),
    }
}

fn prompt(e: &super::engine::Engine<MemoryLog>) -> String {
    super::context::package(e.state(), None, "a", Role::Implement)
        .unwrap()
        .to_prompt()
}

#[test]
fn a_fix_is_told_to_reproduce_first_and_what_the_baseline_showed() {
    let mut e = engine(MemoryLog::default(), no_docs(), &[fix_spec()]);
    // Without a baseline the instruction is to reproduce, and says nothing ran.
    let none = prompt(&e);
    assert!(none.contains("Fix protocol:"));
    assert!(none.contains("Reproduce first"));
    assert!(none.contains("No check was run on the code before your change."));

    // A baseline that failed names the tests and the log.
    e.record_baseline("a", "unit", baseline(Outcome::Fail, &["csv::header"]), 19)
        .unwrap();
    let failed = prompt(&e);
    assert!(failed.contains("check unit FAILED: csv::header (log: /data/baseline.log)"));
    assert!(!failed.contains("No check was run"));

    // One that passed asks for a test that distinguishes the defect, or a reason.
    let mut e = engine(MemoryLog::default(), no_docs(), &[fix_spec()]);
    e.record_baseline("a", "unit", baseline(Outcome::Pass, &[]), 19)
        .unwrap();
    let passed = prompt(&e);
    assert!(passed.contains("already PASSED"));
    assert!(
        passed.contains("Add a test that fails without your fix, or document in your report why")
    );

    // Not a fix: no protocol, no baseline instruction.
    let mut plain = spec("a", "src/csv.rs", &[]);
    plain.title = "Add a footer".into();
    plain.body = "Add it.".into();
    let e = engine(MemoryLog::default(), no_docs(), &[plain]);
    assert!(!prompt(&e).contains("Fix protocol"));
}

#[test]
fn a_baseline_is_taken_before_the_change_never_after_and_never_twice() {
    let mut e = engine(MemoryLog::default(), no_docs(), &[fix_spec()]);
    let b = baseline(Outcome::Fail, &["csv::header"]);
    e.record_baseline("a", "unit", b.clone(), 19).unwrap();
    let before = e.events_since(0).unwrap().len();
    e.record_baseline("a", "unit", b.clone(), 19).unwrap();
    assert_eq!(e.events_since(0).unwrap().len(), before, "kept once");
    assert!(e.record_baseline("a", "nope", b.clone(), 19).is_err());
    // The baseline is not a result of the ticket: its gate is untouched.
    assert!(e.state().ticket("a").unwrap().checks.is_empty());
    implement(&mut e, "a", "s1", "v1");
    let late = e.record_baseline("a", "unit", baseline(Outcome::Pass, &[]), 30);
    assert!(late
        .unwrap_err()
        .contains("already has a version handed in"));
    assert_eq!(e.state().ticket("a").unwrap().status, Status::InReview);
    let _ = IntentState::Requested;
}
