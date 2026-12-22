//! Protocol rules the engine enforces: discovery, spec review, profile
//! consequences, escalation, pause and resume, conflicts and recovery.
use super::context;
use super::contract::{ApprovalLog, ApprovalRole, Body, Contract, Decision, Request, Requirement};
use super::engine::{Config, Engine, Event, Intent, IntentState, Resolution};
use super::engine_tests::{contract_with, engine_with, fp, implement, pass_all, spec};
use super::log::MemoryLog;
use super::phase::Phase;
use super::report;
use super::settings::Role;
use super::spec::{Level, Planner, Profile, RefKind, Reference};
use super::template;
use super::ticket::{Decision as UserDecision, Status, TicketBudget};
use crate::store::Store;

type Mem = Engine<MemoryLog>;

fn started() -> (Mem, Request) {
    let request = Request::new("/p", "Quiero  exportar a CSV", 1);
    let e = Engine::start(
        MemoryLog::default(),
        Config::default(),
        "r",
        request.id(),
        "/p",
        2,
    )
    .unwrap();
    (e, request)
}

fn run(profile: Profile, risk: Level, tickets: &[(&str, &str)]) -> Mem {
    let specs: Vec<_> = tickets
        .iter()
        .map(|(id, scope)| spec(id, scope, &[]))
        .collect();
    engine_with(
        MemoryLog::default(),
        super::engine_tests::no_docs(),
        &specs,
        profile,
        risk,
    )
}

// ----- discovery ------------------------------------------------------

#[test]
fn an_open_question_blocks_the_spec_until_answered_or_assumed() {
    let (mut e, _) = started();
    e.advance(Phase::Discovery, 3).unwrap();
    e.ask("q1", "Which delimiter?", "Comma", "clarify:s0", 4)
        .unwrap();
    e.ask("q2", "Which encoding?", "UTF-8", "clarify:s0", 5)
        .unwrap();
    let err = e.advance(Phase::Spec, 6).unwrap_err();
    assert!(err.contains("q1, q2"), "{err}");

    e.answer("q1", "  Punto y coma, siempre\n", "user:me", 7)
        .unwrap();
    assert!(e.advance(Phase::Spec, 8).is_err(), "q2 is still open");
    e.assume("q2", "UTF-8 without BOM", "clarify:s0", 9)
        .unwrap();
    e.advance(Phase::Spec, 10).unwrap();
    assert!(e.state().open_questions().is_empty());
    assert_eq!(e.state().assumptions(), ["UTF-8 without BOM"]);
}

#[test]
fn skipping_discovery_is_allowed_when_nothing_is_ambiguous() {
    let (mut e, _) = started();
    e.advance(Phase::Spec, 3).unwrap();
}

#[test]
fn questions_need_a_recommendation_and_answers_come_from_the_user_and_stay_verbatim() {
    let (mut e, _) = started();
    e.advance(Phase::Discovery, 3).unwrap();
    assert!(e
        .ask("q1", "Which delimiter?", " ", "clarify:s0", 4)
        .is_err());
    assert!(e.ask("bad id", "?", "x", "clarify:s0", 4).is_err());
    e.ask("q1", "Which delimiter?", "Comma", "clarify:s0", 4)
        .unwrap();
    assert!(
        e.ask("q1", "again", "x", "clarify:s0", 5).is_err(),
        "unique id"
    );

    assert!(
        e.answer("q1", "Comma", "clarify:s0", 5).is_err(),
        "not the user"
    );
    assert!(e.answer("q1", "  ", "user:me", 5).is_err());
    assert!(e.answer("nope", "x", "user:me", 5).is_err());
    let text = "  Punto y coma — ¿vale?\n";
    e.answer("q1", text, "user:me", 6).unwrap();
    let q = &e.state().questions[0];
    assert_eq!(
        q.resolution,
        Some(Resolution::Answered {
            answer: text.into(),
            by: "user:me".into(),
            at: 6
        })
    );
    assert!(
        e.answer("q1", "other", "user:me", 7).is_err(),
        "answers are frozen"
    );
    assert!(e.assume("q1", "other", "clarify:s0", 7).is_err());
    assert!(report::render(e.state()).contains(&format!("answered by user:me: {text}")));
}

#[test]
fn questions_survive_a_restart_and_the_report_lists_assumptions() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("native.sqlite3");
    let request = Request::new("/p", "x", 1);
    {
        let store = Store::open(&db).unwrap();
        let mut e = Engine::start(&store, Config::default(), "r", request.id(), "/p", 2).unwrap();
        e.advance(Phase::Discovery, 3).unwrap();
        e.ask("q1", "Scope?", "Only export", "clarify:s0", 4)
            .unwrap();
        e.assume("q1", "Only export", "clarify:s0", 5).unwrap();
    }
    let store = Store::open(&db).unwrap();
    let e = Engine::open(&store, Config::default(), "r").unwrap();
    assert!(e.state().open_questions().is_empty());
    assert!(report::render(e.state()).contains("q1 Scope? (assumed by clarify:s0: Only export)"));
}

