//! Phase 1B: a check result belongs to the version, the attempt and the run
//! it was launched for, never to whatever the ticket is when it arrives; a
//! close or an acceptance stands on current evidence only. Each case of the
//! investigation (section 2 and the path part of section 4) is a test here,
//! with the controls that must keep working.
use super::engine::{Applied, Config, Engine, Event, Impact, Reason};
use super::engine_tests::{engine, fp, implement, no_docs, spec};
use super::log::{EventLog, MemoryLog};
use super::phase::Phase;
use super::ticket::{Outcome, Stamp, Status};

/// One ticket `t`, no docs step, version `A` handed in and its `unit`
/// check passing with evidence, but not yet verified.
fn one<L: EventLog>(log: L) -> Engine<L> {
    let mut e = engine(log, no_docs(), &[spec("t", "src", &[])]);
    implement(&mut e, "t", "programmer", "A");
    e
}

fn pass(e: &mut Engine<impl EventLog>, stamp: &Stamp, evidence: Option<&str>, at: u64) -> Applied {
    e.record_check(stamp, "unit", Outcome::Pass, None, evidence, None, at)
        .unwrap()
}

fn fail(e: &mut Engine<impl EventLog>, stamp: &Stamp, at: u64) -> Applied {
    e.record_check(
        stamp,
        "unit",
        Outcome::Fail,
        None,
        Some("failure.log"),
        Some("1 failed"),
        at,
    )
    .unwrap()
}

fn verify(e: &mut Engine<impl EventLog>, at: u64) {
    let current = e.state().ticket("t").unwrap().fingerprint().unwrap();
    e.record_verdict("t", "review:independent", true, &current, "ok", at)
        .unwrap();
}

/// The ticket is closed with a valid check and an independent verdict.
fn closed<L: EventLog>(log: L) -> (Engine<L>, Stamp) {
    let mut e = one(log);
    let stamp = e.stamp("t", 25).unwrap();
    pass(&mut e, &stamp, Some("version-A.log"), 26);
    verify(&mut e, 27);
    e.close_ticket("t", 28).unwrap();
    (e, stamp)
}

// ----- controls ---------------------------------------------------------------

#[test]
fn a_pending_mandatory_check_refuses_and_valid_evidence_with_an_independent_review_closes() {
    let mut e = one(MemoryLog::default());
    verify(&mut e, 27);
    let err = e.close_ticket("t", 28).unwrap_err();
    assert!(
        err.contains("mandatory check unit is still pending"),
        "{err}"
    );

    let stamp = e.stamp("t", 25).unwrap();
    assert_eq!(
        pass(&mut e, &stamp, Some("version-A.log"), 26),
        Applied::Recorded
    );
    e.close_ticket("t", 28).unwrap();
    assert_eq!(e.state().ticket("t").unwrap().status, Status::Done);
    assert!(e.state().ticket("t").unwrap().other_versions.is_empty());
    e.acceptance_gate().unwrap();
}

// ----- section 2: timeout reuse -----------------------------------------------

/// The runner's own verdict for a command that outlived its limit is what
/// reaches the engine, and the engine will not close on it.
#[cfg(unix)]
#[test]
fn a_timed_out_run_reaches_the_engine_as_blocked_and_the_close_is_refused() {
    use crate::workflow::checks::{input_fingerprint, run, Request, Selection};
    use crate::workflow::settings::TestCommand;
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    let spec_cmd = TestCommand {
        id: "unit".into(),
        command: "printf 'test reserva ... ok\\n'; sleep 5".into(),
        mandatory: true,
        inputs: vec![],
    };
    let result = run(
        &dir.path().join("data"),
        Request {
            run: "r".into(),
            ticket: String::new(),
            fingerprint: input_fingerprint(dir.path(), &spec_cmd),
            check: spec_cmd,
            cwd: dir.path().to_path_buf(),
            selection: Selection::All,
            timeout: Some(Duration::from_millis(600)),
            force: false,
        },
        |_| {},
    );
    let outcome = result.outcome().unwrap();
    assert_eq!(outcome, Outcome::Blocked, "a timeout never passes");

    let mut e = one(MemoryLog::default());
    let stamp = e.stamp("t", 25).unwrap();
    let evidence = result.evidence.to_string_lossy().to_string();
    e.record_check(&stamp, "unit", outcome, None, Some(&evidence), None, 26)
        .unwrap();
    verify(&mut e, 27);
    let err = e.close_ticket("t", 28).unwrap_err();
    assert!(err.contains("unit is BLOCKED"), "{err}");
    assert!(e.acceptance_gate().is_err());
}

