use super::context;
use super::contract::{ApprovalLog, ApprovalRole, Body, Contract, Request, Requirement, Rule};
use super::engine::{Config, Engine, Event, Impact, Intent, IntentState, Reason};
use super::log::{EventLog, MemoryLog};
use super::phase::Phase;
use super::report;
use super::settings::Role;
use super::spec::{Level, Profile};
use super::spec_tests;
use super::template;
use super::ticket::{CheckSpec, Fingerprints, JiraRef, Outcome, Status, TicketSpec};
use crate::store::Store;

fn contract() -> (Request, Contract, ApprovalLog) {
    contract_with(Profile::Small, Level::Low)
}

/// A lint-clean contract; the profile follows its complexity.
pub(super) fn contract_with(profile: Profile, risk: Level) -> (Request, Contract, ApprovalLog) {
    let request = Request::new("/p", "Export to CSV", 1);
    let body = Body {
        will_do: vec!["CSV export".into()],
        how_checked: vec!["unit tests".into()],
        out_of_scope: vec![],
        requirements: vec![Requirement {
            id: "R1".into(),
            text: "Rows export as CSV".into(),
            source: "user".into(),
        }],
        spec: spec_tests::clean_spec(profile, risk),
    };
    let rules = vec![Rule {
        id: "I1".into(),
        text: "Quotes are escaped".into(),
    }];
    let contract =
        Contract::draft(&request, "design:s0", body, rules, &template::builtin(), 2).unwrap();
    let mut log = ApprovalLog::default();
    log.approve(&contract, ApprovalRole::Reviewer, "review:r0", 3)
        .unwrap();
    log.approve(&contract, ApprovalRole::User, "user:me", 4)
        .unwrap();
    (request, contract, log)
}

/// The documentation step is not what these tests are about.
pub(super) fn no_docs() -> Config {
    Config {
        docs_required: false,
        ..Config::default()
    }
}

pub(super) fn spec(id: &str, scope: &str, deps: &[&str]) -> TicketSpec {
    TicketSpec {
        id: id.into(),
        title: format!("Ticket {id}"),
        body: "Do it".into(),
        scope: vec![scope.into()],
        depends_on: deps.iter().map(|d| (*d).into()).collect(),
        requirements: vec!["R1".into(), "I1".into(), "S1".into()],
        checks: vec![
            CheckSpec {
                id: "unit".into(),
                mandatory: true,
            },
            CheckSpec {
                id: "lint".into(),
                mandatory: false,
            },
        ],
    }
}

pub(super) fn fp(code: &str) -> Fingerprints {
    Fingerprints {
        scope: "scope".into(),
        code: code.into(),
        dependencies: "deps".into(),
        test_config: "tests".into(),
        documents: Default::default(),
    }
}

/// A run with an approved contract, the given tickets, in Implementation.
pub(super) fn engine<L: EventLog>(log: L, config: Config, tickets: &[TicketSpec]) -> Engine<L> {
    let profile = if tickets.len() > 1 {
        Profile::Medium
    } else {
        Profile::Small
    };
    engine_with(log, config, tickets, profile, Level::Low)
}

pub(super) fn engine_with<L: EventLog>(
    log: L,
    config: Config,
    tickets: &[TicketSpec],
    profile: Profile,
    risk: Level,
) -> Engine<L> {
    let (request, contract, approvals) = contract_with(profile, risk);
    let mut e = Engine::start(log, config, "run1", request.id(), "/p", 10).unwrap();
    e.advance(Phase::Spec, 11).unwrap();
    e.advance(Phase::SpecReview, 12).unwrap();
    e.advance(Phase::Approval, 13).unwrap();
    e.approve_contract(&contract, &approvals, 14).unwrap();
    e.advance(Phase::Planning, 15).unwrap();
    for t in tickets {
        e.create_ticket(t.clone(), 16).unwrap();
    }
    e.advance(Phase::Tickets, 17).unwrap();
    e.advance(Phase::Implementation, 18).unwrap();
    e
}

/// Dispatches `id`, binds it to `session` and submits version `code`.
pub(super) fn implement<L: EventLog>(e: &mut Engine<L>, id: &str, session: &str, code: &str) {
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
    e.complete_intent(&key, Some(session), 21).unwrap();
    e.submit(id, fp(code), 22).unwrap();
}