#[test]
fn a_question_raised_late_blocks_approval_but_not_after_it() {
    let (request, contract, approvals) = contract_with(Profile::Small, Level::Low);
    let mut e = Engine::start(
        MemoryLog::default(),
        Config::default(),
        "r",
        request.id(),
        "/p",
        2,
    )
    .unwrap();
    e.advance(Phase::Spec, 3).unwrap();
    e.advance(Phase::SpecReview, 4).unwrap();
    e.ask("late", "Wait, which file?", "data.csv", "review:r0", 5)
        .unwrap();
    assert!(e.advance(Phase::Approval, 6).is_err());
    e.answer("late", "data.csv", "user:me", 7).unwrap();
    e.advance(Phase::Approval, 8).unwrap();
    e.approve_contract(&contract, &approvals, 9).unwrap();
    e.advance(Phase::Planning, 10).unwrap();
    assert!(e.ask("q9", "too late", "x", "clarify:s0", 11).is_err());
}

// ----- spec review and approval ------------------------------------------

fn reviewed(contract: &Contract, decision: Decision) -> ApprovalLog {
    let mut log = ApprovalLog::default();
    log.review(contract, "review:r0", decision, "findings.md", 3)
        .unwrap();
    log
}

#[test]
fn a_failed_review_rejects_the_version_and_a_corrected_one_needs_a_new_review() {
    let (request, v1, _) = contract_with(Profile::Small, Level::Low);
    let mut e = Engine::start(
        MemoryLog::default(),
        Config::default(),
        "r",
        request.id(),
        "/p",
        2,
    )
    .unwrap();
    e.advance(Phase::Spec, 3).unwrap();
    e.advance(Phase::SpecReview, 4).unwrap();

    let mut log = reviewed(&v1, Decision::Fail);
    assert!(
        log.review(&v1, "review:r1", Decision::Pass, "", 4).is_err(),
        "no PASS after FAIL"
    );
    assert!(log.approve(&v1, ApprovalRole::User, "user:me", 4).is_err());
    let status = log.status(&v1);
    assert!(!status.approved && status.rejected.is_some());
    assert!(e.approve_contract(&v1, &log, 5).is_err());

    e.reject_contract(&v1, &log, 6).unwrap();
    assert_eq!(e.state().phase, Some(Phase::Spec), "back to the spec");
    assert_eq!(e.state().rejected, [v1.hash()]);
    e.reject_contract(&v1, &log, 7).unwrap();
    assert_eq!(e.state().rejected.len(), 1, "idempotent");

    // The corrected version is a new hash with no reviews yet.
    let mut body = v1.body().clone();
    body.will_do.push("Quote every field".into());
    let v2 = v1.revise("design:s0", body, vec![], None, 8).unwrap();
    assert!(!log.is_rejected(&v2));
    assert!(log.approve(&v2, ApprovalRole::User, "user:me", 9).is_ok());
    assert!(
        !log.status(&v2).approved,
        "the user approved, the review is missing"
    );
    log.review(&v2, "review:r1", Decision::Pass, "ok.md", 10)
        .unwrap();
    assert!(log.status(&v2).approved);
    e.advance(Phase::SpecReview, 11).unwrap();
    e.advance(Phase::Approval, 12).unwrap();
    assert!(
        e.approve_contract(&v1, &log, 13).is_err(),
        "v1 stays rejected"
    );
    e.approve_contract(&v2, &log, 14).unwrap();
    assert_eq!(e.state().approved_hash.as_deref(), Some(v2.hash()));
}

#[test]
fn a_review_fail_needs_findings_and_the_reviewer_is_not_the_author() {
    let (_, v1, _) = contract_with(Profile::Small, Level::Low);
    let mut log = ApprovalLog::default();
    assert!(log
        .review(&v1, "review:r0", Decision::Fail, "  ", 3)
        .is_err());
    assert!(log
        .review(&v1, "design:s0", Decision::Pass, "ok", 3)
        .is_err());
    assert!(log.review(&v1, "", Decision::Pass, "ok", 3).is_err());
    let mut other = ApprovalLog::default();
    let status = other
        .review(&v1, "review:r0", Decision::Fail, "x.md", 3)
        .unwrap()
        .clone();
    assert_eq!(status.report.as_deref(), Some("x.md"));
}

#[test]
fn rejecting_needs_a_failed_review_of_that_exact_version() {
    let (request, v1, _) = contract_with(Profile::Small, Level::Low);
    let mut e = Engine::start(
        MemoryLog::default(),
        Config::default(),
        "r",
        request.id(),
        "/p",
        2,
    )
    .unwrap();
    let pass = reviewed(&v1, Decision::Pass);
    assert!(e
        .reject_contract(&v1, &pass, 3)
        .unwrap_err()
        .contains("No reviewer failed"));
}