// ----- section 2: late failure ------------------------------------------------

#[test]
fn a_valid_failure_after_close_reopens_the_ticket_and_blocks_the_acceptance() {
    let (mut e, launched) = closed(MemoryLog::default());
    e.acceptance_gate().unwrap();

    // The check was launched for this very version; its failure arrives late.
    let applied = fail(&mut e, &launched, 29);
    let Applied::Reopened(reopened) = applied else {
        panic!("expected a reopening, got {applied:?}");
    };
    assert_eq!(reopened[0].ticket, "t");
    assert_eq!(
        reopened[0].reason,
        Reason::CheckFailed {
            check: "unit".into()
        }
    );
    let t = e.state().ticket("t").unwrap();
    assert_eq!(t.status, Status::InReview, "the ticket is open again");
    assert!(t.verdict.is_none() && t.closed_by.is_none());
    assert_eq!(t.checks["unit"].outcome, Outcome::Fail, "the failure stays");
    let err = e.acceptance_gate().unwrap_err();
    assert!(err.contains("unit FAIL"), "{err}");
    assert!(e.close_ticket("t", 30).is_err());
    // The same notification again changes nothing.
    let events = e.events_since(0).unwrap().len();
    assert_eq!(fail(&mut e, &launched, 29), Applied::Duplicate);
    assert_eq!(e.events_since(0).unwrap().len(), events);
}

#[test]
fn a_late_failure_also_invalidates_the_integration_and_the_acceptance() {
    let specs = [spec("a", "src/a", &[]), spec("b", "src/b", &[])];
    let mut e = engine(MemoryLog::default(), no_docs(), &specs);
    implement(&mut e, "a", "s1", "A");
    implement(&mut e, "b", "s3", "B");
    let launched = e.stamp("a", 25).unwrap();
    for (id, verifier) in [("a", "review:s2"), ("b", "review:s4")] {
        let stamp = e.stamp(id, 25).unwrap();
        e.record_check(
            &stamp,
            "unit",
            Outcome::Pass,
            None,
            Some("ev.log"),
            None,
            26,
        )
        .unwrap();
        let current = e.state().ticket(id).unwrap().fingerprint().unwrap();
        e.record_verdict(id, verifier, true, &current, "ok", 27)
            .unwrap();
        e.close_ticket(id, 28).unwrap();
    }
    let fingerprint = e.state().integration_fingerprint();
    e.record_integration("review:s5", true, &fingerprint, "", 29)
        .unwrap();
    for phase in [
        Phase::Checks,
        Phase::Verification,
        Phase::Documentation,
        Phase::Relint,
        Phase::Acceptance,
    ] {
        e.advance(phase, 30 + phase.step() as u64).unwrap();
    }
    assert!(e.state().accepted_at.is_some());

    assert!(matches!(fail(&mut e, &launched, 60), Applied::Reopened(_)));
    let state = e.state();
    assert!(state.integration.is_none(), "integration is invalid");
    assert!(state.accepted_at.is_none(), "the acceptance is invalid");
    assert_eq!(state.ticket("a").unwrap().status, Status::InReview);
    assert_eq!(
        state.ticket("b").unwrap().status,
        Status::Done,
        "b is not affected"
    );
    assert_eq!(state.phase, Some(Phase::Verification));
    assert!(e.acceptance_gate().is_err());
}

#[test]
fn an_obsolete_failure_after_close_stays_in_the_history_and_does_not_reopen() {
    let mut e = one(MemoryLog::default());
    let old = e.stamp("t", 25).unwrap(); // launched for version A
    e.submit("t", fp("B"), 26).unwrap(); // the implementer changed it
    let b = e.stamp("t", 27).unwrap();
    pass(&mut e, &b, Some("version-B.log"), 28);
    verify(&mut e, 29);
    e.close_ticket("t", 30).unwrap();

    let applied = fail(&mut e, &old, 31);
    assert!(
        matches!(&applied, Applied::History(why) if why.contains("another version")),
        "{applied:?}"
    );
    let t = e.state().ticket("t").unwrap();
    assert_eq!(
        t.status,
        Status::Done,
        "an obsolete failure reopens nothing"
    );
    assert_eq!(t.checks["unit"].outcome, Outcome::Pass);
    assert_eq!(t.other_versions.len(), 1);
    assert_eq!(t.other_versions[0].record.outcome, Outcome::Fail);
    e.acceptance_gate().unwrap();
    // Told twice it is in the history once.
    assert_eq!(fail(&mut e, &old, 31), Applied::Duplicate);
    assert_eq!(e.state().ticket("t").unwrap().other_versions.len(), 1);
}