pub(super) fn pass_all<L: EventLog>(e: &mut Engine<L>, id: &str, verifier: &str) {
    e.record_check(
        &e.stamp(id, 23).unwrap(),
        "unit",
        Outcome::Pass,
        None,
        Some("ev/unit.log"),
        None,
        23,
    )
    .unwrap();
    let current = e.state().ticket(id).unwrap().fingerprint().unwrap();
    e.record_verdict(id, verifier, true, &current, "ok", 24)
        .unwrap();
}

#[test]
fn sixteen_phases_and_transitions() {
    assert_eq!(Phase::ALL.len(), 16);
    assert_eq!(Phase::Request.step(), 1);
    assert_eq!(Phase::Publication.step(), 16);
    for pair in Phase::ALL.windows(2) {
        assert!(pair[0].can_transition(pair[1]), "{pair:?}");
    }
    assert!(Phase::Request.can_transition(Phase::Spec));
    assert!(Phase::Verification.can_transition(Phase::Implementation));
    assert!(!Phase::Request.can_transition(Phase::Implementation));
    assert!(!Phase::Spec.can_transition(Phase::Acceptance));

    let (request, _, _) = contract();
    let mut e = Engine::start(
        MemoryLog::default(),
        Config::default(),
        "r",
        request.id(),
        "/p",
        1,
    )
    .unwrap();
    let err = e.advance(Phase::Acceptance, 2).unwrap_err();
    assert!(err.contains("Cannot go from Request"), "{err}");
    e.advance(Phase::Spec, 2).unwrap();
    e.advance(Phase::SpecReview, 3).unwrap();
    e.advance(Phase::Approval, 4).unwrap();
    let err = e.advance(Phase::Planning, 5).unwrap_err();
    assert!(err.contains("approved"), "{err}");

    // An approval log missing the user does not approve the contract.
    let (_, contract, _) = contract();
    let mut partial = ApprovalLog::default();
    partial
        .approve(&contract, ApprovalRole::Reviewer, "review:r0", 3)
        .unwrap();
    assert!(e.approve_contract(&contract, &partial, 5).is_err());
}

#[test]
fn tickets_validate_scope_dependencies_and_jira_references() {
    let mut e = engine(
        MemoryLog::default(),
        Config::default(),
        &[spec("a", "src/a", &[]), spec("b", "src/b", &["a"])],
    );
    assert!(
        e.create_ticket(spec("a", "src", &[]), 30).is_err(),
        "duplicate id"
    );
    assert!(
        e.create_ticket(spec("c", "../out", &[]), 30).is_err(),
        "scope escape"
    );
    assert!(
        e.create_ticket(spec("c", "src", &["zz"]), 30).is_err(),
        "unknown dep"
    );
    let err = e.edit_ticket(spec("a", "src/a", &["b"]), 30).unwrap_err();
    assert!(err.contains("cycle"), "{err}");
    let mut edited = spec("a", "src/a2", &[]);
    edited.title = "Renamed".into();
    e.edit_ticket(edited, 31).unwrap();
    assert_eq!(e.state().ticket("a").unwrap().spec.title, "Renamed");

    assert!(e.assign("a", Role::Implement, "not-a-harness", 32).is_err());
    e.assign("a", Role::Implement, "claude", 32).unwrap();

    let jira = JiraRef {
        origin: "https://example.atlassian.net".into(),
        key: "MONO-1".into(),
    };
    e.link_jira("a", jira.clone(), 33).unwrap();
    e.link_jira("a", jira.clone(), 33).unwrap();
    let err = e.link_jira("b", jira.clone(), 34).unwrap_err();
    assert!(err.contains("already linked to ticket a"), "{err}");
    // Another site may reuse the key.
    e.link_jira(
        "b",
        JiraRef {
            origin: "https://other.atlassian.net".into(),
            key: "MONO-1".into(),
        },
        35,
    )
    .unwrap();
    assert_eq!(e.state().tickets.len(), 2, "no local copy of Jira issues");
}