#[test]
fn an_unapprovable_spec_cannot_start_planning() {
    let request = Request::new("/p", "x", 1);
    let body = Body {
        requirements: vec![Requirement {
            id: "R1".into(),
            text: "a".into(),
            source: "assumption".into(),
        }],
        ..Body::default()
    };
    let bare =
        Contract::draft(&request, "design:s0", body, vec![], &template::builtin(), 2).unwrap();
    let mut approvals = ApprovalLog::default();
    approvals
        .approve(&bare, ApprovalRole::Reviewer, "review:r0", 3)
        .unwrap();
    approvals
        .approve(&bare, ApprovalRole::User, "user:me", 4)
        .unwrap();
    assert!(approvals.status(&bare).approved, "both signed");
    let mut e = Engine::start(
        MemoryLog::default(),
        Config::default(),
        "r",
        request.id(),
        "/p",
        2,
    )
    .unwrap();
    let err = e.approve_contract(&bare, &approvals, 5).unwrap_err();
    assert!(
        err.contains("fails lint") && err.contains("no classification"),
        "{err}"
    );
    assert!(e.state().approved_hash.is_none());

    // The same text with an assumption source is rejected at approval only.
    let (request, clean, approvals) = contract_with(Profile::Small, Level::Low);
    let mut body = clean.body().clone();
    body.requirements[0].source = "assumption".into();
    let assumed = clean.revise("design:s0", body, vec![], None, 6).unwrap();
    let mut log = ApprovalLog::default();
    log.approve(&assumed, ApprovalRole::Reviewer, "review:r0", 7)
        .unwrap();
    log.approve(&assumed, ApprovalRole::User, "user:me", 8)
        .unwrap();
    let mut e = Engine::start(
        MemoryLog::default(),
        Config::default(),
        "r2",
        request.id(),
        "/p",
        2,
    )
    .unwrap();
    assert!(e
        .approve_contract(&assumed, &log, 9)
        .unwrap_err()
        .contains("assumption"));
    e.approve_contract(&clean, &approvals, 10).unwrap();
}

// ----- classification and profile --------------------------------------------

#[test]
fn the_approved_classification_drives_who_plans_and_how_much_runs_at_once() {
    let mut small = run(
        Profile::Small,
        Level::Low,
        &[("a", "src/a"), ("b", "src/b")],
    );
    assert_eq!(small.state().planner(), Some(Planner::TrazoOrUser));
    assert_eq!(
        small.schedule(20).unwrap().len(),
        1,
        "SMALL has one feature chat"
    );

    let mut medium = run(
        Profile::Medium,
        Level::Low,
        &[("a", "src/a"), ("b", "src/b")],
    );
    assert_eq!(medium.state().planner(), Some(Planner::Orchestrator));
    assert_eq!(medium.schedule(20).unwrap().len(), 2);
}

#[test]
fn integration_applies_by_profile_risk_or_ticket_count() {
    for (profile, risk, applies) in [
        (Profile::Small, Level::Low, false),
        (Profile::Small, Level::Medium, false),
        (Profile::Small, Level::High, true),
        (Profile::Medium, Level::Low, true),
        (Profile::Large, Level::Low, true),
    ] {
        let e = run(profile, risk, &[("a", "src")]);
        assert_eq!(
            e.state().integration_applies(),
            applies,
            "{profile:?} {risk:?}"
        );
    }
    let e = run(
        Profile::Small,
        Level::Low,
        &[("a", "src/a"), ("b", "src/b")],
    );
    assert!(e.state().integration_applies(), "more than one ticket");
}

#[test]
fn high_risk_and_large_need_a_system_level_integration_to_accept() {
    let mut e = run(Profile::Small, Level::High, &[("a", "src")]);
    implement(&mut e, "a", "s1", "v1");
    pass_all(&mut e, "a", "review:s2");
    e.close_ticket("a", 40).unwrap();
    e.advance(Phase::Checks, 41).unwrap();
    e.advance(Phase::Verification, 42).unwrap();
    assert!(e
        .advance(Phase::Acceptance, 43)
        .unwrap_err()
        .contains("Integration applies"));
    let fp = e.state().integration_fingerprint();
    e.record_integration("review:s3", true, &fp, "", 44)
        .unwrap();
    let err = e.advance(Phase::Acceptance, 45).unwrap_err();
    assert!(err.contains("system-level"), "{err}");
    e.record_system_integration("review:s3", true, &fp, "", 46)
        .unwrap();
    e.advance(Phase::Integration, 47).unwrap();
    // S1 names a review: the integration does not stand in for it.
    let err = e.advance(Phase::Acceptance, 48).unwrap_err();
    assert!(
        err.contains("S1: needs an independent review of AC3"),
        "{err}"
    );
    e.review_criterion(
        "AC3",
        "review:s3",
        crate::workflow::ticket::Outcome::Pass,
        "read the code",
        Some("chat:3"),
        49,
    )
    .unwrap();
    e.advance(Phase::Acceptance, 50).unwrap();
}

#[test]
fn a_change_after_system_integration_asks_for_it_again() {
    let mut e = run(Profile::Large, Level::Low, &[("a", "src")]);
    implement(&mut e, "a", "s1", "v1");
    pass_all(&mut e, "a", "review:s2");
    e.close_ticket("a", 40).unwrap();
    let fp = e.state().integration_fingerprint();
    e.record_system_integration("review:s3", true, &fp, "", 41)
        .unwrap();
    e.invalidate(super::engine::Impact::Undeterminable("?".into()), 42)
        .unwrap();
    assert!(!e.state().integration_system && e.state().integration.is_none());
}