#[test]
fn a_failure_of_an_earlier_attempt_does_not_reopen_the_ticket_of_a_later_one() {
    let mut e = one(MemoryLog::default());
    let first = e.stamp("t", 25).unwrap();
    let current = e.state().ticket("t").unwrap().fingerprint().unwrap();
    e.record_verdict("t", "review:independent", false, &current, "no", 26)
        .unwrap(); // the attempt fails and is dispatched again
    implement(&mut e, "t", "programmer-2", "A");
    let second = e.stamp("t", 40).unwrap();
    assert_eq!(first.fingerprint(), second.fingerprint(), "same code");
    assert_ne!(first.attempt, second.attempt);
    pass(&mut e, &second, Some("second.log"), 41);
    verify(&mut e, 42);
    e.close_ticket("t", 43).unwrap();

    let applied = fail(&mut e, &first, 44);
    assert!(
        matches!(&applied, Applied::History(why) if why.contains("another attempt")),
        "{applied:?}"
    );
    assert_eq!(e.state().ticket("t").unwrap().status, Status::Done);
}

// ----- section 2: a result for another version ---------------------------------

#[test]
fn a_result_tagged_with_the_old_version_goes_to_the_history_and_is_not_applied() {
    let mut e = one(MemoryLog::default());
    let a = e.stamp("t", 25).unwrap();
    e.submit("t", fp("B"), 26).unwrap();
    // The run for A finishes only now.
    let applied = pass(&mut e, &a, Some("version-A.log"), 27);
    assert!(matches!(&applied, Applied::History(why) if why.contains("another version")));
    let t = e.state().ticket("t").unwrap();
    assert!(t.checks.is_empty(), "nothing applied to B");
    assert_eq!(t.other_versions.len(), 1);
    assert_eq!(t.other_versions[0].record.fingerprint, a.fingerprint());
    verify(&mut e, 28);
    let err = e.close_ticket("t", 29).unwrap_err();
    assert!(
        err.contains("mandatory check unit is still pending"),
        "{err}"
    );
    // The run for B does count.
    let b = e.stamp("t", 30).unwrap();
    assert_eq!(
        pass(&mut e, &b, Some("version-B.log"), 31),
        Applied::Recorded
    );
    e.close_ticket("t", 32).unwrap();
}

#[test]
fn a_result_for_a_failed_attempt_is_not_applied_while_the_ticket_waits_for_its_next_one() {
    let mut e = one(MemoryLog::default());
    let stamp = e.stamp("t", 25).unwrap();
    e.fail_attempt("t", "the chat died", 26).unwrap();
    let applied = pass(&mut e, &stamp, Some("late.log"), 27);
    assert!(matches!(applied, Applied::History(_)), "{applied:?}");
    assert!(e.state().ticket("t").unwrap().checks.is_empty());
}

// ----- section 2: evidence reference -----------------------------------------

#[test]
fn a_pass_without_a_reference_to_its_evidence_does_not_satisfy_an_automatic_mandatory_check() {
    for evidence in [None, Some(""), Some("   ")] {
        let mut e = one(MemoryLog::default());
        let stamp = e.stamp("t", 25).unwrap();
        pass(&mut e, &stamp, evidence, 26);
        verify(&mut e, 27);
        let err = e.close_ticket("t", 28).unwrap_err();
        assert!(err.contains("without a reference to its evidence"), "{err}");
        assert!(matches!(
            e.checks_gate("t"),
            Some(super::engine::ChecksGate::Failed(_))
        ));
    }
    // A check the project does not run by command is attested by a person.
    let mut e = engine(
        MemoryLog::default(),
        Config {
            automatic: Some(["lint".to_string()].into()),
            ..no_docs()
        },
        &[spec("t", "src", &[])],
    );
    implement(&mut e, "t", "programmer", "A");
    let stamp = e.stamp("t", 25).unwrap();
    pass(&mut e, &stamp, None, 26);
    verify(&mut e, 27);
    e.close_ticket("t", 28).unwrap();
}