#[test]
fn schedule_respects_limits_overlaps_dependencies_and_waits() {
    let config = Config {
        max_agents: 2,
        ..Config::default()
    };
    let mut e = engine(
        MemoryLog::default(),
        config,
        &[
            spec("a", "src", &[]),
            spec("b", "src/inner", &[]),
            spec("c", "docs", &[]),
            spec("d", "tests", &[]),
            spec("e", "other", &["a"]),
        ],
    );
    e.wait("d", 100, "waiting for fixture", 19).unwrap();
    let first = e.schedule(20).unwrap();
    let ids: Vec<&str> = first.iter().map(Intent::ticket).collect();
    assert_eq!(ids, ["a", "c"], "b overlaps a, limit is 2");
    assert!(e.schedule(20).unwrap().is_empty(), "no duplicate dispatch");
    e.cancel("c", "not needed", 21).unwrap();
    let next: Vec<String> = e
        .schedule(50)
        .unwrap()
        .iter()
        .map(|i| i.ticket().to_string())
        .collect();
    assert!(
        next.is_empty(),
        "b overlaps running a, d waits, e needs a: {next:?}"
    );
    let later: Vec<String> = e
        .schedule(100)
        .unwrap()
        .iter()
        .map(|i| i.ticket().to_string())
        .collect();
    assert_eq!(later, ["d"]);
}

#[test]
fn author_cannot_verify_and_close_needs_fresh_pass_and_mandatory_checks() {
    let mut e = engine(
        MemoryLog::default(),
        Config::default(),
        &[spec("a", "src", &[])],
    );
    implement(&mut e, "a", "s1", "v1");
    let current = e.state().ticket("a").unwrap().fingerprint().unwrap();

    let err = e.close_ticket("a", 30).unwrap_err();
    assert!(
        err.contains("no verdict from an independent verifier"),
        "{err}"
    );
    let err = e
        .record_verdict("a", "implement:s1", true, &current, "", 30)
        .unwrap_err();
    assert!(err.contains("author cannot verify"), "{err}");
    let err = e
        .record_verdict("a", "review:s1", true, &current, "", 30)
        .unwrap_err();
    assert!(
        err.contains("author cannot verify"),
        "same session, other role"
    );

    e.record_verdict("a", "review:s2", true, &current, "", 31)
        .unwrap();
    let err = e.close_ticket("a", 32).unwrap_err();
    assert!(
        err.contains("mandatory check unit is still pending"),
        "{err}"
    );

    let stamp = e.stamp("a", 33).unwrap();
    let err = e
        .record_check(
            &stamp,
            "unit",
            Outcome::NotApplicable,
            Some("  "),
            None,
            None,
            33,
        )
        .unwrap_err();
    assert!(err.contains("needs a justification"), "{err}");
    e.record_check(
        &e.stamp("a", 33).unwrap(),
        "unit",
        Outcome::Fail,
        None,
        None,
        Some("1 failed"),
        33,
    )
    .unwrap();
    let err = e.close_ticket("a", 34).unwrap_err();
    assert!(err.contains("unit is FAIL"), "{err}");

    // A new version: the old approval and the old check are stale.
    e.submit("a", fp("v2"), 35).unwrap();
    e.record_check(
        &e.stamp("a", 36).unwrap(),
        "unit",
        Outcome::Pass,
        None,
        Some("ev/unit.log"),
        None,
        36,
    )
    .unwrap();
    let err = e.close_ticket("a", 37).unwrap_err();
    assert!(
        err.contains("approval by review:s2 is for an older version"),
        "{err}"
    );
    let v2 = e.state().ticket("a").unwrap().fingerprint().unwrap();
    e.record_verdict("a", "review:s2", true, &v2, "", 38)
        .unwrap();
    e.close_ticket("a", 39).unwrap();
    assert_eq!(e.state().ticket("a").unwrap().status, Status::Done);
    assert_eq!(
        e.state().ticket("a").unwrap().closed_by.as_deref(),
        Some("review:s2")
    );
}

#[test]
fn not_applicable_with_justification_passes_the_gate() {
    let mut e = engine(
        MemoryLog::default(),
        Config::default(),
        &[spec("a", "src", &[])],
    );
    implement(&mut e, "a", "s1", "v1");
    e.record_check(
        &e.stamp("a", 30).unwrap(),
        "unit",
        Outcome::NotApplicable,
        Some("docs-only change"),
        None,
        None,
        30,
    )
    .unwrap();
    let current = e.state().ticket("a").unwrap().fingerprint().unwrap();
    e.record_verdict("a", "review:s2", true, &current, "", 31)
        .unwrap();
    e.close_ticket("a", 32).unwrap();
}