// ----- escalation ---------------------------------------------------------------

/// A ticket whose two attempts failed (limit 1): escalated and blocked.
fn escalated(store: impl super::log::EventLog) -> (Engine<impl super::log::EventLog>, u64) {
    let config = Config {
        max_retries: 1,
        ..Config::default()
    };
    let mut e = engine_with(
        store,
        config,
        &[spec("a", "src", &[])],
        Profile::Small,
        Level::Low,
    );
    for at in [20, 22] {
        let intent = e.schedule(at).unwrap();
        e.fail_intent(&intent[0].key(), "no harness", at + 1)
            .unwrap();
    }
    let at = e
        .state()
        .ticket("a")
        .unwrap()
        .escalation
        .clone()
        .unwrap()
        .at;
    (e, at)
}

#[test]
fn a_ticket_that_waits_for_the_user_blocks_the_whole_run() {
    use super::standing::{of, Act, Stage};
    let (mut e, at) = escalated(MemoryLog::default());
    let now = of(e.state(), &[], &[], true);
    assert_eq!(now.stage, Stage::Working);
    assert_eq!(now.line(), "In progress · 1 blocker");
    assert_eq!(now.act(), Some(Act::Ticket));
    assert!(now.blocks[0].lines[0].contains("retries exhausted after 2 attempts"));
    assert!(now.next.starts_with("Open the ticket"), "{}", now.next);
    e.resolve_escalation("a", at, UserDecision::Retry, 30)
        .unwrap();
    let now = of(e.state(), &[], &[], true);
    assert_eq!(now.line(), "In progress");
    assert_eq!(now.next, "The tickets continue.");
}

#[test]
fn a_retry_decision_grants_a_new_attempt_budget_and_is_recorded_once() {
    let (mut e, at) = escalated(MemoryLog::default());
    let seq = e.state().last_seq;
    let done = e
        .resolve_escalation("a", at, UserDecision::Retry, 30)
        .unwrap();
    assert!(!done.repeated);
    assert_eq!(done.next.len(), 1, "it is dispatched again at once");
    assert_eq!(done.next[0].key(), "dispatch:a:3");
    let t = e.state().ticket("a").unwrap();
    assert_eq!(
        (t.status, t.escalation.is_some()),
        (Status::InProgress, false)
    );
    assert_eq!(
        t.budget.retries,
        Some(3),
        "attempts made + a budget as big as before"
    );
    assert_eq!(e.state().decisions.len(), 1);
    assert!(report::render(e.state()).contains("a: you granted a new attempt budget"));

    // A second click (or a replay after a restart) changes nothing.
    let seq_after = e.state().last_seq;
    assert!(seq_after > seq);
    let again = e
        .resolve_escalation("a", at, UserDecision::Retry, 31)
        .unwrap();
    assert!(again.repeated && again.next.is_empty());
    assert_eq!(e.state().last_seq, seq_after);

    // The new budget is a real one: one automatic retry, then it asks again.
    e.fail_intent("dispatch:a:3", "still failing", 32).unwrap();
    assert!(e.state().needs_user().is_empty(), "attempt 3 is retried");
    let fourth = e.schedule(33).unwrap();
    e.fail_intent(&fourth[0].key(), "still failing", 34)
        .unwrap();
    let t = e.state().ticket("a").unwrap();
    assert_eq!(t.status, Status::Blocked);
    let again_at = t.escalation.clone().unwrap().at;
    assert_ne!(again_at, at, "a new escalation is a new question");
    // The old answer does not answer the new question.
    let stale = e.resolve_escalation("a", at, UserDecision::Cancel, 40);
    assert!(
        stale.unwrap().repeated,
        "that question was answered already"
    );
    assert_eq!(e.state().ticket("a").unwrap().status, Status::Blocked);
    let wrong = e.resolve_escalation("a", again_at + 1, UserDecision::Cancel, 41);
    assert!(wrong.unwrap_err().contains("no longer waits"));
}

#[test]
fn a_decision_survives_a_restart_and_is_not_applied_twice() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("native.sqlite3");
    let at;
    {
        let store = Store::open(&db).unwrap();
        let (mut e, escalated_at) = escalated(&store);
        at = escalated_at;
        e.resolve_escalation("a", at, UserDecision::Retry, 30)
            .unwrap();
    }
    let store = Store::open(&db).unwrap();
    let config = Config {
        max_retries: 1,
        ..Config::default()
    };
    let mut e = Engine::open(&store, config, "run1").unwrap();
    let seq = e.state().last_seq;
    assert_eq!(e.state().decisions.len(), 1);
    assert_eq!(e.state().ticket("a").unwrap().attempts, 3);
    let again = e
        .resolve_escalation("a", at, UserDecision::Retry, 99)
        .unwrap();
    assert!(again.repeated && again.next.is_empty());
    assert_eq!(e.state().last_seq, seq, "no event was appended");
    assert!(e.schedule(100).unwrap().is_empty(), "no second dispatch");
}