#[test]
fn the_acceptance_stands_on_current_evidence_of_every_closed_ticket() {
    // A log from before results carried their version: a failure recorded
    // after the close is in the state, and the acceptance must not ignore it.
    let log = MemoryLog::default();
    let (e, stamp) = closed(&log);
    drop(e);
    let mut record = super::ticket::CheckRecord {
        outcome: Outcome::Fail,
        justification: None,
        fingerprint: stamp.fingerprint(),
        evidence: Some("failure.log".into()),
        summary: Some("1 failed".into()),
        launched: 0,
    };
    log.append(
        "run1",
        &Event::CheckRecorded {
            id: "t".into(),
            check: "unit".into(),
            record: record.clone(),
            stamp: None,
            at: 29,
        },
    )
    .unwrap();
    let e = Engine::open(&log, no_docs(), "run1").unwrap();
    assert_eq!(e.state().ticket("t").unwrap().status, Status::Done);
    let err = e.acceptance_gate().unwrap_err();
    assert!(err.contains("mandatory check unit is FAIL"), "{err}");

    // The same with a pass that names no evidence.
    record.outcome = Outcome::Pass;
    record.evidence = None;
    let log2 = MemoryLog::default();
    let (e, stamp) = closed(&log2);
    drop(e);
    record.fingerprint = stamp.fingerprint();
    record.launched = 1_000;
    log2.append(
        "run1",
        &Event::CheckRecorded {
            id: "t".into(),
            check: "unit".into(),
            record,
            stamp: None,
            at: 29,
        },
    )
    .unwrap();
    let e = Engine::open(&log2, no_docs(), "run1").unwrap();
    let err = e.acceptance_gate().unwrap_err();
    assert!(err.contains("without a reference to its evidence"), "{err}");
}

#[test]
fn documents_and_links_are_required_for_the_acceptance_when_the_run_needs_them() {
    let mut e = engine(
        MemoryLog::default(),
        Config::default(),
        &[spec("t", "src", &[])],
    );
    implement(&mut e, "t", "programmer", "A");
    let stamp = e.stamp("t", 25).unwrap();
    pass(&mut e, &stamp, Some("ev.log"), 26);
    verify(&mut e, 27);
    e.close_ticket("t", 28).unwrap();
    let err = e.acceptance_gate().unwrap_err();
    assert!(err.contains("Docs are not reconciled"), "{err}");

    e.advance(Phase::Checks, 30).unwrap();
    e.advance(Phase::Verification, 31).unwrap();
    e.advance(Phase::Documentation, 32).unwrap();
    assert!(e.advance(Phase::Relint, 33).is_err());
    e.record_docs_reconciled("librarian:s9", &["docs/a.md".into()], "fp1", 34)
        .unwrap();
    e.advance(Phase::Relint, 35).unwrap();
    let err = e.advance(Phase::Acceptance, 36).unwrap_err();
    assert!(err.contains("Spec lint has not run"), "{err}");
    assert!(err.contains("Link check has not run"), "{err}");
    e.record_doc_check(super::engine::DOC_LINT, Outcome::Pass, None, "clean", 37)
        .unwrap();
    assert!(e.acceptance_gate().is_err(), "the link check is missing");
    e.record_doc_check(super::engine::DOC_LINKS, Outcome::Pass, None, "ok", 38)
        .unwrap();
    e.advance(Phase::Acceptance, 39).unwrap();
}

// ----- order, restart and repeated notifications --------------------------------

/// What the ticket says after a sequence of results, apart from the order
/// the history was written in.
fn outcome_of(e: &Engine<impl EventLog>) -> String {
    let t = e.state().ticket("t").unwrap();
    let mut history: Vec<String> = t
        .other_versions
        .iter()
        .map(|o| format!("{} {:?} {}", o.check, o.record.outcome, o.record.launched))
        .collect();
    history.sort();
    format!("{:?} checks={:?} history={history:?}", t.status, t.checks)
}