#[test]
fn acceptance_needs_done_tickets_integration_and_never_publishes() {
    let mut e = engine(
        MemoryLog::default(),
        no_docs(),
        &[spec("a", "src/a", &[]), spec("b", "src/b", &[])],
    );
    implement(&mut e, "a", "s1", "v1");
    implement(&mut e, "b", "s2", "v1");
    pass_all(&mut e, "a", "review:s3");
    e.close_ticket("a", 40).unwrap();
    e.advance(Phase::Checks, 41).unwrap();
    e.advance(Phase::Verification, 42).unwrap();
    let err = e.advance(Phase::Acceptance, 43).unwrap_err();
    assert!(err.contains("Tickets not done: b (In review)"), "{err}");
    pass_all(&mut e, "b", "review:s3");
    e.close_ticket("b", 44).unwrap();

    let err = e.advance(Phase::Acceptance, 45).unwrap_err();
    assert!(err.contains("Integration applies"), "{err}");
    assert!(
        e.record_integration("implement:s1", true, "x", "", 46)
            .is_err(),
        "an implementer cannot integrate-verify"
    );
    e.record_integration("review:s4", true, "old", "", 46)
        .unwrap();
    let err = e.advance(Phase::Acceptance, 47).unwrap_err();
    assert!(err.contains("older set of changes"), "{err}");
    let fp = e.state().integration_fingerprint();
    e.record_integration("review:s4", true, &fp, "", 48)
        .unwrap();
    e.advance(Phase::Integration, 49).unwrap();
    e.advance(Phase::Acceptance, 50).unwrap();
    assert!(e.state().accepted_at.is_some());
    assert!(!e.state().is_publication_authorized("push"));

    e.advance(Phase::Report, 51).unwrap();
    assert!(e
        .authorize_publication("push", "review:s4", 52)
        .unwrap_err()
        .contains("Only the user"));
    e.authorize_publication("commit", "user:me", 52).unwrap();
    assert!(e.state().is_publication_authorized("commit"));
    assert!(!e.state().is_publication_authorized("push"), "per action");
}

#[test]
fn retries_are_capped_then_block_and_timeouts_stop_the_chat() {
    let config = Config {
        max_retries: 1,
        ticket_minutes: 1,
        ..Config::default()
    };
    let mut e = engine(MemoryLog::default(), config, &[spec("a", "src", &[])]);
    let first = e.schedule(20).unwrap();
    e.complete_intent(&first[0].key(), Some("s1"), 21).unwrap();
    // Timeout: the chat is stopped and the attempt counts as failed.
    let stops = e.expire(0, 70_000).unwrap();
    assert_eq!(
        stops,
        [Intent::Stop {
            ticket: "a".into(),
            session: "s1".into()
        }]
    );
    let t = e.state().ticket("a").unwrap();
    assert_eq!((t.status, t.attempts), (Status::Pending, 1));
    assert!(
        e.schedule(70_001).unwrap().is_empty(),
        "the retry waits until the old chat is really stopped"
    );
    e.complete_intent(&stops[0].key(), None, 70_002).unwrap();
    let second = e.schedule(70_003).unwrap();
    assert_eq!(second[0].key(), "dispatch:a:2");
    e.fail_intent(&second[0].key(), "harness missing", 70_004)
        .unwrap();
    let t = e.state().ticket("a").unwrap();
    assert_eq!(t.status, Status::Blocked);
    assert!(t
        .blocked
        .as_deref()
        .unwrap()
        .contains("retries exhausted after 2"));
    assert!(e.schedule(70_005).unwrap().is_empty());
}

#[test]
fn rejected_verdict_counts_as_a_failed_attempt() {
    let mut e = engine(
        MemoryLog::default(),
        Config::default(),
        &[spec("a", "src", &[])],
    );
    implement(&mut e, "a", "s1", "v1");
    let current = e.state().ticket("a").unwrap().fingerprint().unwrap();
    e.record_verdict("a", "review:s2", false, &current, "missing escape", 30)
        .unwrap();
    let t = e.state().ticket("a").unwrap();
    assert_eq!(t.status, Status::Pending);
    assert!(t.errors[0].contains("missing escape"));
    assert_eq!(e.schedule(31).unwrap()[0].key(), "dispatch:a:2");
}