#[test]
fn a_resolved_decision_hands_the_ticket_back_for_checks_and_a_cancel_gives_it_up() {
    // The cause was the environment; the user fixed it.
    let (mut e, _) = escalated(MemoryLog::default());
    let mut e2 = {
        let specs = [spec("a", "src", &[])];
        engine_with(
            MemoryLog::default(),
            Config::default(),
            &specs,
            Profile::Small,
            Level::Low,
        )
    };
    implement(&mut e2, "a", "7", "v1");
    e2.environment_blocked("a", "quota reached", 25).unwrap();
    let at = e2
        .state()
        .ticket("a")
        .unwrap()
        .escalation
        .clone()
        .unwrap()
        .at;
    assert_eq!(e2.state().ticket("a").unwrap().status, Status::Blocked);
    let done = e2
        .resolve_escalation("a", at, UserDecision::Verify, 30)
        .unwrap();
    assert!(done.next.is_empty() && !done.repeated);
    let t = e2.state().ticket("a").unwrap();
    assert_eq!(t.status, Status::InReview, "it waits for its checks again");
    assert!(t.escalation.is_none() && t.blocked.is_none() && t.checks.is_empty());
    assert!(e2.state().needs_user().is_empty());
    // The new version is handed in and the checks decide, as for any ticket.
    e2.submit("a", fp("v2"), 31).unwrap();
    pass_all(&mut e2, "a", "review:9");
    e2.close_ticket("a", 32).unwrap();
    assert_eq!(e2.state().ticket("a").unwrap().status, Status::Done);

    // Cancel gives the first ticket up and answers the question once.
    let at = e
        .state()
        .ticket("a")
        .unwrap()
        .escalation
        .clone()
        .unwrap()
        .at;
    let done = e
        .resolve_escalation("a", at, UserDecision::Cancel, 30)
        .unwrap();
    assert!(!done.repeated);
    let t = e.state().ticket("a").unwrap();
    assert_eq!(t.status, Status::Cancelled);
    assert!(e.state().needs_user().is_empty());
    assert!(
        e.resolve_escalation("a", at, UserDecision::Cancel, 31)
            .unwrap()
            .repeated
    );
}

#[test]
fn only_a_blocked_escalated_ticket_can_be_resolved() {
    let (mut e, at) = escalated(MemoryLog::default());
    e.cancel("a", "no", 30).unwrap();
    let err = e
        .resolve_escalation("a", at, UserDecision::Retry, 31)
        .unwrap_err();
    assert!(err.contains("no longer waits"), "{err}");
}

#[test]
fn exhausted_retries_escalate_to_the_user_instead_of_blocking_silently() {
    let config = Config {
        max_retries: 1,
        ..Config::default()
    };
    let specs = [spec("a", "src", &[])];
    let mut e = engine_with(
        MemoryLog::default(),
        config,
        &specs,
        Profile::Small,
        Level::Low,
    );
    let first = e.schedule(20).unwrap();
    e.fail_intent(&first[0].key(), "no harness", 21).unwrap();
    assert!(
        e.state().needs_user().is_empty(),
        "the first retry is automatic"
    );
    let second = e.schedule(22).unwrap();
    e.fail_intent(&second[0].key(), "no harness", 23).unwrap();

    let t = e.state().ticket("a").unwrap();
    assert_eq!(t.status, Status::Blocked);
    let needs = e.state().needs_user();
    assert_eq!(needs.len(), 1);
    assert_eq!(needs[0].0, "a");
    assert!(
        needs[0].1.contains("retries exhausted after 2 attempts"),
        "{needs:?}"
    );
    assert!(e.schedule(24).unwrap().is_empty(), "no loop");
    assert!(report::render(e.state()).contains("a waits for your decision"));

    // The user gives it one more attempt; failing again asks again.
    e.unblock("a", 25).unwrap();
    assert!(e.state().needs_user().is_empty());
    let third = e.schedule(26).unwrap();
    assert_eq!(third[0].key(), "dispatch:a:3");
    e.fail_intent(&third[0].key(), "still no harness", 27)
        .unwrap();
    assert_eq!(e.state().needs_user().len(), 1);
    e.cancel("a", "giving up", 28).unwrap();
    assert!(e.state().needs_user().is_empty());
}

#[test]
fn a_ticket_budget_overrides_the_retries_and_the_time_limit() {
    let specs = [spec("a", "src", &[])];
    let mut e = engine_with(
        MemoryLog::default(),
        Config::default(),
        &specs,
        Profile::Small,
        Level::Low,
    );
    let budget = TicketBudget {
        retries: Some(0),
        minutes: Some(1),
        subagents: Some(1),
    };
    e.set_budget("a", budget, 19).unwrap();
    let first = e.schedule(20).unwrap();
    e.complete_intent(&first[0].key(), Some("s1"), 21).unwrap();
    assert_eq!(e.next_deadline(0), Some(60_020));
    assert!(e.expire(0, 60_019).unwrap().is_empty(), "inside its minute");
    // The app was closed until 50 000: that time was not spent on it.
    assert_eq!(e.next_deadline(50_000), Some(110_000));
    assert!(e.expire(50_000, 60_020).unwrap().is_empty());
    let stops = e.expire(0, 60_020).unwrap();
    assert_eq!(e.next_deadline(0), None, "nothing is at work");
    assert_eq!(stops.len(), 1);
    let needs = e.state().needs_user();
    assert!(
        needs[0].1.contains("timed out after 1 minutes"),
        "{needs:?}"
    );
    assert!(e.set_budget("zzz", budget, 90).is_err());
}