#[test]
fn the_final_state_does_not_depend_on_the_order_results_arrive_in() {
    // Version A (launched 25) is replaced by B; B is checked twice: a pass
    // launched at 30 and a failure launched at 31.
    let results = |e: &mut Engine<MemoryLog>| {
        let a = e.stamp("t", 25).unwrap();
        e.submit("t", fp("B"), 26).unwrap();
        let b1 = e.stamp("t", 30).unwrap();
        let b2 = e.stamp("t", 31).unwrap();
        vec![
            (a, Outcome::Pass, "A.log"),
            (b1, Outcome::Pass, "B1.log"),
            (b2, Outcome::Fail, "B2.log"),
        ]
    };
    let mut seen = Vec::new();
    for order in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let mut e = one(MemoryLog::default());
        let runs = results(&mut e);
        for i in order {
            let (stamp, outcome, evidence) = &runs[i];
            e.record_check(
                stamp,
                "unit",
                *outcome,
                None,
                Some(evidence),
                None,
                40 + i as u64,
            )
            .unwrap();
        }
        seen.push((order, outcome_of(&e)));
        assert_eq!(
            e.state().ticket("t").unwrap().checks["unit"].outcome,
            Outcome::Fail,
            "the later run of B stands: {order:?}"
        );
        // The same events replayed from the log (a restart) give the same state.
        let log = e_log(&e);
        let replay = Engine::open(&log, no_docs(), "run1").unwrap();
        assert_eq!(replay.state(), e.state(), "{order:?}");
    }
    let first = &seen[0].1;
    for (order, text) in &seen {
        assert_eq!(text, first, "{order:?}");
    }
}

/// A copy of the events of `e`, as a restart reads them.
fn e_log(e: &Engine<MemoryLog>) -> MemoryLog {
    let log = MemoryLog::default();
    for stored in e.events_since(0).unwrap() {
        log.append(&stored.run, &stored.event).unwrap();
    }
    log
}

#[test]
fn a_restart_and_a_repeated_notification_end_in_the_same_state() {
    let log = MemoryLog::default();
    let (mut e, stamp) = closed(&log);
    assert!(matches!(fail(&mut e, &stamp, 29), Applied::Reopened(_)));
    let live = e.state().clone();
    let events = e.events_since(0).unwrap().len();
    // The notification is delivered again, to this process and, after a
    // restart, to a new one.
    assert_eq!(fail(&mut e, &stamp, 29), Applied::Duplicate);
    let mut restarted = Engine::open(&log, no_docs(), "run1").unwrap();
    assert_eq!(restarted.state(), &live);
    assert_eq!(fail(&mut restarted, &stamp, 29), Applied::Duplicate);
    assert_eq!(restarted.events_since(0).unwrap().len(), events);
    assert_eq!(restarted.state(), &live);
}

// ----- section 4: paths -------------------------------------------------------

#[test]
fn tickets_whose_scopes_name_the_same_place_in_different_spellings_do_not_run_together() {
    for (a, b) in [
        ("./src", "src/a.rs"),
        ("src", "./src/a.rs"),
        ("src//", "src/./a.rs"),
        ("src/", "src"),
    ] {
        let mut e = engine(
            MemoryLog::default(),
            no_docs(),
            &[spec("a", a, &[]), spec("b", b, &[])],
        );
        let started = e.schedule(20).unwrap();
        assert_eq!(started.len(), 1, "{a} and {b} overlap: {started:?}");
    }
    // Independent scopes still run together.
    for (a, b) in [("src", "src2"), ("./src/a", "src/b"), ("src", "tests")] {
        let mut e = engine(
            MemoryLog::default(),
            no_docs(),
            &[spec("a", a, &[]), spec("b", b, &[])],
        );
        assert_eq!(e.schedule(20).unwrap().len(), 2, "{a} and {b} are apart");
    }
}

#[test]
fn a_change_to_a_path_invalidates_the_tickets_that_name_it_in_any_spelling() {
    let mut e = engine(
        MemoryLog::default(),
        no_docs(),
        &[spec("a", "./src/a/", &[]), spec("b", "docs", &[])],
    );
    implement(&mut e, "a", "s1", "A");
    let hit = e
        .invalidate(Impact::Paths(vec!["src//a/lib.rs".into()]), 30)
        .unwrap();
    assert_eq!(hit.len(), 1);
    assert_eq!(hit[0].ticket, "a");
}