#[test]
fn cancellation_stops_running_chats_and_blocks_dependents() {
    let mut e = engine(
        MemoryLog::default(),
        Config::default(),
        &[
            spec("a", "src", &[]),
            spec("b", "docs", &["a"]),
            spec("c", "tests", &[]),
        ],
    );
    let intents = e.schedule(20).unwrap();
    let a = intents.iter().find(|i| i.ticket() == "a").unwrap();
    e.complete_intent(&a.key(), Some("s1"), 21).unwrap();
    let stops = e.cancel("a", "user cancelled", 22).unwrap();
    assert_eq!(stops[0].key(), "stop:a:s1");
    assert_eq!(e.state().ticket("a").unwrap().status, Status::Cancelled);
    let b = e.state().ticket("b").unwrap();
    assert_eq!(b.status, Status::Blocked);
    assert_eq!(b.blocked.as_deref(), Some("dependency a was cancelled"));
    assert!(e.cancel("a", "again", 23).is_err());

    e.cancel_run("stop everything", 24).unwrap();
    assert!(e
        .state()
        .tickets
        .iter()
        .all(|t| t.status == Status::Cancelled));
    // What the stop left unfinished still counts; what was dropped before, not.
    let standing = super::standing::of(e.state(), &[], &[], false);
    assert_eq!(standing.detail, "0/2 tickets verified");
    assert!(e.schedule(25).unwrap_err().contains("cancelled"));
}

#[test]
fn invalidation_follows_protocol_order() {
    let mut e = engine(
        MemoryLog::default(),
        Config::default(),
        &[
            spec("a", "src/a", &[]),
            spec("b", "src/b", &["a"]),
            spec("c", "docs", &[]),
        ],
    );
    implement(&mut e, "a", "s1", "v1");
    pass_all(&mut e, "a", "review:s9");
    e.close_ticket("a", 30).unwrap();
    implement(&mut e, "b", "s2", "v1");
    implement(&mut e, "c", "s3", "v1");

    // Same fingerprints: nothing to invalidate.
    let none = e
        .invalidate(
            Impact::Ticket {
                id: "a".into(),
                fingerprints: fp("v1"),
            },
            31,
        )
        .unwrap();
    assert!(none.is_empty());

    let mut changed = fp("v1");
    changed.dependencies = "deps2".into();
    let list = e
        .invalidate(
            Impact::Ticket {
                id: "a".into(),
                fingerprints: changed,
            },
            32,
        )
        .unwrap();
    let got: Vec<(&str, &Reason)> = list
        .iter()
        .map(|i| (i.ticket.as_str(), &i.reason))
        .collect();
    assert_eq!(
        got,
        [
            (
                "a",
                &Reason::Affected {
                    what: "dependencies".into()
                }
            ),
            ("b", &Reason::DependentOf { ticket: "a".into() }),
        ]
    );
    let a = e.state().ticket("a").unwrap();
    assert_eq!(
        a.status,
        Status::InReview,
        "done ticket must be re-verified"
    );
    assert!(a.verdict.is_none() && a.checks.is_empty());

    let list = e
        .invalidate(Impact::Paths(vec!["docs/x.md".into()]), 33)
        .unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].ticket, "c");
    let list = e
        .invalidate(Impact::Checks(vec!["unit".into()]), 34)
        .unwrap();
    assert_eq!(list.len(), 3);

    let list = e
        .invalidate(Impact::Undeterminable("lockfile rewritten".into()), 35)
        .unwrap();
    assert_eq!(list.len(), 3);
    assert!(list
        .iter()
        .all(|i| matches!(i.reason, Reason::Undeterminable { .. })));
    let err = e.close_ticket("a", 36).unwrap_err();
    assert!(err.contains("resubmit"), "{err}");
}