#[test]
fn an_environment_blocker_is_reported_at_once_and_never_retried() {
    let specs = [spec("a", "src", &[])];
    let mut e = engine_with(
        MemoryLog::default(),
        Config::default(),
        &specs,
        Profile::Small,
        Level::Low,
    );
    let first = e.schedule(20).unwrap();
    e.complete_intent(&first[0].key(), Some("s1"), 21).unwrap();
    let stops = e.environment_blocked("a", "quota exhausted", 22).unwrap();
    assert_eq!(
        stops,
        [Intent::Stop {
            ticket: "a".into(),
            session: "s1".into()
        }]
    );
    let t = e.state().ticket("a").unwrap();
    assert_eq!((t.status, t.attempts), (Status::Blocked, 1));
    assert!(t.blocked.as_deref().unwrap().contains("not retried"));
    assert_eq!(
        e.state().needs_user()[0].1,
        "blocked by the environment: quota exhausted"
    );
    e.complete_intent(&stops[0].key(), None, 23).unwrap();
    assert!(e.schedule(23).unwrap().is_empty());
    e.unblock("a", 24).unwrap();
    assert_eq!(e.schedule(25).unwrap()[0].key(), "dispatch:a:2");
    assert!(e.environment_blocked("zzz", "x", 26).is_err());
}

// ----- pause, resume, cancel ----------------------------------------------------

fn running(config: Config) -> Mem {
    let specs = [spec("a", "src/a", &[]), spec("b", "src/a/deep", &[])];
    let mut e = engine_with(
        MemoryLog::default(),
        config,
        &specs,
        Profile::Medium,
        Level::Low,
    );
    let first = e.schedule(20).unwrap();
    assert_eq!(first.len(), 1, "b overlaps a");
    e.complete_intent("dispatch:a:1", Some("s1"), 21).unwrap();
    e
}

#[test]
fn pause_stops_the_work_keeps_the_chat_and_the_scope_and_resume_continues_it() {
    let mut e = running(Config::default());
    let paused = e.pause("a", 100).unwrap();
    assert_eq!(paused.key(), "pause:a:s1:1");
    let t = e.state().ticket("a").unwrap();
    assert_eq!(
        (t.status, t.paused, t.session.as_deref()),
        (Status::InProgress, Some(100), Some("s1"))
    );
    assert_eq!(t.attempts, 1);
    assert!(e.pause("a", 101).unwrap_err().contains("already paused"));
    assert!(e.submit("a", fp("v1"), 102).unwrap_err().contains("paused"));
    assert!(
        e.schedule(103).unwrap().is_empty(),
        "b still waits for a's scope"
    );
    assert!(e.pause("b", 104).is_err(), "nothing runs for b");

    let resumed = e.resume("a", 200).unwrap();
    assert_eq!(resumed.key(), "resume:a:s1:1");
    assert!(e.resume("a", 201).is_err());
    let t = e.state().ticket("a").unwrap();
    assert_eq!(t.paused, None);
    assert_eq!(t.started_at, Some(20 + 100), "paused time is not charged");
    assert!(
        e.state().pending_intents().len() >= 2,
        "the chat actions are intents"
    );
    e.submit("a", fp("v1"), 202).unwrap();

    // A second pause is a new action, not a repeat of the first.
    let mut e = running(Config::default());
    e.pause("a", 100).unwrap();
    e.resume("a", 110).unwrap();
    assert_eq!(e.pause("a", 120).unwrap().key(), "pause:a:s1:2");
}

#[test]
fn a_paused_ticket_does_not_time_out_and_survives_a_restart() {
    let config = Config {
        ticket_minutes: 1,
        ..Config::default()
    };
    let mut e = running(config);
    e.pause("a", 30).unwrap();
    assert!(
        e.expire(0, 100_000).unwrap().is_empty(),
        "paused tickets do not expire"
    );
    assert_eq!(e.next_deadline(0), None);
    e.resume("a", 100_000).unwrap();
    assert!(
        e.expire(0, 100_010).unwrap().is_empty(),
        "only 10 ms + 10 ms of work so far"
    );
    assert_eq!(
        e.expire(0, 160_000).unwrap().len(),
        1,
        "now past its minute"
    );

    let mut e = running(Config::default());
    e.pause("a", 30).unwrap();
    let stored = e.events_since(0).unwrap();
    let rebuilt = super::engine::State::replay("run1", &stored);
    assert_eq!(&rebuilt, e.state());
    assert_eq!(rebuilt.ticket("a").unwrap().paused, Some(30));
}

#[test]
fn cancelling_a_paused_ticket_stops_its_chat_and_clears_the_pause() {
    let mut e = running(Config::default());
    e.pause("a", 30).unwrap();
    let stops = e.cancel("a", "user cancelled", 40).unwrap();
    assert_eq!(
        stops,
        [Intent::Stop {
            ticket: "a".into(),
            session: "s1".into()
        }]
    );
    let t = e.state().ticket("a").unwrap();
    assert_eq!((t.status, t.paused), (Status::Cancelled, None));
    assert!(e.resume("a", 41).is_err());
}