#[test]
fn a_dependent_of_a_changed_ticket_is_verified_again() {
    let mut e = engine(
        MemoryLog::default(),
        Config::default(),
        &[spec("a", "src/a", &[]), spec("b", "src/b", &["a"])],
    );
    implement(&mut e, "a", "s1", "v1");
    pass_all(&mut e, "a", "review:s8");
    e.close_ticket("a", 30).unwrap();
    implement(&mut e, "b", "s2", "v1");
    let first = e.request_verification("b", 31).unwrap().unwrap();
    assert_eq!(e.request_verification("b", 32).unwrap(), None);
    e.complete_intent(&first.key(), Some("s9"), 33).unwrap();
    pass_all(&mut e, "b", "review:s9");
    e.close_ticket("b", 34).unwrap();

    let mut changed = fp("v1");
    changed.code = "by hand".into();
    let change = Impact::Ticket {
        id: "a".into(),
        fingerprints: changed,
    };
    assert_eq!(e.invalidate(change, 35).unwrap().len(), 2);
    let again = e
        .request_verification("b", 36)
        .unwrap()
        .expect("asked again");
    assert_eq!(again.key(), format!("{}:1", first.key()));
    assert_eq!(e.request_verification("b", 37).unwrap(), None, "once");
}

#[test]
fn invalidation_after_acceptance_reopens_verification() {
    let mut e = engine(MemoryLog::default(), no_docs(), &[spec("a", "src", &[])]);
    implement(&mut e, "a", "s1", "v1");
    pass_all(&mut e, "a", "review:s2");
    e.close_ticket("a", 30).unwrap();
    e.advance(Phase::Checks, 31).unwrap();
    e.advance(Phase::Verification, 32).unwrap();
    e.advance(Phase::Acceptance, 33).unwrap();
    e.invalidate(Impact::Undeterminable("unknown".into()), 34)
        .unwrap();
    assert_eq!(e.state().phase, Some(Phase::Verification));
    assert!(e.state().accepted_at.is_none());
    assert!(e.advance(Phase::Acceptance, 35).is_err());
}

#[test]
fn restart_resumes_without_duplicating_chats_or_actions() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("native.sqlite3");
    let before;
    {
        let store = Store::open(&db).unwrap();
        let mut e = engine(
            &store,
            Config::default(),
            &[spec("a", "src/a", &[]), spec("b", "src/b", &[])],
        );
        let intents = e.schedule(20).unwrap();
        assert_eq!(intents.len(), 2);
        // a's chat was created and recorded; b's was requested, then crash.
        e.complete_intent("dispatch:a:1", Some("s1"), 21).unwrap();
        before = e.state().clone();
    }
    let store = Store::open(&db).unwrap();
    let mut e = Engine::open(&store, Config::default(), "run1").unwrap();
    assert_eq!(e.state(), &before, "state is derived from stored events");
    assert!(
        e.schedule(30).unwrap().is_empty(),
        "no new dispatch after restart"
    );
    assert_eq!(e.state().pending_intents().len(), 1);

    // Nothing found for b: it is redone under the same key, once.
    let redo = e.recover(|_, _| None, 31).unwrap();
    assert_eq!(redo.len(), 1);
    assert_eq!(redo[0].key(), "dispatch:b:1");
    // The log itself refuses a second request with that key.
    let again = Event::IntentRequested {
        key: "dispatch:b:1".into(),
        intent: redo[0].clone(),
        at: 32,
    };
    assert_eq!(store.append("run1", &again).unwrap(), None);

    // Found b's chat (tagged with the key): completed, not redone.
    let redo = e
        .recover(
            |key, _| (key == "dispatch:b:1").then(|| "s2".to_string()),
            33,
        )
        .unwrap();
    assert!(redo.is_empty());
    assert_eq!(
        e.state().ticket("b").unwrap().session.as_deref(),
        Some("s2")
    );
    assert!(e
        .recover(|_, _| Some("other".into()), 34)
        .unwrap()
        .is_empty());
    let intents = store.workflow_intents("run1").unwrap();
    assert_eq!(intents.len(), 2);
    assert!(intents
        .iter()
        .all(|(_, kind, state)| kind == "dispatch" && state == "done"));
    assert_eq!(store.workflow_runs().unwrap(), ["run1"]);
}

#[test]
fn report_comes_from_stored_data_only() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("native.sqlite3");
    let live_report;
    {
        let store = Store::open(&db).unwrap();
        let mut e = engine(&store, Config::default(), &[spec("a", "src", &[])]);
        implement(&mut e, "a", "s1", "v1");
        let current = e.state().ticket("a").unwrap().fingerprint().unwrap();
        e.record_verdict("a", "review:s2", false, &current, "broken quoting", 30)
            .unwrap();
        implement(&mut e, "a", "s3", "v2");
        e.record_check(
            &e.stamp("a", 31).unwrap(),
            "unit",
            Outcome::NotApplicable,
            Some("no code"),
            None,
            None,
            31,
        )
        .unwrap();
        e.record_check(
            &e.stamp("a", 31).unwrap(),
            "lint",
            Outcome::Skipped,
            None,
            None,
            None,
            31,
        )
        .unwrap();
        let current = e.state().ticket("a").unwrap().fingerprint().unwrap();
        e.record_verdict("a", "review:s2", true, &current, "", 32)
            .unwrap();
        e.close_ticket("a", 33).unwrap();
        live_report = report::render(e.state());
    }
    let store = Store::open(&db).unwrap();
    let e = Engine::open(&store, Config::default(), "run1").unwrap();
    let text = report::render(e.state());
    assert_eq!(text, live_report);
    for needle in [
        "| a — Ticket a | Done | 2 | review:s2 | unit NOT_APPLICABLE; lint SKIPPED (optional) | — |",
        "a: attempt 1: verifier review:s2 rejected it: broken quoting",
        "a unit NOT_APPLICABLE: no code",
        "Not applicable (single ticket).",
        "Nothing published.",
    ] {
        assert!(text.contains(needle), "missing {needle:?} in\n{text}");
    }
}

#[test]
fn context_package_holds_task_rules_changes_and_errors() {
    let (_, contract, _) = contract();
    let mut e = engine(
        MemoryLog::default(),
        Config::default(),
        &[spec("a", "src/a", &[]), {
            let mut b = spec("b", "src/b", &["a"]);
            b.requirements.push("R9".into());
            b
        }],
    );
    implement(&mut e, "a", "s1", "v1");
    e.record_check(
        &e.stamp("a", 30).unwrap(),
        "unit",
        Outcome::Fail,
        None,
        Some("ev/a/unit.log"),
        Some("csv_quotes failed"),
        30,
    )
    .unwrap();
    e.invalidate(Impact::Paths(vec!["src/a/lib.rs".into()]), 31)
        .unwrap();
    let pkg = context::package(e.state(), Some(&contract), "a", Role::Implement).unwrap();
    assert_eq!(
        pkg.rules,
        ["R1: Rows export as CSV", "I1: Quotes are escaped"]
    );
    assert_eq!(pkg.changes, ["affected: code changed"]);
    assert!(pkg.references[0].starts_with("contract "));
    let prompt = pkg.to_prompt();
    assert!(prompt.contains("Ticket a\nTicket a\n\nDo it"));

    let pkg = context::package(e.state(), Some(&contract), "b", Role::Review).unwrap();
    assert!(pkg.references.contains(&"requirement R9".to_string()));
    assert!(pkg.references.contains(&"ticket a (In review)".to_string()));
    assert!(pkg.rules.contains(&"mandatory checks: unit".to_string()));
}

#[test]
fn context_package_lists_failed_checks_and_evidence() {
    let mut e = engine(
        MemoryLog::default(),
        Config::default(),
        &[spec("a", "src", &[])],
    );
    implement(&mut e, "a", "s1", "v1");
    e.record_check(
        &e.stamp("a", 30).unwrap(),
        "unit",
        Outcome::Fail,
        None,
        Some("ev/unit.log"),
        Some("2 failed"),
        30,
    )
    .unwrap();
    let pkg = context::package(e.state(), None, "a", Role::Implement).unwrap();
    assert_eq!(pkg.errors, ["check unit FAIL: 2 failed"]);
    assert!(pkg
        .references
        .contains(&"evidence unit: ev/unit.log".to_string()));
}

#[test]
fn subscribers_receive_events_without_blocking() {
    let mut e = engine(
        MemoryLog::default(),
        Config::default(),
        &[spec("a", "src", &[])],
    );
    let rx = e.bus().subscribe();
    let dropped = e.bus().subscribe();
    drop(dropped);
    let since = e.state().last_seq;
    e.schedule(20).unwrap();
    let got = rx.try_recv().unwrap();
    assert!(matches!(got.event, Event::IntentRequested { .. }));
    assert_eq!(got.seq, since + 1);
    assert!(rx.try_recv().is_err());
    assert_eq!(e.events_since(since).unwrap().len(), 1);
}