#[test]
fn cancelling_before_the_chat_exists_stops_it_as_soon_as_it_is_created() {
    let specs = [spec("a", "src", &[])];
    let mut e = engine_with(
        MemoryLog::default(),
        Config::default(),
        &specs,
        Profile::Small,
        Level::Low,
    );
    let first = e.schedule(20).unwrap();
    assert!(
        e.cancel("a", "changed my mind", 21).unwrap().is_empty(),
        "no session yet"
    );
    let stops = e.complete_intent(&first[0].key(), Some("s9"), 22).unwrap();
    assert_eq!(
        stops,
        [Intent::Stop {
            ticket: "a".into(),
            session: "s9".into()
        }]
    );
    assert!(
        e.complete_intent(&first[0].key(), Some("s9"), 23)
            .unwrap()
            .is_empty(),
        "once"
    );
    assert_eq!(
        e.state().pending_intents().len(),
        1,
        "only the stop is pending"
    );
}

#[test]
fn cancelling_the_run_stops_chats_created_later_and_fail_does_not_retry() {
    let specs = [spec("a", "src/a", &[]), spec("b", "src/b", &[])];
    let mut e = engine_with(
        MemoryLog::default(),
        Config::default(),
        &specs,
        Profile::Medium,
        Level::Low,
    );
    e.schedule(20).unwrap();
    e.complete_intent("dispatch:a:1", Some("s1"), 21).unwrap();
    let stops = e.cancel_run("user cancelled", 22).unwrap();
    assert_eq!(stops.len(), 1);
    assert!(
        e.complete_intent("dispatch:b:1", Some("s2"), 23)
            .unwrap()
            .len()
            == 1
    );
    assert!(e.schedule(24).is_err(), "a cancelled run schedules nothing");
}

#[test]
fn restart_after_cancel_does_not_redo_a_dispatch_nor_repeat_a_stop() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("native.sqlite3");
    {
        let store = Store::open(&db).unwrap();
        let specs = [spec("a", "src/a", &[]), spec("b", "src/b", &[])];
        let mut e = engine_with(
            &store,
            Config::default(),
            &specs,
            Profile::Medium,
            Level::Low,
        );
        e.schedule(20).unwrap();
        e.complete_intent("dispatch:a:1", Some("s1"), 21).unwrap();
        e.cancel("a", "no", 22).unwrap();
        e.cancel("b", "no", 22).unwrap();
    }
    let store = Store::open(&db).unwrap();
    let mut e = Engine::open(&store, Config::default(), "run1").unwrap();
    // b's chat was never created: abandoned, not redone. The stop for a is
    // still pending and is handed back once.
    let redo = e.recover(|_, _| None, 30).unwrap();
    assert_eq!(
        redo,
        [Intent::Stop {
            ticket: "a".into(),
            session: "s1".into()
        }]
    );
    assert!(matches!(
        e.state().intents["dispatch:b:1"].state,
        IntentState::Failed { .. }
    ));
    // The chat of b turns up (tagged with its key): it is stopped, once.
    let mut e = Engine::open(&store, Config::default(), "run1").unwrap();
    let again = e
        .recover(|k, _| (k == "stop:a:s1").then(|| "x".into()), 31)
        .unwrap();
    assert!(
        again.is_empty(),
        "found stop completes, the abandoned dispatch is closed"
    );
}

#[test]
fn a_chat_being_stopped_keeps_its_scope_busy_until_the_stop_completes() {
    let config = Config {
        ticket_minutes: 1,
        ..Config::default()
    };
    let mut e = running(config);
    let stops = e.expire(0, 70_000).unwrap();
    assert_eq!(stops.len(), 1);
    assert_eq!(
        e.state().ticket("a").unwrap().status,
        Status::Pending,
        "a retry is allowed"
    );
    assert!(
        e.schedule(70_001).unwrap().is_empty(),
        "the old chat may still be writing"
    );
    e.complete_intent(&stops[0].key(), None, 70_002).unwrap();
    let next = e.schedule(70_003).unwrap();
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].key(), "dispatch:a:2", "a goes first; b overlaps it");
}

#[test]
fn overlapping_scopes_never_run_together_and_dependents_wait() {
    let mut e = run(
        Profile::Medium,
        Level::Low,
        &[("a", "src"), ("b", "src/x"), ("c", "docs")],
    );
    let ids: Vec<String> = e
        .schedule(20)
        .unwrap()
        .iter()
        .map(|i| i.ticket().to_string())
        .collect();
    assert_eq!(ids, ["a", "c"]);
    let specs = [spec("a", "src/a", &[]), spec("b", "docs", &["a"])];
    let mut e = engine_with(
        MemoryLog::default(),
        Config::default(),
        &specs,
        Profile::Medium,
        Level::Low,
    );
    assert_eq!(e.schedule(20).unwrap().len(), 1, "b waits for a");
    assert_eq!(e.state().waiting_on("b"), ["a"]);
    assert!(e.state().waiting_on("a").is_empty());
    assert_eq!(e.state().waiting_on("nope"), Vec::<String>::new());
}

#[test]
fn editing_a_ticket_into_a_dependency_cycle_is_rejected() {
    let specs = [spec("a", "src/a", &[]), spec("b", "src/b", &["a"])];
    let mut e = engine_with(
        MemoryLog::default(),
        Config::default(),
        &specs,
        Profile::Medium,
        Level::Low,
    );
    let err = e.edit_ticket(spec("a", "src/a", &["b"]), 30).unwrap_err();
    assert!(err.contains("cycle"), "{err}");
    assert!(
        e.create_ticket(spec("c", "src/c", &["ghost"]), 31).is_err(),
        "unknown dependency"
    );
    assert!(
        e.edit_ticket(spec("a", "src/a", &["a"]), 32).is_err(),
        "itself"
    );
}

// ----- context and cost --------------------------------------------------------

#[test]
fn glossary_and_adr_paths_and_limits_reach_the_context_pack_not_their_text() {
    let (_, v1, _) = contract_with(Profile::Small, Level::Low);
    let mut body = v1.body().clone();
    body.spec.references = vec![
        Reference::new(RefKind::Glossary, "docs/GLOSSARY.md").unwrap(),
        Reference::new(RefKind::Adr, "docs/adr/0014-profiles.md").unwrap(),
    ];
    let contract = v1.revise("design:s0", body, vec![], None, 5).unwrap();
    let specs = [spec("a", "src", &[])];
    let mut e = engine_with(
        MemoryLog::default(),
        Config::default(),
        &specs,
        Profile::Small,
        Level::Low,
    );
    e.set_budget(
        "a",
        TicketBudget {
            retries: Some(2),
            minutes: Some(30),
            subagents: Some(1),
        },
        19,
    )
    .unwrap();
    let pkg = context::package(e.state(), Some(&contract), "a", Role::Implement).unwrap();
    assert!(pkg
        .references
        .contains(&"glossary docs/GLOSSARY.md".to_string()));
    assert!(pkg
        .references
        .contains(&"adr docs/adr/0014-profiles.md".to_string()));
    assert!(pkg.limits.contains(&"wall time: 30 minutes".to_string()));
    assert!(pkg
        .limits
        .contains(&"implementation subagents: 1".to_string()));
    let prompt = pkg.to_prompt();
    assert!(
        prompt.contains("Limits:\n- report back in at most 10 lines"),
        "{prompt}"
    );
    // Without a contract the package carries no references.
    let bare = context::package(e.state(), None, "a", Role::Implement).unwrap();
    assert!(bare
        .references
        .iter()
        .all(|r| !r.starts_with("glossary") && !r.starts_with("adr")));
}

#[test]
fn reports_are_bounded() {
    assert!(context::check_report("one\n\ntwo\nthree").is_ok());
    let long = (1..=11)
        .map(|n| format!("line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(context::check_report(&long)
        .unwrap_err()
        .contains("11 lines"));
    assert!(context::check_report(&long.lines().take(10).collect::<Vec<_>>().join("\n")).is_ok());
}

#[test]
fn a_report_of_ten_lines_is_still_bounded_in_characters() {
    // Section 5: ten lines allowed a 12,000-character single line.
    let one_line = "x".repeat(12_000);
    assert!(context::check_report(&one_line)
        .unwrap_err()
        .contains("12000 characters"));
    let wide = vec!["y".repeat(200); 10].join("\n");
    assert!(context::check_report(&wide).is_err(), "ten long lines");
    let summary = context::summarize(&one_line);
    assert!(summary.chars().count() <= context::REPORT_MAX_CHARS + 1);
    assert!(summary.starts_with("xxx") && summary.ends_with('\u{2026}'));
    assert!(
        context::check_report(&summary).is_ok(),
        "the summary is a valid report"
    );
    let summary = context::summarize(&wide);
    assert!(context::check_report(&summary).is_ok());
    // Within the limits the text is passed on untouched.
    let fine = "Changed src/a.rs; tests pass.\nSee ev/unit.log";
    assert_eq!(context::summarize(fine), fine);
    assert!(context::check_report(&"z".repeat(context::REPORT_MAX_CHARS)).is_ok());
}

#[test]
fn events_stored_before_these_rules_still_load() {
    let approved: Event =
        serde_json::from_str(r#"{"type":"contract_approved","hash":"sha256:ab","at":3}"#).unwrap();
    assert!(matches!(
        approved,
        Event::ContractApproved {
            classification: None,
            ..
        }
    ));
    let integration: Event = serde_json::from_str(
        r#"{"type":"integration_recorded","verdict":{"verifier":"v","pass":true,"fingerprint":"f","notes":"","at":1}}"#,
    )
    .unwrap();
    assert!(matches!(
        integration,
        Event::IntegrationRecorded { system: false, .. }
    ));
    let old: super::contract::Approval =
        serde_json::from_str(r#"{"role":"reviewer","identity":"r","contract_hash":"h","at":1}"#)
            .unwrap();
    assert_eq!(old.decision, Decision::Pass);
}
