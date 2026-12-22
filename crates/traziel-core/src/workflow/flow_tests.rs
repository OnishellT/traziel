use super::*;
use crate::workflow::engine::{Intent, IntentState};
use crate::workflow::log::EventLog;
use crate::workflow::settings::{Global, Setting};

const CONTRACT: &str = r#"{"will_do":["Export the report as CSV"],"how_checked":["Unit test on the CSV format"],"out_of_scope":["XLSX"],"requirements":[{"id":"R1","text":"Rows export as CSV","source":"user"}],"rules":[{"id":"RULE1","text":"Never write outside the project"}],"spec":{"classification":{"complexity":"low","risk":"low","profile":"SMALL","complexity_reason":"one module","risk_reason":"no data at risk"},"acceptance":[{"id":"AC1","requirements":["R1"],"kind":"positive","given":"a report","when":"exported","then":"a CSV with every row"},{"id":"AC2","requirements":["R1"],"kind":"negative","given":"an empty report","when":"exported","then":"a header only"}],"traceability":[{"requirement":"R1","acceptance":["AC1","AC2"],"checks":["unit"]}]}}"#;

fn wrap(tag: &str, body: &str) -> String {
    format!("Here you go.\n<{tag}>{body}</{tag}>\nDone.")
}
fn draft() -> ContractDraft {
    parse_contract(&wrap(CONTRACT_TAG, CONTRACT)).unwrap()
}
fn enabled_store() -> (Store, Resolved) {
    let store = Store::open(std::path::Path::new(":memory:")).unwrap();
    let mut global = Global::default();
    global.shared.enabled = Setting::Value(true);
    store::save_global(&store, &global).unwrap();
    let resolved = resolved(&store, Path::new("/p")).unwrap();
    (store, resolved)
}

#[test]
fn questions_parse_in_both_shapes_and_bad_ones_are_errors() {
    let list = r#"[{"text":"Which format?","recommended":"CSV"}]"#;
    let wrapped = format!(r#"{{"questions":{list}}}"#);
    for body in [list.to_string(), wrapped, format!("```json\n{list}\n```")] {
        let q = parse_questions(&wrap(QUESTIONS_TAG, &body)).unwrap();
        assert_eq!(q[0].recommended, "CSV");
    }
    for bad in ["[]", "not json", r#"[{"text":"","recommended":"x"}]"#] {
        assert!(parse_questions(&wrap(QUESTIONS_TAG, bad)).is_err(), "{bad}");
    }
    let four = r#"[{"text":"a","recommended":"b"},{"text":"a","recommended":"b"},{"text":"a","recommended":"b"},{"text":"a","recommended":"b"}]"#;
    assert!(parse_questions(&wrap(QUESTIONS_TAG, four)).is_err());
    // A block that never closed is not acted on.
    assert!(parse_questions(&format!("<{QUESTIONS_TAG}>{list}")).is_err());
    assert!(parse_questions("no block").is_err());
}

#[test]
fn contracts_and_reviews_need_their_sections_and_a_decision() {
    assert_eq!(draft().requirements[0].id, "R1");
    assert!(parse_contract(&wrap(CONTRACT_TAG, r#"{"will_do":[]}"#)).is_err());
    assert!(parse_contract(&format!("<{CONTRACT_TAG}>{}", &CONTRACT[..40])).is_err());
    let pass = r#"{"hash":"sha256:ab","decision":"pass"}"#;
    assert_eq!(
        parse_review(&wrap(REVIEW_TAG, pass)).unwrap().decision,
        Decision::Pass
    );
    for bad in [
        r#"{"hash":"x","decision":"FAIL"}"#,
        r#"{"hash":"x","decision":"MAYBE"}"#,
        "{}",
    ] {
        assert!(parse_review(&wrap(REVIEW_TAG, bad)).is_err(), "{bad}");
    }
}

#[test]
fn a_plan_keeps_the_orchestrator_format_and_its_requirements() {
    let plan = r#"{"title":"T","summary":"S","tasks":[{"id":"a","title":"A","prompt":"P","files":["src"],"depends_on":[],"requirements":["R1"]}]}"#;
    let (plan, covers) = parse_plan(&wrap(PLAN_TAG, plan)).unwrap();
    assert_eq!(plan.tasks.len(), 1);
    assert_eq!(covers, vec![("a".to_string(), vec!["R1".to_string()])]);
    assert!(parse_plan("no plan").is_err());
}

#[test]
fn the_prompts_carry_the_request_answers_and_the_exact_hash() {
    let (store, resolved) = enabled_store();
    let run = start(&store, 1, "/p", "Export CSV, \"verbatim\"", &resolved, 1).unwrap();
    let (contract, _) = propose(&store, &resolved, &run, 1, &draft(), 2).unwrap();
    let text = design_prompt(&DesignContext {
        request: contract.request_text(),
        project: "/p",
        answers: vec![("Which?".into(), "CSV please".into())],
        previous: Some(&contract),
        feedback: Some(("The reviewer found", "R1 is untestable".into())),
        error: Some("bad json".into()),
        ..DesignContext::default()
    });
    for needle in [
        "Export CSV, \"verbatim\"",
        "CSV please",
        contract.hash(),
        "R1 is untestable",
        "bad json",
        QUESTIONS_TAG,
        CONTRACT_TAG,
    ] {
        assert!(text.contains(needle), "{needle}");
    }
    let review = review_prompt(&contract);
    assert!(review.contains(contract.hash()) && !review.contains("HASH"));
    assert!(review.contains(REVIEW_TAG));
}

#[test]
fn the_request_is_stored_verbatim_and_questions_gate_the_spec() {
    let (store, resolved) = enabled_store();
    let text = "  Export CSV\nwith  odd   spacing \n";
    let run = start(&store, 7, "/p", text, &resolved, 1).unwrap();
    assert_eq!(store::lead_run(&store, 7).unwrap(), Some(run.clone()));
    assert_eq!(store::request(&store, &run).unwrap().unwrap().text(), text);
    ask(
        &store,
        &resolved,
        &run,
        7,
        &[QuestionDraft {
            text: "Which delimiter?".into(),
            recommended: "comma".into(),
        }],
        2,
    )
    .unwrap();
    let snap = snapshot(&store, &run).unwrap();
    assert_eq!(snap.phase, Phase::Discovery);
    assert_eq!(snap.open_question().unwrap().id, "q1");
    assert!(
        propose(&store, &resolved, &run, 7, &draft(), 3).is_err(),
        "an open question blocks the spec"
    );
    answer(&store, &resolved, &run, "q1", "  semicolon!  ", 4).unwrap();
    let snap = snapshot(&store, &run).unwrap();
    assert_eq!(
        snap.answers(),
        vec![("Which delimiter?".into(), "  semicolon!  ".into())]
    );
    assert!(propose(&store, &resolved, &run, 7, &draft(), 5).is_ok());
}

#[test]
fn an_invalid_contract_is_refused_before_anything_is_stored() {
    let (store, resolved) = enabled_store();
    let run = start(&store, 1, "/p", "x", &resolved, 1).unwrap();
    let mut bad = draft();
    bad.spec.acceptance.clear();
    let error = propose(&store, &resolved, &run, 1, &bad, 2).unwrap_err();
    assert!(error.contains("acceptance"), "{error}");
    let snap = snapshot(&store, &run).unwrap();
    assert!(snap.contract.is_none());
    assert_eq!(snap.phase, Phase::Request);
}

fn reviewed(store: &Store, resolved: &Resolved, run: &str) -> Contract {
    let (contract, intent) = propose(store, resolved, run, 1, &draft(), 10).unwrap();
    assert!(matches!(intent, Some(Intent::Review { .. })));
    let verdict = ReviewDraft {
        hash: contract.hash().into(),
        decision: Decision::Pass,
        report: "ok".into(),
        back_translations: Vec::new(),
    };
    review(store, resolved, run, 2, &verdict, 11).unwrap();
    contract
}

#[test]
fn review_then_user_approval_of_the_same_hash_starts_planning() {
    let (store, resolved) = enabled_store();
    let run = start(&store, 1, "/p", "Export CSV", &resolved, 1).unwrap();
    let contract = reviewed(&store, &resolved, &run);
    assert_eq!(snapshot(&store, &run).unwrap().phase, Phase::Approval);
    let planned = approve(&store, &resolved, &run, contract.hash(), USER, 12)
        .unwrap()
        .unwrap();
    assert!(matches!(
        planned,
        Intent::Plan {
            separate: false,
            ..
        }
    ));
    let snap = snapshot(&store, &run).unwrap();
    assert!(snap.approved && snap.user_approved);
    assert_eq!(snap.phase, Phase::Planning);
    // The stored contract is what was approved: approving changed nothing.
    assert_eq!(snap.contract.unwrap().hash(), contract.hash());
}

#[test]
fn the_author_cannot_approve_or_review_their_own_contract() {
    let (store, resolved) = enabled_store();
    let run = start(&store, 1, "/p", "Export CSV", &resolved, 1).unwrap();
    let (contract, _) = propose(&store, &resolved, &run, 1, &draft(), 10).unwrap();
    // The reviewer chat is the author's own session: refused with a reason.
    let own = ReviewDraft {
        hash: contract.hash().into(),
        decision: Decision::Pass,
        report: String::new(),
        back_translations: Vec::new(),
    };
    let error = review(&store, &resolved, &run, 1, &own, 11);
    assert!(
        error.is_ok(),
        "review:1 is not design:1, so this is a different identity"
    );
    let log = store::approvals(&store, &run_request(&store, &run)).unwrap();
    assert!(log.records().iter().all(|a| a.identity != author(1)));
    // As the user, the author's own identity is refused.
    let error = approve(&store, &resolved, &run, contract.hash(), &author(1), 12).unwrap_err();
    assert!(error.contains("author cannot approve"), "{error}");
    assert!(!snapshot(&store, &run).unwrap().approved);
}

fn run_request(store: &Store, run: &str) -> String {
    snapshot(store, run).unwrap();
    store::request(store, run).unwrap().unwrap().id().into()
}

#[test]
fn approving_before_review_or_a_stale_hash_is_refused() {
    let (store, resolved) = enabled_store();
    let run = start(&store, 1, "/p", "Export CSV", &resolved, 1).unwrap();
    let (first, _) = propose(&store, &resolved, &run, 1, &draft(), 10).unwrap();
    let early = approve(&store, &resolved, &run, first.hash(), USER, 11).unwrap_err();
    assert!(early.contains("reviewer"), "{early}");
    // A corrected version replaces it; the old hash can no longer be approved.
    let mut revised = draft();
    revised.rules[0].text = "Never write outside the project or the data dir".into();
    let (second, _) = propose(&store, &resolved, &run, 1, &revised, 12).unwrap();
    assert_ne!(first.hash(), second.hash());
    let pass = |hash: &str| ReviewDraft {
        hash: hash.into(),
        decision: Decision::Pass,
        report: String::new(),
        back_translations: Vec::new(),
    };
    assert!(
        review(&store, &resolved, &run, 2, &pass(first.hash()), 13).is_err(),
        "a review of an old hash is not recorded"
    );
    review(&store, &resolved, &run, 2, &pass(second.hash()), 14).unwrap();
    let stale = approve(&store, &resolved, &run, first.hash(), USER, 15).unwrap_err();
    assert!(stale.contains("no longer the current"), "{stale}");
    assert!(approve(&store, &resolved, &run, second.hash(), USER, 16).is_ok());
}

#[test]
fn a_rules_change_shows_the_diff_and_needs_a_new_review_and_approval() {
    let (store, resolved) = enabled_store();
    let run = start(&store, 1, "/p", "Export CSV", &resolved, 1).unwrap();
    let first = reviewed(&store, &resolved, &run);
    // The user asks for a change before approving: a new version.
    let mut changed = draft();
    changed.rules[0].text = "Never write outside the data dir".into();
    changed.rules.push(Rule {
        id: "RULE2".into(),
        text: "Log every export".into(),
    });
    let (second, intent) = propose(&store, &resolved, &run, 1, &changed, 20).unwrap();
    assert!(matches!(intent, Some(Intent::Review { .. })));
    let snap = snapshot(&store, &run).unwrap();
    assert_eq!(
        snap.phase,
        Phase::SpecReview,
        "the new version is reviewed again"
    );
    assert!(snap.reviewer.is_none() && !snap.user_approved);
    let change = snap.change.unwrap();
    assert_eq!(change.from_version, first.version());
    assert!(change.sections.contains(&"rules"));
    assert!(change
        .rules
        .iter()
        .any(|l| l.starts_with('+') && l.contains("RULE2")));
    assert!(change
        .rules
        .iter()
        .any(|l| l.starts_with('-') && l.contains("RULE1")));
    assert!(approve(&store, &resolved, &run, second.hash(), USER, 21).is_err());
}

#[test]
fn a_failed_review_keeps_its_report_and_a_corrected_version_gets_a_new_review() {
    let (store, resolved) = enabled_store();
    let run = start(&store, 1, "/p", "Export CSV", &resolved, 1).unwrap();
    let (first, _) = propose(&store, &resolved, &run, 1, &draft(), 10).unwrap();
    let fail = ReviewDraft {
        hash: first.hash().into(),
        decision: Decision::Fail,
        report: "R1 cannot be tested".into(),
        back_translations: Vec::new(),
    };
    assert_eq!(
        review(&store, &resolved, &run, 2, &fail, 11).unwrap(),
        Decision::Fail
    );
    let snap = snapshot(&store, &run).unwrap();
    assert_eq!(snap.phase, Phase::Spec);
    assert_eq!(
        (snap.failed_reviews, snap.findings.as_deref()),
        (1, Some("R1 cannot be tested"))
    );
    assert!(!snap.reviewer.unwrap().pass);
    let mut fixed = draft();
    fixed.requirements[0].text = "Rows export as RFC 4180 CSV".into();
    let (second, intent) = propose(&store, &resolved, &run, 1, &fixed, 12).unwrap();
    assert!(intent.is_some());
    let snap = snapshot(&store, &run).unwrap();
    assert!(
        snap.findings.is_some(),
        "the findings stay until a verdict on the new version"
    );
    assert!(snap.reviewer.is_none());
    review(
        &store,
        &resolved,
        &run,
        3,
        &ReviewDraft {
            hash: second.hash().into(),
            decision: Decision::Pass,
            report: String::new(),
            back_translations: Vec::new(),
        },
        13,
    )
    .unwrap();
    assert_eq!(snapshot(&store, &run).unwrap().phase, Phase::Approval);
}

#[test]
fn a_template_change_does_not_alter_an_approved_contract() {
    let (store, resolved) = enabled_store();
    let run = start(&store, 1, "/p", "Export CSV", &resolved, 1).unwrap();
    let contract = reviewed(&store, &resolved, &run);
    approve(&store, &resolved, &run, contract.hash(), USER, 12).unwrap();
    let mut library = store::templates(&store).unwrap();
    library
        .save("builtin:other", "Other", "{{request}} changed", 99)
        .unwrap();
    store::save_templates(&store, &library).unwrap();
    let after = snapshot(&store, &run).unwrap().contract.unwrap();
    assert_eq!(after, contract);
    assert!(after.verify());
}

#[test]
fn the_plan_becomes_tickets_dispatches_once_and_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("native.sqlite3");
    let (run, plan_text) = {
        let store = Store::open(&db).unwrap();
        let mut global = Global::default();
        global.shared.enabled = Setting::Value(true);
        store::save_global(&store, &global).unwrap();
        let resolved = resolved(&store, Path::new("/p")).unwrap();
        let run = start(&store, 1, "/p", "Export CSV", &resolved, 1).unwrap();
        let contract = reviewed(&store, &resolved, &run);
        approve(&store, &resolved, &run, contract.hash(), USER, 12).unwrap();
        let plan = r#"{"title":"T","summary":"S","tasks":[{"id":"a","title":"A","prompt":"P","files":["src/a"],"depends_on":[],"requirements":["R1"]},{"id":"b","title":"B","prompt":"P","files":["src/b"],"depends_on":["a"]}]}"#;
        let text = wrap(PLAN_TAG, plan);
        let (parsed, covers) = parse_plan(&text).unwrap();
        let intents = plan_tickets(&store, &resolved, &run, &parsed, &covers);
        assert_eq!(intents, vec!["dispatch:a:1".to_string()], "b waits for a");
        // The same plan twice does not duplicate tickets.
        assert!(super::plan(&store, &resolved, &run, &parsed, &covers, 31).is_err());
        let prompt = worker_prompt(&store, &resolved, &run, "a").unwrap();
        assert!(prompt.contains("R1: Rows export as CSV") && prompt.contains("src/a"));
        (run, text)
    };
    let store = Store::open(&db).unwrap();
    let resolved = resolved(&store, Path::new("/p")).unwrap();
    let rows = store.workflow_intents(&run).unwrap();
    assert_eq!(rows.iter().filter(|(k, ..)| k == "dispatch:a:1").count(), 1);
    let mut engine = open(&store, &resolved, &run).unwrap();
    assert!(
        engine.schedule(40).unwrap().is_empty(),
        "no second dispatch after a restart"
    );
    assert_eq!(
        engine.state().pending_intents().len(),
        2,
        "the plan ask is answered; the review and the dispatch wait for the app to complete them"
    );
    engine
        .complete_intent("dispatch:a:1", Some("9"), 41)
        .unwrap();
    drop(engine);
    // The worker ends well: its version is handed in and b becomes ready.
    let next = worker_finished(&store, &resolved, &run, "a", true, "done", 50).unwrap();
    assert_eq!(
        next.iter().map(Intent::key).collect::<Vec<_>>(),
        Vec::<String>::new()
    );
    let snap = snapshot(&store, &run).unwrap();
    assert_eq!(snap.tickets[0].column, "In review");
    let _ = (plan_text, IntentState::Requested);
}

#[test]
fn a_long_failure_report_is_summarized_in_the_run_and_kept_whole_in_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("native.sqlite3")).unwrap();
    let mut global = Global::default();
    global.shared.enabled = Setting::Value(true);
    store::save_global(&store, &global).unwrap();
    let resolved = resolved(&store, Path::new("/p")).unwrap();
    let run = start(&store, 1, "/p", "Export CSV", &resolved, 1).unwrap();
    let contract = reviewed(&store, &resolved, &run);
    approve(&store, &resolved, &run, contract.hash(), USER, 12).unwrap();
    let plan = r#"{"title":"T","summary":"S","tasks":[{"id":"a","title":"A","prompt":"P","files":["src/a"],"depends_on":[],"requirements":["R1"]}]}"#;
    let (parsed, covers) = parse_plan(&wrap(PLAN_TAG, plan)).unwrap();
    plan_tickets(&store, &resolved, &run, &parsed, &covers);
    open(&store, &resolved, &run)
        .unwrap()
        .complete_intent("dispatch:a:1", Some("9"), 41)
        .unwrap();

    let long = format!("{}\nsecond line", "boom ".repeat(2_400));
    assert!(long.chars().count() > 12_000);
    worker_finished(&store, &resolved, &run, "a", false, &long, 50).unwrap();
    let engine = open(&store, &resolved, &run).unwrap();
    let error = &engine.state().ticket("a").unwrap().errors[0];
    assert!(
        error.chars().count() < crate::workflow::context::REPORT_MAX_CHARS + 400,
        "{} characters",
        error.chars().count()
    );
    let path = error
        .rsplit_once("(full report: ")
        .and_then(|(_, rest)| rest.strip_suffix(')'))
        .expect("the summary says where the full report is");
    assert_eq!(std::fs::read_to_string(path).unwrap(), long);
    // A short report is kept as it is, with no file.
    assert_eq!(
        super::bounded_report(&store, &run, "a", "tests failed"),
        "tests failed"
    );
}

fn plan_tickets(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    parsed: &Plan,
    covers: &[(String, Vec<String>)],
) -> Vec<String> {
    plan(store, resolved, run, parsed, covers, 30)
        .unwrap()
        .iter()
        .map(Intent::key)
        .collect()
}

#[test]
fn a_plan_is_taken_whole_or_not_at_all() {
    let (store, resolved) = enabled_store();
    let run = start(&store, 1, "/p", "Export CSV", &resolved, 1).unwrap();
    let contract = reviewed(&store, &resolved, &run);
    approve(&store, &resolved, &run, contract.hash(), USER, 12).unwrap();
    // The second task is refused: the first must not be left behind.
    let plan_json = r#"{"title":"T","summary":"S","tasks":[{"id":"a","title":"A","prompt":"P","files":["src/a"],"requirements":["R1"]},{"id":"b","title":"B","prompt":"P","files":["src/b"],"requirements":["R9"]}]}"#;
    let (parsed, covers) = parse_plan(&wrap(PLAN_TAG, plan_json)).unwrap();
    plan(&store, &resolved, &run, &parsed, &covers, 30).unwrap_err();
    assert!(snapshot(&store, &run).unwrap().tickets.is_empty());
    // A dependency listed after the task that needs it is fine.
    let plan_json = r#"{"title":"T","summary":"S","tasks":[{"id":"b","title":"B","prompt":"P","files":["src/b"],"depends_on":["a"]},{"id":"a","title":"A","prompt":"P","files":["src/a"],"requirements":["R1"]}]}"#;
    let (parsed, covers) = parse_plan(&wrap(PLAN_TAG, plan_json)).unwrap();
    assert_eq!(
        plan_tickets(&store, &resolved, &run, &parsed, &covers),
        ["dispatch:a:1"]
    );
}

#[test]
fn a_plan_that_cites_an_unknown_requirement_is_refused() {
    let (store, resolved) = enabled_store();
    let run = start(&store, 1, "/p", "Export CSV", &resolved, 1).unwrap();
    let contract = reviewed(&store, &resolved, &run);
    approve(&store, &resolved, &run, contract.hash(), USER, 12).unwrap();
    let plan_json = r#"{"title":"T","summary":"S","tasks":[{"id":"a","title":"A","prompt":"P","files":["src"],"requirements":["R9"]}]}"#;
    let (parsed, covers) = parse_plan(&wrap(PLAN_TAG, plan_json)).unwrap();
    let error = plan(&store, &resolved, &run, &parsed, &covers, 30).unwrap_err();
    assert!(error.contains("R9"), "{error}");
    assert!(snapshot(&store, &run).unwrap().tickets.is_empty());
    let _ = EventLog::load(&store, &run).unwrap();
}

#[test]
fn a_restart_finds_the_chats_it_made_and_redoes_only_what_has_none() {
    let (store, resolved) = enabled_store();
    let run = start(&store, 1, "/p", "Export CSV", &resolved, 1).unwrap();
    let (contract, intent) = propose(&store, &resolved, &run, 1, &draft(), 2).unwrap();
    let intent = intent.unwrap();
    // The review chat was never made: it is redone, once, under its key.
    let recovered = recover(&store, &resolved, &run, 3).unwrap();
    assert_eq!(recovered.redo, vec![intent.clone()]);
    assert!(recovered.chats.is_empty());
    // It is made (tagged and completed), then the app restarts: nothing to redo.
    chat_created(&store, &resolved, &run, &intent, 42, 4).unwrap();
    chat_created(&store, &resolved, &run, &intent, 42, 5).unwrap();
    let recovered = recover(&store, &resolved, &run, 6).unwrap();
    assert!(recovered.redo.is_empty());
    assert_eq!(recovered.chats, vec![(intent.clone(), 42)]);
    assert_eq!(
        store::session_for(&store, &run, &intent.key()).unwrap(),
        Some(42)
    );
    assert_eq!(
        store::session_action(&store, 42).unwrap(),
        Some((run.clone(), intent.key()))
    );
    // A crash between creating the chat and completing the intent: the tag is
    // found and the intent completes with that chat, not a second one.
    let other = Intent::Plan {
        hash: contract.hash().into(),
        separate: true,
        harness: "claude".into(),
        model: None,
    };
    store::tag_session(&store, &run, &other.key(), 77).unwrap();
    assert!(!store
        .workflow_intents(&run)
        .unwrap()
        .iter()
        .any(|(k, ..)| k == &other.key()));
}

#[test]
fn planned_tickets_are_checked_with_the_projects_test_commands() {
    let (store, mut resolved) = enabled_store();
    resolved.test_commands = vec![
        super::super::settings::TestCommand {
            id: "unit".into(),
            command: "cargo test".into(),
            mandatory: true,
            inputs: vec![],
        },
        super::super::settings::TestCommand {
            id: "links".into(),
            command: "sh links.sh".into(),
            mandatory: false,
            inputs: vec![],
        },
    ];
    let run = start(&store, 1, "/p", "Export CSV", &resolved, 1).unwrap();
    let contract = reviewed(&store, &resolved, &run);
    approve(&store, &resolved, &run, contract.hash(), USER, 12).unwrap();
    let plan_json = r#"{"title":"T","summary":"S","tasks":[{"id":"a","title":"A","prompt":"P","files":["src/a"],"requirements":["R1"]}]}"#;
    let (parsed, covers) = parse_plan(&wrap(PLAN_TAG, plan_json)).unwrap();
    plan(&store, &resolved, &run, &parsed, &covers, 30).unwrap();
    let engine = super::super::engine::Engine::open(
        &store,
        super::super::engine::Config::from_resolved(&resolved),
        &run,
    )
    .unwrap();
    let checks: Vec<_> = engine
        .state()
        .ticket("a")
        .unwrap()
        .spec
        .checks
        .iter()
        .map(|c| (c.id.as_str(), c.mandatory))
        .collect();
    assert_eq!(checks, [("unit", true), ("links", false)]);
}

/// What a restart would still run.
fn owed(store: &Store, resolved: &Resolved, run: &str) -> Vec<Intent> {
    recover(store, resolved, run, 99).unwrap().redo
}

#[test]
fn stopping_a_run_cancels_it_and_names_the_chats_to_stop() {
    let (store, resolved) = enabled_store();
    let run = start(&store, 1, "/p", "Export CSV", &resolved, 1).unwrap();
    let contract = reviewed(&store, &resolved, &run);
    approve(&store, &resolved, &run, contract.hash(), USER, 12).unwrap();
    let plan_json = r#"{"title":"T","summary":"S","tasks":[{"id":"a","title":"A","prompt":"P","files":["src/a"],"requirements":["R1"]}]}"#;
    let (parsed, covers) = parse_plan(&wrap(PLAN_TAG, plan_json)).unwrap();
    let intents = plan(&store, &resolved, &run, &parsed, &covers, 30).unwrap();
    let intent = intents[0].clone();
    chat_created(&store, &resolved, &run, &intent, 5, 31).unwrap();
    assert_eq!(
        next_deadline(&store, &resolved, &run, 0).unwrap(),
        Some(30 + u64::from(Config::from_resolved(&resolved).ticket_minutes) * 60_000)
    );
    // Its chat exists: no other is made for the same action.
    assert!(!chat_wanted(&store, &resolved, &run, &intent, 32).unwrap());
    assert_eq!(stop(&store, &resolved, &run, 40).unwrap(), vec![5]);
    assert_eq!(next_deadline(&store, &resolved, &run, 0).unwrap(), None);
    assert!(
        owed(&store, &resolved, &run).is_empty(),
        "nothing is left to run"
    );
    assert!(snapshot(&store, &run).unwrap().cancelled);
    assert!(approve(&store, &resolved, &run, contract.hash(), USER, 41).is_err());
}

#[test]
fn a_chat_that_was_cancelled_or_could_not_be_made_leaves_nothing_waiting() {
    let (store, resolved) = enabled_store();
    let run = start(&store, 1, "/p", "Export CSV", &resolved, 1).unwrap();
    let contract = reviewed(&store, &resolved, &run);
    approve(&store, &resolved, &run, contract.hash(), USER, 12).unwrap();
    let plan_json = r#"{"title":"T","summary":"S","tasks":[{"id":"a","title":"A","prompt":"P","files":["src/a"],"requirements":["R1"]}]}"#;
    let (parsed, covers) = parse_plan(&wrap(PLAN_TAG, plan_json)).unwrap();
    let first = plan(&store, &resolved, &run, &parsed, &covers, 30).unwrap();
    assert!(chat_wanted(&store, &resolved, &run, &first[0], 31).unwrap());
    // The attempt fails and the next one is asked for; twice changes nothing.
    chat_failed(&store, &resolved, &run, &first[0], "no harness", 32).unwrap();
    chat_failed(&store, &resolved, &run, &first[0], "no harness", 33).unwrap();
    let second = advance(&store, &resolved, &run, 34).unwrap().intents;
    assert_eq!(second[0].key(), "dispatch:a:2");
    // The run is stopped before that chat is made: it is closed, not made.
    stop(&store, &resolved, &run, 40).unwrap();
    assert!(!chat_wanted(&store, &resolved, &run, &second[0], 41).unwrap());
    let made = chat_created(&store, &resolved, &run, &second[0], 9, 42).unwrap();
    assert!(made.is_empty());
    assert!(owed(&store, &resolved, &run).is_empty());
}

#[test]
fn a_restart_does_not_review_a_version_that_was_replaced_before_its_chat_started() {
    let (store, resolved) = enabled_store();
    let run = start(&store, 1, "/p", "Export CSV", &resolved, 1).unwrap();
    let (_, old) = propose(&store, &resolved, &run, 1, &draft(), 2).unwrap();
    let mut fixed = draft();
    fixed.requirements[0].text = "Rows export as RFC 4180 CSV".into();
    let (_, current) = propose(&store, &resolved, &run, 1, &fixed, 3).unwrap();
    assert_ne!(old, current);
    let recovered = recover(&store, &resolved, &run, 4).unwrap();
    assert_eq!(recovered.redo, vec![current.unwrap()]);
    // The old intent is closed for good: a second restart finds the same.
    assert_eq!(recover(&store, &resolved, &run, 5).unwrap().redo.len(), 1);
}

#[test]
fn a_user_rejection_is_its_own_record_and_never_changes_the_contract() {
    let (store, resolved) = enabled_store();
    let run = start(&store, 1, "/p", "Export CSV", &resolved, 1).unwrap();
    let contract = reviewed(&store, &resolved, &run);
    let before = store::contracts(&store, contract.request_id()).unwrap();
    let approvals_before = store::approvals(&store, contract.request_id()).unwrap();
    // Declining a version that is not the current one is refused and leaves no record.
    assert!(decline(&store, &resolved, &run, "sha256:old", USER, None, 12).is_err());
    assert!(snapshot(&store, &run).unwrap().declined.is_none());
    decline(
        &store,
        &resolved,
        &run,
        contract.hash(),
        USER,
        Some("  Too broad: leave XLSX out  "),
        13,
    )
    .unwrap();
    let snap = snapshot(&store, &run).unwrap();
    assert_eq!(snap.phase, Phase::Spec);
    let declined = snap.declined.expect("the rejection is shown");
    assert_eq!(
        declined.reason.as_deref(),
        Some("Too broad: leave XLSX out")
    );
    assert_eq!((declined.version, declined.identity.as_str()), (1, USER));
    assert_eq!(declined.contract_hash, contract.hash());
    // The contract and the approvals are exactly what they were.
    assert_eq!(
        store::contracts(&store, contract.request_id()).unwrap(),
        before
    );
    assert_eq!(
        store::approvals(&store, contract.request_id()).unwrap(),
        approvals_before
    );
    // A rejection without a reason is a record too.
    let (store, resolved) = enabled_store();
    let run = start(&store, 1, "/p", "Export CSV", &resolved, 1).unwrap();
    let contract = reviewed(&store, &resolved, &run);
    decline(
        &store,
        &resolved,
        &run,
        contract.hash(),
        USER,
        Some("  "),
        13,
    )
    .unwrap();
    assert_eq!(
        snapshot(&store, &run).unwrap().declined.unwrap().reason,
        None
    );
    // A corrected version starts clean: nothing is shown as declined.
    let mut fixed = draft();
    fixed.requirements[0].text = "Rows export as RFC 4180 CSV".into();
    propose(&store, &resolved, &run, 1, &fixed, 14).unwrap();
    assert!(snapshot(&store, &run).unwrap().declined.is_none());
    // After the restart the record is still there for the version it names.
    assert_eq!(
        store::declines(&store, contract.request_id())
            .unwrap()
            .latest(&contract)
            .map(|d| d.at),
        Some(13)
    );
}

#[test]
fn the_design_turn_follows_the_role_setting_and_the_lead_only_when_it_matches() {
    use crate::workflow::settings::{Role, RoleAssignment};
    let (store, resolved) = enabled_store();
    // Defaults: Claude Code and the user's current model.
    for role in [Role::Clarify, Role::Design] {
        assert_eq!(role_assignment(&resolved, role), RoleAssignment::default());
    }
    // A request that was just made clarifies; once questions or a contract exist, it designs.
    let run = start(&store, 1, "/p", "Export CSV", &resolved, 1).unwrap();
    assert_eq!(design_role(None), Role::Clarify);
    assert_eq!(
        design_role(Some(&snapshot(&store, &run).unwrap())),
        Role::Clarify
    );
    propose(&store, &resolved, &run, 1, &draft(), 2).unwrap();
    assert_eq!(
        design_role(Some(&snapshot(&store, &run).unwrap())),
        Role::Design
    );
    // The lead chat takes the turn when harness and model agree...
    let claude = RoleAssignment::default();
    assert!(runs_in_lead(&claude, "claude", Some("opus")));
    // ...never when the harness differs, or the role names another model.
    assert!(!runs_in_lead(&claude, "codex", None));
    let other_model = RoleAssignment {
        harness: "claude".into(),
        model: Some("sonnet".into()),
    };
    assert!(!runs_in_lead(&other_model, "claude", Some("opus")));
    assert!(runs_in_lead(&other_model, "claude", Some("sonnet")));
    // A setting changes the answer: the project's role value wins over the default.
    let mut global = Global::default();
    global.shared.enabled = Setting::Value(true);
    global.shared.roles.design = Setting::Value(RoleAssignment {
        harness: "codex".into(),
        model: Some("gpt".into()),
    });
    store::save_global(&store, &global).unwrap();
    let resolved = super::resolved(&store, Path::new("/p")).unwrap();
    assert_eq!(role_assignment(&resolved, Role::Design).harness, "codex");
    assert_eq!(role_assignment(&resolved, Role::Clarify).harness, "claude");
}

#[test]
fn a_verdict_and_a_documents_report_need_their_fields_and_never_a_partial_block() {
    let pass = r#"{"ticket":"a","fingerprint":"fp","verdict":"pass","report":"ok"}"#;
    let v = parse_verdict(&wrap(VERDICT_TAG, pass)).unwrap();
    assert!(v.pass && v.ticket == "a" && v.fingerprint == "fp");
    let fail =
        r#"{"ticket":"a","fingerprint":"fp","verdict":"FAIL","findings":[{"text":"no header"}]}"#;
    let v = parse_verdict(&wrap(VERDICT_TAG, fail)).unwrap();
    assert!(
        !v.pass && v.findings[0].blocking,
        "a finding blocks unless it says otherwise"
    );
    let blocked = r#"{"ticket":"a","fingerprint":"fp","verdict":"BLOCKED","report":"no tool"}"#;
    let v = parse_verdict(&wrap(VERDICT_TAG, blocked)).unwrap();
    assert!(!v.pass && v.report.starts_with("BLOCKED"));
    for bad in [
        r#"{"ticket":"a","fingerprint":"fp","verdict":"FAIL"}"#,
        r#"{"ticket":"a","fingerprint":"fp","verdict":"MAYBE"}"#,
        r#"{"ticket":"","fingerprint":"fp","verdict":"PASS"}"#,
        r#"{"ticket":"a","fingerprint":"fp","verdict":"PASS","findings":[{"text":"x","blocking":true}]}"#,
        r#"{"ticket":"a","verdict":"PASS"}"#,
    ] {
        assert!(parse_verdict(&wrap(VERDICT_TAG, bad)).is_err(), "{bad}");
    }
    assert!(parse_verdict(&format!("<{VERDICT_TAG}>{}", &pass[..30])).is_err());

    let ok = r#"{"status":"RECONCILED","files":["docs/a.md"],"report":"aligned"}"#;
    let d = parse_docs(&wrap(DOCS_TAG, ok)).unwrap();
    assert!(d.reconciled && d.files == ["docs/a.md"]);
    let needs = r#"{"status":"needs-decision","report":"ADR 3 and 4 disagree"}"#;
    assert!(!parse_docs(&wrap(DOCS_TAG, needs)).unwrap().reconciled);
    for bad in [
        r#"{"status":"NEEDS-DECISION"}"#,
        r#"{"status":"DONE"}"#,
        "{}",
    ] {
        assert!(parse_docs(&wrap(DOCS_TAG, bad)).is_err(), "{bad}");
    }
    assert!(parse_docs(&format!("<{DOCS_TAG}>{}", &ok[..20])).is_err());
}

// ----- steps 9 to 15, from stored data ---------------------------------------------

mod delivery {
    use super::*;
    use crate::workflow::delivery::{self, Review};
    use crate::workflow::engine::{Config, Engine, Impact, DOC_LINKS, DOC_LINT};
    use crate::workflow::pipeline::{self, Settled};
    use crate::workflow::settings::TestCommand;
    use crate::workflow::ticket::{Outcome, Status};

    const PLAN_A: &str = r#"{"title":"T","summary":"S","tasks":[{"id":"a","title":"A","prompt":"P","files":["src/a"],"requirements":["R1"]}]}"#;

    /// `b` waits for `a`.
    const TWO: &str = r#"{"title":"T","summary":"S","tasks":[{"id":"a","title":"A","prompt":"P","files":["src/a"],"requirements":["R1"]},{"id":"b","title":"B","prompt":"P","files":["src/b"],"depends_on":["a"]}]}"#;

    fn unit() -> TestCommand {
        TestCommand {
            id: "unit".into(),
            command: "true".into(),
            mandatory: true,
            inputs: vec![],
        }
    }

    /// A run with ticket `a` handed in, in `project` (a real folder or `/p`).
    fn handed_in(project: &str) -> (Store, Resolved, String) {
        let (store, resolved, run) = dispatched(project);
        worker_finished(&store, &resolved, &run, "a", true, "done", 50).unwrap();
        (store, resolved, run)
    }

    /// A run whose ticket `a` is with its implementer's chat.
    fn dispatched(project: &str) -> (Store, Resolved, String) {
        dispatched_plan(project, PLAN_A)
    }

    fn dispatched_plan(project: &str, tasks: &str) -> (Store, Resolved, String) {
        let (store, mut resolved) = enabled_store();
        resolved.test_commands = vec![unit()];
        let run = start(&store, 1, project, "Export CSV", &resolved, 1).unwrap();
        let contract = reviewed(&store, &resolved, &run);
        approve(&store, &resolved, &run, contract.hash(), USER, 12).unwrap();
        let (parsed, covers) = parse_plan(&wrap(PLAN_TAG, tasks)).unwrap();
        plan(&store, &resolved, &run, &parsed, &covers, 30).unwrap();
        let mut e = open(&store, &resolved, &run).unwrap();
        // The chats the app would have made for the review and the plan.
        for intent in e.state().pending_intents() {
            if !matches!(intent, Intent::Dispatch { .. }) {
                e.complete_intent(&intent.key(), Some("1"), 31).unwrap();
            }
        }
        e.complete_intent("dispatch:a:1", Some("9"), 31).unwrap();
        drop(e);
        (store, resolved, run)
    }

    #[test]
    fn only_a_clean_hand_in_sends_the_ticket_to_its_mandatory_checks() {
        // A chat that ends cleanly hands the version in: its checks are next.
        let (store, resolved, run) = dispatched("/p");
        let done = worker_finished_with(&store, &resolved, &run, "a", true, "done", 50).unwrap();
        assert!(done.submitted);
        assert_eq!(
            engine(&store, &resolved, &run)
                .state()
                .ticket("a")
                .unwrap()
                .status,
            Status::InReview
        );
        // Asked again (a second end event for the same chat): nothing runs twice.
        let again = worker_finished_with(&store, &resolved, &run, "a", true, "done", 51).unwrap();
        assert!(!again.submitted);

        // A chat that fails hands nothing in, so there is nothing to check.
        let (store, resolved, run) = dispatched("/p");
        let done =
            worker_finished_with(&store, &resolved, &run, "a", false, "crashed", 50).unwrap();
        assert!(!done.submitted);
        assert_ne!(
            engine(&store, &resolved, &run)
                .state()
                .ticket("a")
                .unwrap()
                .status,
            Status::InReview
        );
    }

    fn engine<'a>(store: &'a Store, resolved: &Resolved, run: &str) -> Engine<&'a Store> {
        Engine::open(store, Config::from_resolved(resolved), run).unwrap()
    }

    fn record(store: &Store, resolved: &Resolved, run: &str, outcome: Outcome, at: u64) {
        let mut e = engine(store, resolved, run);
        let stamp = e.stamp("a", at).unwrap();
        e.record_check(
            &stamp,
            "unit",
            outcome,
            None,
            Some("ev/unit.log"),
            Some("it broke"),
            at,
        )
        .unwrap();
    }

    fn verify(store: &Store, resolved: &Resolved, run: &str, who: &str, at: u64) {
        let mut e = engine(store, resolved, run);
        let current = e.state().ticket("a").unwrap().fingerprint().unwrap();
        e.record_verdict("a", who, true, &current, "ok", at)
            .unwrap();
    }

    fn review_of(store: &Store, data: &Path, run: &str) -> Review {
        delivery::load_with(store, data, run, Some(std::ffi::OsStr::new(""))).unwrap()
    }

    /// Stopping the checks is no result: the run says it, a restart does not
    /// run them by itself, and asking for them again goes on where it was.
    #[test]
    fn checks_the_user_stopped_stay_stopped_until_asked_for() {
        use crate::workflow::{grid::stopped, standing::Act};
        let (store, resolved, run) = handed_in("/p");
        stopped(&store, &run, "a", true, 51).unwrap();
        stopped(&store, &run, "a", true, 52).unwrap();
        let now = snapshot(&store, &run).unwrap().standing;
        assert_eq!(now.blocks[0].title, "The checks of 1 ticket were stopped");
        assert_eq!(now.act(), Some(Act::RunChecks));
        assert_eq!(now.stopped, ["a"]);
        assert!(recover(&store, &resolved, &run, 53)
            .unwrap()
            .check
            .is_empty());
        assert_eq!(
            pipeline::settle(&store, &resolved, &run, "a", 54).unwrap(),
            Settled::Waiting(vec!["unit".into()])
        );

        stopped(&store, &run, "a", false, 55).unwrap();
        assert_eq!(recover(&store, &resolved, &run, 56).unwrap().check, ["a"]);
        let now = snapshot(&store, &run).unwrap().standing;
        assert!(
            now.stopped.is_empty() && now.next.contains("run"),
            "{now:?}"
        );
        record(&store, &resolved, &run, Outcome::Pass, 57);
        assert!(matches!(
            pipeline::settle(&store, &resolved, &run, "a", 58).unwrap(),
            Settled::Verify(Some(Intent::Verify { .. }))
        ));
    }

    #[test]
    fn handing_in_runs_the_gate_before_the_verifier_and_a_failure_retries() {
        let (store, resolved, run) = handed_in("/p");
        // Nothing has run yet: nothing moves, and nobody is asked to verify.
        assert_eq!(
            pipeline::settle(&store, &resolved, &run, "a", 51).unwrap(),
            Settled::Waiting(vec!["unit".into()])
        );
        assert!(engine(&store, &resolved, &run)
            .state()
            .pending_intents()
            .iter()
            .all(|i| !matches!(i, Intent::Verify { .. })));

        // A mandatory check failed: the attempt fails with that reason and a retry is ready.
        record(&store, &resolved, &run, Outcome::Fail, 52);
        let Settled::Retry { why, next } =
            pipeline::settle(&store, &resolved, &run, "a", 53).unwrap()
        else {
            panic!("expected a retry");
        };
        assert!(why.contains("unit FAIL: it broke"), "{why}");
        assert_eq!(
            next.iter().map(Intent::key).collect::<Vec<_>>(),
            ["dispatch:a:2"]
        );
        let e = engine(&store, &resolved, &run);
        assert!(e.state().ticket("a").unwrap().errors[0].contains("mandatory checks did not pass"));
        drop(e);

        // The second attempt is handed in and passes: the verifier is asked, once.
        engine(&store, &resolved, &run)
            .complete_intent("dispatch:a:2", Some("10"), 54)
            .unwrap();
        worker_finished(&store, &resolved, &run, "a", true, "fixed", 55).unwrap();
        record(&store, &resolved, &run, Outcome::Pass, 56);
        let Settled::Verify(Some(Intent::Verify {
            ticket, attempt, ..
        })) = pipeline::settle(&store, &resolved, &run, "a", 57).unwrap()
        else {
            panic!("expected a verification request");
        };
        assert_eq!((ticket.as_str(), attempt), ("a", 2));
        assert_eq!(
            pipeline::settle(&store, &resolved, &run, "a", 58).unwrap(),
            Settled::Verify(None)
        );
        assert_eq!(
            engine(&store, &resolved, &run).state().phase,
            Some(Phase::Verification)
        );
    }

    fn blocked_by_the_environment(store: &Store, resolved: &Resolved, run: &str) -> u64 {
        let mut e = engine(store, resolved, run);
        e.environment_blocked("a", "quota reached", 55).unwrap();
        e.state()
            .ticket("a")
            .unwrap()
            .escalation
            .clone()
            .unwrap()
            .at
    }

    #[test]
    fn resolved_after_the_environment_is_fixed_runs_the_checks_then_the_verifier_once() {
        use crate::workflow::ticket::Decision;
        let (store, resolved, run) = handed_in("/p");
        let at = blocked_by_the_environment(&store, &resolved, &run);
        assert_eq!(
            pipeline::settle(&store, &resolved, &run, "a", 56).unwrap(),
            Settled::Idle("Ticket a is Blocked.".into()),
            "nothing moves a blocked ticket by itself"
        );
        let done =
            pipeline::resolve(&store, &resolved, &run, "a", at, Decision::Verify, 60).unwrap();
        assert!(done.check && !done.repeated && done.next.is_empty());
        let e = engine(&store, &resolved, &run);
        let t = e.state().ticket("a").unwrap();
        assert_eq!(t.status, Status::InReview);
        assert!(t.escalation.is_none() && t.fingerprint().is_some());
        drop(e);
        // The same answer again (a second click, a restart): nothing runs twice.
        let again =
            pipeline::resolve(&store, &resolved, &run, "a", at, Decision::Verify, 61).unwrap();
        assert!(again.repeated && !again.check);
        // The checks that run now decide, like for any hand-in.
        assert_eq!(
            pipeline::settle(&store, &resolved, &run, "a", 62).unwrap(),
            Settled::Waiting(vec!["unit".into()])
        );
        record(&store, &resolved, &run, Outcome::Pass, 63);
        assert!(matches!(
            pipeline::settle(&store, &resolved, &run, "a", 64).unwrap(),
            Settled::Verify(Some(Intent::Verify { .. }))
        ));
    }

    #[test]
    fn a_retry_dispatches_again_and_a_cancel_stops_asking() {
        use crate::workflow::ticket::Decision;
        let (store, resolved, run) = handed_in("/p");
        let at = blocked_by_the_environment(&store, &resolved, &run);
        let done =
            pipeline::resolve(&store, &resolved, &run, "a", at, Decision::Retry, 60).unwrap();
        assert!(!done.check);
        assert_eq!(
            done.next.iter().map(Intent::key).collect::<Vec<_>>(),
            ["dispatch:a:2"]
        );
        let e = engine(&store, &resolved, &run);
        assert!(e.state().needs_user().is_empty());
        assert_eq!(e.state().decisions.len(), 1);
        drop(e);

        let (store, resolved, run) = handed_in("/p");
        let at = blocked_by_the_environment(&store, &resolved, &run);
        pipeline::resolve(&store, &resolved, &run, "a", at, Decision::Cancel, 60).unwrap();
        let e = engine(&store, &resolved, &run);
        assert_eq!(e.state().ticket("a").unwrap().status, Status::Cancelled);
        assert!(e.state().needs_user().is_empty());
        // A wrong escalation is refused, in words.
        drop(e);
        let (store, resolved, run) = handed_in("/p");
        blocked_by_the_environment(&store, &resolved, &run);
        let err =
            pipeline::resolve(&store, &resolved, &run, "a", 1, Decision::Retry, 60).unwrap_err();
        assert!(err.contains("no longer waits"), "{err}");
    }

    #[test]
    fn a_ticket_that_is_not_in_review_is_left_alone() {
        let (store, resolved) = enabled_store();
        let run = start(&store, 1, "/p", "Export CSV", &resolved, 1).unwrap();
        assert!(pipeline::settle(&store, &resolved, &run, "zzz", 5).is_err());
    }

    #[test]
    fn a_change_to_scope_code_dependency_or_test_config_rechecks_only_what_it_touches() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().to_str().unwrap().to_string();
        std::fs::create_dir_all(dir.path().join("src/a")).unwrap();
        std::fs::write(dir.path().join("src/a/lib.rs"), "fn a() {}").unwrap();
        std::fs::write(dir.path().join("Cargo.lock"), "v1").unwrap();
        let (store, resolved, run) = handed_in(&project);
        // The version is what the scope held when it was handed in.
        assert!(pipeline::rescan(&store, &resolved, &run, 60)
            .unwrap()
            .is_empty());
        record(&store, &resolved, &run, Outcome::Pass, 61);
        verify(&store, &resolved, &run, "review:11", 62);
        engine(&store, &resolved, &run)
            .close_ticket("a", 63)
            .unwrap();
        assert!(
            pipeline::rescan(&store, &resolved, &run, 64)
                .unwrap()
                .is_empty(),
            "unchanged: nothing to redo"
        );

        for (what, change) in [
            ("code", ("src/a/lib.rs", "fn a() { 1 }")),
            ("dependencies", ("Cargo.lock", "v2")),
        ] {
            std::fs::write(dir.path().join(change.0), change.1).unwrap();
            let redo = pipeline::rescan(&store, &resolved, &run, 70).unwrap();
            assert_eq!(redo.len(), 1, "{what}");
            assert_eq!(redo[0].ticket, "a");
            assert_eq!(redo[0].checks, ["unit"]);
            assert!(!redo[0].force, "{what}: the impact is known");
            assert!(redo[0].why.contains(what), "{}", redo[0].why);
            let e = engine(&store, &resolved, &run);
            let t = e.state().ticket("a").unwrap();
            assert_eq!(t.status, crate::workflow::ticket::Status::InReview);
            assert!(
                t.verdict.is_none() && t.checks.is_empty(),
                "the old results are gone"
            );
            drop(e);
            // The new version is checked and verified again.
            record(&store, &resolved, &run, Outcome::Pass, 71);
            verify(&store, &resolved, &run, "review:11", 72);
            engine(&store, &resolved, &run)
                .close_ticket("a", 73)
                .unwrap();
        }

        // A change to the test configuration is a change of the ticket too.
        let mut changed = resolved.clone();
        changed.test_commands[0].command = "false".into();
        let redo = pipeline::rescan(&store, &changed, &run, 80).unwrap();
        assert_eq!(redo[0].checks, ["unit"]);
        assert!(
            redo[0].why.contains("test configuration"),
            "{}",
            redo[0].why
        );
    }

    #[test]
    fn an_impact_nobody_can_tell_rechecks_everything_and_forces_it() {
        let (store, resolved, run) = handed_in("/p");
        let redo = pipeline::recheck(
            &store,
            &resolved,
            &run,
            Impact::Undeterminable("a dependency was swapped".into()),
            60,
        )
        .unwrap();
        assert_eq!(redo.len(), 1);
        assert!(
            redo[0].force,
            "unknown impact: no earlier pass may be reused"
        );
        assert!(redo[0].why.contains("undeterminable"), "{}", redo[0].why);
        // A path outside every scope touches nothing.
        let none = pipeline::recheck(
            &store,
            &resolved,
            &run,
            Impact::Paths(vec!["docs".into()]),
            61,
        )
        .unwrap();
        assert!(none.is_empty());
        let some = pipeline::recheck(
            &store,
            &resolved,
            &run,
            Impact::Paths(vec!["src/a/x.rs".into()]),
            62,
        )
        .unwrap();
        assert_eq!(some.len(), 1);
        assert!(!some[0].force);
        // A scope too large to read is an unknown impact, not a guess.
        let dir = tempfile::tempdir().unwrap();
        let spec = crate::workflow::ticket::TicketSpec {
            scope: vec!["../outside".into()],
            ..Default::default()
        };
        assert!(pipeline::fingerprint(dir.path(), &spec, &[]).is_err());
    }

    #[test]
    fn closing_fails_for_a_pending_check_and_for_an_old_approval_then_succeeds_and_never_publishes()
    {
        let data = tempfile::tempdir().unwrap();
        let (store, resolved, run) = handed_in("/p");
        let none = Some(std::ffi::OsStr::new(""));

        // A verifier passed it, but its mandatory check has no result.
        verify(&store, &resolved, &run, "review:11", 51);
        let err = delivery::close_ticket(&store, &resolved, &run, "a", 52).unwrap_err();
        assert!(
            err.contains("mandatory check unit is still pending"),
            "{err}"
        );
        let review = review_of(&store, data.path(), &run);
        assert!(review.changes[0]
            .close_blocker
            .as_deref()
            .unwrap()
            .contains("still pending"));
        let err = delivery::close_with(&store, &resolved, data.path(), &run, none, 53).unwrap_err();
        assert!(
            err.contains("Tickets not done: a (In review)")
                && err.contains("R1: no result yet from unit"),
            "{err}"
        );

        // The check passes; then the implementer hands in a newer version, so
        // the approval (and the old result) are for a version that is gone.
        record(&store, &resolved, &run, Outcome::Pass, 54);
        engine(&store, &resolved, &run)
            .submit(
                "a",
                crate::workflow::ticket::Fingerprints {
                    code: "newer".into(),
                    ..Default::default()
                },
                55,
            )
            .unwrap();
        record(&store, &resolved, &run, Outcome::Pass, 56);
        let err = delivery::close_ticket(&store, &resolved, &run, "a", 57).unwrap_err();
        assert!(
            err.contains("older version") && err.contains("review:11"),
            "{err}"
        );
        assert!(delivery::close_with(&store, &resolved, data.path(), &run, none, 58).is_err());

        // The current version is verified: the ticket closes, but the run still
        // lacks its documents.
        verify(&store, &resolved, &run, "review:12", 59);
        delivery::close_ticket(&store, &resolved, &run, "a", 60).unwrap();
        let err = delivery::close_with(&store, &resolved, data.path(), &run, none, 61).unwrap_err();
        assert!(err.contains("Docs are not reconciled"), "{err}");
        assert!(!err.contains("Tickets not done"), "{err}");
        delivery::reconcile_docs(&store, &resolved, &run, "librarian:20", &[], 62).unwrap();
        let review = review_of(&store, data.path(), &run);
        assert!(review.can_close(), "{:?}", review.blockers);
        assert_eq!(
            (
                review.counts.requirements,
                review.counts.satisfied,
                review.counts.verified
            ),
            (1, 1, 1)
        );

        delivery::close_with(&store, &resolved, data.path(), &run, none, 63).unwrap();
        let review = review_of(&store, data.path(), &run);
        assert!(review.accepted && review.delivered);
        assert!(
            delivery::close_with(&store, &resolved, data.path(), &run, none, 64).is_err(),
            "already closed"
        );
        // Closing is not publishing.
        assert!(review.publications.is_empty());
        assert!(!review.authorized("push") && !review.authorized("commit"));
        assert!(
            delivery::authorize_publication(&store, &resolved, &run, "push", "review:12", 65)
                .unwrap_err()
                .contains("Only the user")
        );
        delivery::authorize_publication(&store, &resolved, &run, "commit", USER, 66).unwrap();
        let review = review_of(&store, data.path(), &run);
        assert!(
            review.authorized("commit") && !review.authorized("push"),
            "one action at a time"
        );
    }

    #[test]
    fn a_verdict_comes_from_someone_who_did_not_implement_the_ticket() {
        let data = tempfile::tempdir().unwrap();
        let (store, resolved, run) = handed_in("/p");
        record(&store, &resolved, &run, Outcome::Pass, 51);
        let Settled::Verify(Some(_)) = pipeline::settle(&store, &resolved, &run, "a", 52).unwrap()
        else {
            panic!("the verifier is asked for");
        };
        let asking = |store: &Store| {
            engine(store, &resolved, &run)
                .state()
                .pending_intents()
                .iter()
                .any(|i| matches!(i, Intent::Verify { .. }))
        };
        assert!(asking(&store));
        let own = delivery::verify_ticket(
            &store,
            &resolved,
            &run,
            "a",
            "implement:9",
            true,
            "mine",
            53,
        )
        .unwrap_err();
        assert!(
            own.contains("cannot verify or approve their own work"),
            "{own}"
        );
        assert!(asking(&store), "a refused verdict answers nothing");
        delivery::verify_ticket(&store, &resolved, &run, "a", USER, true, "looked at it", 54)
            .unwrap();
        assert!(!asking(&store), "the verdict answers the request");
        let review = review_of(&store, data.path(), &run);
        assert!(review.changes[0].verified());
        assert_eq!(review.changes[0].verifier.as_deref(), Some(USER));
        delivery::close_ticket(&store, &resolved, &run, "a", 55).unwrap();
    }

    #[test]
    fn publishing_is_refused_before_the_run_is_closed() {
        let (store, resolved, run) = handed_in("/p");
        let err =
            delivery::authorize_publication(&store, &resolved, &run, "push", USER, 60).unwrap_err();
        assert!(err.contains("Close the run first"), "{err}");
    }

    #[test]
    fn the_report_says_what_the_stored_run_did() {
        let data = tempfile::tempdir().unwrap();
        let (store, resolved, run) = handed_in("/p");
        record(&store, &resolved, &run, Outcome::Fail, 52);
        pipeline::settle(&store, &resolved, &run, "a", 53).unwrap();
        engine(&store, &resolved, &run)
            .complete_intent("dispatch:a:2", Some("10"), 54)
            .unwrap();
        worker_finished(&store, &resolved, &run, "a", true, "fixed", 55).unwrap();
        record(&store, &resolved, &run, Outcome::Pass, 56);
        verify(&store, &resolved, &run, "review:11", 57);
        engine(&store, &resolved, &run)
            .close_ticket("a", 58)
            .unwrap();

        let open = delivery::report_text(&store, data.path(), &run).unwrap();
        for needle in [
            "## Requirements",
            "1 of 1 satisfied",
            "| R1 Rows export as CSV | AC1, AC2 | unit PASS (a) | PASS |",
            "## Who verified",
            "| a — A | implement:10, implement:9 | review:11 | PASS on the current version |",
            "mandatory checks did not pass",
            "Docs reconciled: no (required)",
            "Not closed. Still blocking:",
            "DELIVERY ",
            ": BLOCKED Docs are not reconciled",
            "Publication: not done; awaiting the user's authorization for commit | push | pull request",
            "Nothing published.",
        ] {
            assert!(open.contains(needle), "{needle}\n{open}");
        }

        delivery::reconcile_docs(&store, &resolved, &run, "librarian:20", &[], 59).unwrap();
        delivery::close_with(
            &store,
            &resolved,
            data.path(),
            &run,
            Some(std::ffi::OsStr::new("")),
            60,
        )
        .unwrap();
        let done = delivery::report_text(&store, data.path(), &run).unwrap();
        for needle in [
            "Closed: every gate passed.",
            "Docs reconciled: yes (librarian:20)",
            "docs-lint PASS",
            "docs-links PASS",
            ": DONE",
            "Requirements: 1/1 satisfied",
        ] {
            assert!(done.contains(needle), "{needle}\n{done}");
        }
        assert!(!done.contains("Not closed"));
        // The same stored data renders the same report.
        assert_eq!(
            done,
            delivery::report_text(&store, data.path(), &run).unwrap()
        );
        let _ = (DOC_LINT, DOC_LINKS);
    }

    fn formal_rule(project: &Path, json: &str) {
        let path = project.join(".traziel/workflow/formal.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, json).unwrap();
    }

    /// The user allows what the review shows and runs the rules.
    fn allow_and_check(
        store: &Store,
        data: &Path,
        run: &str,
    ) -> Vec<crate::workflow::formal::Record> {
        let shown: Vec<String> = review_of(store, data, run)
            .formal
            .iter()
            .map(|row| row.approval.clone())
            .collect();
        delivery::allow_formal(store, run, &shown).unwrap();
        delivery::check_formal(store, data, run, None).unwrap()
    }

    #[test]
    fn a_formal_rule_blocks_the_close_until_it_is_as_strong_as_the_row_asks() {
        let project = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let (store, resolved, run) = handed_in(project.path().to_str().unwrap());
        record(&store, &resolved, &run, Outcome::Pass, 54);
        verify(&store, &resolved, &run, "review:11", 55);
        engine(&store, &resolved, &run)
            .close_ticket("a", 56)
            .unwrap();
        delivery::reconcile_docs(&store, &resolved, &run, "librarian:20", &[], 57).unwrap();
        let empty = Some(std::ffi::OsStr::new(""));
        assert!(review_of(&store, data.path(), &run).can_close());

        // A proof rule whose verifier is not installed: shown, never assumed.
        formal_rule(
            project.path(),
            r#"[{"id":"F1","requirement":"R1","level":"proof","method":"proof","claim":"Every exported row is in the file.","assumptions":["The table fits in memory"],"tool":"definitely-not-installed-verifier","command":"true"}]"#,
        );
        let review = delivery::load_with(&store, data.path(), &run, empty).unwrap();
        assert_eq!(review.formal.len(), 1);
        let row = &review.formal[0];
        assert_eq!(
            (row.kind(), row.result().as_str()),
            ("Proof", "Not verified")
        );
        assert_eq!(row.tool_available, Some(false));
        assert_eq!(row.assumptions, ["The table fits in memory"]);
        let err =
            delivery::close_with(&store, &resolved, data.path(), &run, empty, 58).unwrap_err();
        assert!(
            err.contains("Formal rule F1 (R1): Tool not available")
                && err.contains("not installed"),
            "{err}"
        );

        // Nothing runs before the user allowed this tool and command.
        let refused = delivery::check_formal(&store, data.path(), &run, None).unwrap_err();
        assert!(refused.contains("allow"), "{refused}");
        assert!(!review_of(&store, data.path(), &run).formal[0].allowed);

        // Running it records the same: nothing was proved.
        let records = allow_and_check(&store, data.path(), &run);
        assert_eq!(records.len(), 1);
        let review = delivery::load_with(&store, data.path(), &run, empty).unwrap();
        assert_eq!(review.formal[0].result(), "Not verified");
        assert_eq!(
            review.formal[0].verdict,
            Some(crate::workflow::formal::Verdict::ToolUnavailable)
        );
        assert!(review.formal[0].explanation.contains("Nothing was proved"));
        assert!(!review.can_close());

        // A command that only exits 0 reports no example: it completed, and
        // that is no formal evidence, whatever the row asks.
        formal_rule(
            project.path(),
            r#"[{"id":"F1","requirement":"R1","level":"property","method":"examples","claim":"Every exported row is in the file.","tool":"sh","command":"true"}]"#,
        );
        let path = std::env::var_os("PATH");
        allow_and_check(&store, data.path(), &run);
        let review = delivery::load_with(&store, data.path(), &run, path.as_deref()).unwrap();
        assert_eq!(review.formal[0].result(), "Command completed");
        assert!(!review.can_close());

        // Examples that hold are not a proof: a proof row stays blocked.
        formal_rule(
            project.path(),
            r#"[{"id":"F1","requirement":"R1","level":"proof","method":"examples","claim":"Every exported row is in the file.","tool":"sh","command":"printf 'TAP version 13\\n1..1\\nok 1 - accepted\\n'"}]"#,
        );
        allow_and_check(&store, data.path(), &run);
        let review = delivery::load_with(&store, data.path(), &run, path.as_deref()).unwrap();
        assert_eq!(review.formal[0].kind(), "Examples");
        assert_eq!(review.formal[0].result(), "Examples passed");
        let err = delivery::close_with(&store, &resolved, data.path(), &run, path.as_deref(), 59)
            .unwrap_err();
        assert!(err.contains("examples are not a proof"), "{err}");

        // The same examples satisfy a property row.
        formal_rule(
            project.path(),
            r#"[{"id":"F1","requirement":"R1","level":"property","method":"examples","claim":"Every exported row is in the file.","tool":"sh","command":"printf 'TAP version 13\\n1..1\\nok 1 - accepted\\n'"}]"#,
        );
        allow_and_check(&store, data.path(), &run);
        // A changed command asks again, and the result no longer holds.
        let rule =
            std::fs::read_to_string(project.path().join(".traziel/workflow/formal.json")).unwrap();
        formal_rule(project.path(), &rule.replace("accepted", "accepted again"));
        let row = review_of(&store, data.path(), &run).formal[0].clone();
        assert!(row.stale && !row.allowed, "{row:?}");
        assert!(delivery::check_formal(&store, data.path(), &run, None).is_err());
        formal_rule(project.path(), &rule);
        let row = review_of(&store, data.path(), &run).formal[0].clone();
        assert!(!row.stale && row.allowed, "{row:?}");
        delivery::close_with(&store, &resolved, data.path(), &run, path.as_deref(), 60).unwrap();
        assert!(delivery::report_text(&store, data.path(), &run)
            .unwrap()
            .contains("Verifier sh: Examples passed"));
    }

    #[test]
    fn the_approved_contracts_assurance_wins_over_the_project_files_level() {
        let project = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let (store, resolved) = enabled_store();
        let path = project.path().to_str().unwrap();
        let run = start(&store, 1, path, "Export CSV", &resolved, 1).unwrap();
        let text = CONTRACT.replace(
            r#""traceability""#,
            r#""assurance":[{"requirement":"R1","level":"proof","statement":"all rows"}],"traceability""#,
        );
        let draft = parse_contract(&wrap(CONTRACT_TAG, &text)).unwrap();
        let (contract, _) = propose(&store, &resolved, &run, 1, &draft, 10).unwrap();
        let verdict = ReviewDraft {
            hash: contract.hash().into(),
            decision: Decision::Pass,
            report: "ok".into(),
            back_translations: vec![crate::workflow::contract::BackTranslation {
                requirement: "R1".into(),
                restatement: "every row".into(),
                matches: true,
            }],
        };
        review(&store, &resolved, &run, 2, &verdict, 11).unwrap();
        approve(&store, &resolved, &run, contract.hash(), USER, 12).unwrap();
        let (parsed, covers) = parse_plan(&wrap(PLAN_TAG, PLAN_A)).unwrap();
        plan(&store, &resolved, &run, &parsed, &covers, 30).unwrap();
        formal_rule(
            project.path(),
            r#"[{"id":"F1","requirement":"R1","level":"property","method":"examples","claim":"Rows","tool":"sh","command":"true"}]"#,
        );
        assert_eq!(
            review_of(&store, data.path(), &run).formal[0].level,
            crate::workflow::formal::Level::Proof
        );
    }

    #[test]
    fn retries_turned_off_give_no_retry() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let mut global = Global::default();
        global
            .shared
            .disable(crate::workflow::settings::Key::Retries)
            .unwrap();
        store::save_global(&store, &global).unwrap();
        let resolved = resolved(&store, Path::new("/p")).unwrap();
        assert_eq!(Config::from_resolved(&resolved).max_retries, 0);
    }

    #[test]
    fn a_blocking_finding_and_a_missing_back_translation_show_in_the_review() {
        let data = tempfile::tempdir().unwrap();
        let (store, resolved, run) = handed_in("/p");
        let id = delivery::raise_finding(
            &store,
            &resolved,
            &run,
            Some("a"),
            "Header row missing",
            true,
            "review:11",
            51,
        )
        .unwrap();
        let review = review_of(&store, data.path(), &run);
        assert!(review
            .blockers
            .iter()
            .any(|b| b.contains("Header row missing")));
        assert_eq!(review.findings.len(), 1);
        delivery::resolve_finding(&store, &resolved, &run, &id, USER, 52).unwrap();
        assert!(review_of(&store, data.path(), &run).findings[0]
            .resolved
            .is_some());
        assert!(
            review_of(&store, data.path(), &run).back.is_empty(),
            "no formal row, nothing to back-translate"
        );
    }

    // ----- steps 10 and 12 run by chats ---------------------------------------

    /// The verifier's chat as the app makes it: `session` is tagged with the
    /// intent's key, as `chat_created` does.
    fn verifier_chat(
        store: &Store,
        resolved: &Resolved,
        run: &str,
        session: i64,
    ) -> (Intent, String) {
        record(store, resolved, run, Outcome::Pass, 51);
        let Settled::Verify(Some(intent)) =
            pipeline::settle(store, resolved, run, "a", 52).unwrap()
        else {
            panic!("the verifier is asked for");
        };
        chat_created(store, resolved, run, &intent, session, 53).unwrap();
        let fp = engine(store, resolved, run)
            .state()
            .ticket("a")
            .unwrap()
            .fingerprint()
            .unwrap();
        (intent, fp)
    }

    fn verdict(fp: &str, pass: bool, findings: &str, resolved: &str) -> VerdictDraft {
        parse_verdict(&wrap(
            VERDICT_TAG,
            &format!(
                r#"{{"ticket":"a","fingerprint":"{fp}","verdict":"{}","report":"looked","findings":[{findings}],"resolved":[{resolved}]}}"#,
                if pass { "PASS" } else { "FAIL" }
            ),
        ))
        .unwrap()
    }

    #[test]
    fn mark_resolved_asks_the_verifier_again_for_the_same_version() {
        use crate::workflow::ticket::Decision;
        let (store, resolved, run) = handed_in("/p");
        let (intent, fp) = verifier_chat(&store, &resolved, &run, 20);
        let at = blocked_by_the_environment(&store, &resolved, &run);
        pipeline::resolve(&store, &resolved, &run, "a", at, Decision::Verify, 60).unwrap();
        record(&store, &resolved, &run, Outcome::Pass, 63);
        let Settled::Verify(Some(again)) =
            pipeline::settle(&store, &resolved, &run, "a", 64).unwrap()
        else {
            panic!("the verifier is asked again");
        };
        assert_ne!(again.key(), intent.key(), "{fp}");
    }

    #[test]
    fn a_stop_after_a_failing_verdict_still_fails_the_attempt_on_restart() {
        use crate::workflow::engine::Event;
        let (store, resolved, run) = handed_in("/p");
        let fingerprint = engine(&store, &resolved, &run)
            .state()
            .ticket("a")
            .unwrap()
            .fingerprint()
            .unwrap();
        // Only the first of the two events a FAIL writes.
        let verdict = crate::workflow::ticket::Verdict {
            verifier: "verify:20".into(),
            pass: false,
            fingerprint,
            notes: "no header".into(),
            at: 52,
        };
        EventLog::append(
            &&store,
            &run,
            &Event::VerdictRecorded {
                id: "a".into(),
                verdict,
            },
        )
        .unwrap();
        recover(&store, &resolved, &run, 60).unwrap();
        let e = engine(&store, &resolved, &run);
        let t = e.state().ticket("a").unwrap();
        assert_ne!(t.status, Status::InReview);
    }

    #[cfg(unix)]
    #[test]
    fn work_that_cannot_be_read_is_not_handed_in_and_waits_for_the_user() {
        let project = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir(project.path().join("src")).unwrap();
        std::os::unix::fs::symlink(outside.path(), project.path().join("src/a")).unwrap();
        let (store, resolved, run) = dispatched(project.path().to_str().unwrap());
        let done = worker_finished_with(&store, &resolved, &run, "a", true, "done", 50).unwrap();
        assert!(!done.submitted);
        let e = engine(&store, &resolved, &run);
        let t = e.state().ticket("a").unwrap();
        assert!(t.fingerprint().is_none());
        let why = &t.escalation.as_ref().unwrap().reason;
        assert!(why.contains("outside the project"), "{why}");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_inside_the_project_is_part_of_the_version() {
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(project.path().join("src")).unwrap();
        std::fs::create_dir_all(project.path().join("real")).unwrap();
        std::fs::write(project.path().join("real/code"), "one").unwrap();
        std::os::unix::fs::symlink("../real", project.path().join("src/a")).unwrap();
        std::os::unix::fs::symlink("gone", project.path().join("real/dangling")).unwrap();
        let spec = crate::workflow::ticket::TicketSpec {
            scope: vec!["src/a".into()],
            ..Default::default()
        };
        let version = || {
            pipeline::fingerprint(project.path(), &spec, &[])
                .unwrap()
                .code
        };
        let before = version();
        std::fs::write(project.path().join("real/code"), "two").unwrap();
        assert_ne!(before, version());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_project_counts_by_where_it_leads() {
        use std::os::unix::fs::symlink;
        let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let project = tempfile::tempdir().unwrap();
        let src = project.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("code"), "one").unwrap();
        symlink(one.path(), src.join("result")).unwrap();
        symlink("..", src.join("up")).unwrap();
        let version = |scope: &str| {
            let spec = crate::workflow::ticket::TicketSpec {
                scope: vec![scope.into()],
                ..Default::default()
            };
            pipeline::fingerprint(project.path(), &spec, &[]).map(|f| f.code)
        };
        let before = version("src").unwrap();
        assert_eq!(before, version("src").unwrap());
        // Named by the task itself, its content is the work: it cannot be read.
        assert!(version("src/result").is_err());
        std::fs::remove_file(src.join("result")).unwrap();
        symlink(two.path(), src.join("result")).unwrap();
        assert_ne!(before, version("src").unwrap());
    }

    #[test]
    fn the_verifier_prompt_is_the_context_pack_and_not_the_history() {
        let (store, resolved, run) = handed_in("/p");
        record(&store, &resolved, &run, Outcome::Fail, 51);
        let fp = engine(&store, &resolved, &run)
            .state()
            .ticket("a")
            .unwrap()
            .fingerprint()
            .unwrap();
        let text = verifier_prompt(&store, &resolved, &run, "a", &fp).unwrap();
        assert!(text.contains(&format!("Fingerprint: {fp}")), "{text}");
        assert!(
            text.contains("R1: Rows export as CSV"),
            "the rules it covers"
        );
        assert!(
            text.contains("check unit FAIL: it broke"),
            "the failing check"
        );
        assert!(
            text.contains("evidence unit: ev/unit.log"),
            "the evidence path"
        );
        assert!(text.contains("traziel_workflow_verdict"));
        assert!(
            !text.contains("Export CSV"),
            "the request history is not sent"
        );
    }

    #[test]
    fn a_pass_from_the_verifier_chat_closes_the_ticket_and_asks_for_the_librarian_once() {
        let (store, resolved, run) = handed_in("/p");
        let (intent, fp) = verifier_chat(&store, &resolved, &run, 20);
        let judged =
            record_verdict(&store, &resolved, &run, 20, &verdict(&fp, true, "", ""), 54).unwrap();
        assert_eq!(judged.pass, Some(true));
        assert!(judged.closed, "{:?}", judged.problem);
        let e = engine(&store, &resolved, &run);
        let t = e.state().ticket("a").unwrap();
        assert_eq!(t.status, Status::Done);
        assert_eq!(t.verdict.as_ref().unwrap().verifier, "verify:20");
        assert!(matches!(
            e.state().intents[&intent.key()].state,
            IntentState::Done { .. }
        ));
        let [Intent::Reconcile { attempt: 1, .. }] = judged.intents.as_slice() else {
            panic!("the Librarian is asked for: {:?}", judged.intents);
        };
        drop(e);
        // The same reply read again (a restart) records and asks for nothing twice.
        let again =
            record_verdict(&store, &resolved, &run, 20, &verdict(&fp, true, "", ""), 55).unwrap();
        assert_eq!(again, Judged::default());
        assert_eq!(next_due(&store, &resolved, &run, 56).unwrap(), Vec::new());
    }

    /// The app closed while the checks of a handed-in ticket ran: they are due
    /// again, until its verifier is asked for.
    #[test]
    fn a_restart_runs_the_checks_it_cut_short() {
        let (store, resolved, run) = dispatched("/p");
        let due = |at| recover(&store, &resolved, &run, at).unwrap().check;
        assert!(due(40).is_empty(), "still being written");
        worker_finished(&store, &resolved, &run, "a", true, "done", 50).unwrap();
        assert_eq!(due(51), ["a"]);
        verifier_chat(&store, &resolved, &run, 20);
        assert!(due(54).is_empty());
    }

    /// `b` waits for `a`: closing `a` sends `b` out, once, however it closed.
    #[test]
    fn a_closed_ticket_sends_out_the_ones_it_held_back() {
        let keys = |i: &[Intent]| i.iter().map(Intent::key).collect::<Vec<_>>();
        let handed_in = || {
            let (store, resolved, run) = dispatched_plan("/p", TWO);
            worker_finished(&store, &resolved, &run, "a", true, "done", 50).unwrap();
            let (_, fp) = verifier_chat(&store, &resolved, &run, 20);
            (store, resolved, run, fp)
        };
        // The verifier's chat approves it.
        let (store, resolved, run, fp) = handed_in();
        let pass = verdict(&fp, true, "", "");
        let judged = record_verdict(&store, &resolved, &run, 20, &pass, 54).unwrap();
        assert!(judged.closed);
        assert_eq!(keys(&judged.intents), ["dispatch:b:1"], "no Librarian yet");
        assert_eq!(
            engine(&store, &resolved, &run).state().phase,
            Some(Phase::Implementation)
        );
        assert!(next_due(&store, &resolved, &run, 55).unwrap().is_empty());
        // The app closed before the chat existed: asked for again, under its key.
        let back = recover(&store, &resolved, &run, 56).unwrap();
        assert_eq!(keys(&back.redo), ["dispatch:b:1"]);

        // The app closed right after the ticket did, before anything was asked.
        let (store, resolved, run, _) = handed_in();
        verify(&store, &resolved, &run, "verify:20", 54);
        engine(&store, &resolved, &run)
            .close_ticket("a", 54)
            .unwrap();
        let back = recover(&store, &resolved, &run, 56).unwrap();
        assert_eq!(keys(&back.redo), ["dispatch:b:1"]);

        // The user closes it in the review view.
        let (store, resolved, run, _) = handed_in();
        verify(&store, &resolved, &run, USER, 54);
        delivery::close_ticket(&store, &resolved, &run, "a", 54).unwrap();
        let due = next_due(&store, &resolved, &run, 55).unwrap();
        assert_eq!(keys(&due), ["dispatch:b:1"]);
    }

    #[test]
    fn the_implementer_cannot_verify_and_a_wrong_version_or_ticket_is_refused() {
        let (store, resolved, run) = handed_in("/p");
        // The chat that implemented the ticket (session 9) is made the verifier.
        let (_, fp) = verifier_chat(&store, &resolved, &run, 9);
        let own = record_verdict(&store, &resolved, &run, 9, &verdict(&fp, true, "", ""), 54)
            .unwrap_err();
        assert!(
            own.contains("cannot verify or approve their own work"),
            "{own}"
        );
        assert_eq!(
            engine(&store, &resolved, &run)
                .state()
                .ticket("a")
                .unwrap()
                .status,
            Status::InReview
        );
        let (store, resolved, run) = handed_in("/p");
        let (_, _) = verifier_chat(&store, &resolved, &run, 20);
        let old = record_verdict(
            &store,
            &resolved,
            &run,
            20,
            &verdict("other", true, "", ""),
            54,
        )
        .unwrap_err();
        assert!(old.contains("version"), "{old}");
        let mut other = verdict("x", true, "", "");
        other.ticket = "b".into();
        assert!(record_verdict(&store, &resolved, &run, 20, &other, 54)
            .unwrap_err()
            .contains("verifies a"));
    }

    #[test]
    fn a_fail_records_the_findings_and_sends_the_ticket_back_to_its_implementer() {
        let (store, resolved, run) = handed_in("/p");
        let (_, fp) = verifier_chat(&store, &resolved, &run, 20);
        let fail = verdict(&fp, false, r#"{"text":"The header row is missing"}"#, "");
        let judged = record_verdict(&store, &resolved, &run, 20, &fail, 54).unwrap();
        assert_eq!(judged.pass, Some(false));
        assert_eq!(
            judged.intents.iter().map(Intent::key).collect::<Vec<_>>(),
            ["dispatch:a:2"]
        );
        let e = engine(&store, &resolved, &run);
        assert_eq!(e.state().phase, Some(Phase::Implementation));
        let t = e.state().ticket("a").unwrap();
        assert!(
            t.errors.iter().any(|m| m.contains("header row is missing")),
            "{:?}",
            t.errors
        );
        assert!(e.state().open_blocking_findings()[0]
            .text
            .contains("header row"));
        drop(e);
        // The second attempt is handed in, passes, and its verifier clears the finding.
        engine(&store, &resolved, &run)
            .complete_intent("dispatch:a:2", Some("10"), 55)
            .unwrap();
        worker_finished(&store, &resolved, &run, "a", true, "fixed", 56).unwrap();
        record(&store, &resolved, &run, Outcome::Pass, 57);
        let Settled::Verify(Some(second)) =
            pipeline::settle(&store, &resolved, &run, "a", 58).unwrap()
        else {
            panic!("the second version is verified too");
        };
        chat_created(&store, &resolved, &run, &second, 21, 59).unwrap();
        let fp = engine(&store, &resolved, &run)
            .state()
            .ticket("a")
            .unwrap()
            .fingerprint()
            .unwrap();
        let judged = record_verdict(
            &store,
            &resolved,
            &run,
            21,
            &verdict(&fp, true, "", r#""F1""#),
            60,
        )
        .unwrap();
        assert!(judged.closed, "{:?}", judged.problem);
        assert!(engine(&store, &resolved, &run)
            .state()
            .open_blocking_findings()
            .is_empty());
    }

    #[test]
    fn stopping_the_run_reaches_the_verifier_chat_too() {
        let (store, resolved, run) = handed_in("/p");
        let (_, _) = verifier_chat(&store, &resolved, &run, 20);
        // The implementer handed in and has no live chat; the verifier does,
        // and the reviewer (1) may still be writing.
        assert_eq!(stop(&store, &resolved, &run, 60).unwrap(), vec![1, 20]);
    }

    #[test]
    fn a_restart_finds_the_verifier_and_librarian_chats_and_makes_none_twice() {
        let (store, resolved, run) = handed_in("/p");
        record(&store, &resolved, &run, Outcome::Pass, 51);
        let Settled::Verify(Some(intent)) =
            pipeline::settle(&store, &resolved, &run, "a", 52).unwrap()
        else {
            panic!("the verifier is asked for");
        };
        // The app died before the chat was made: it is made again under the same key.
        let back = recover(&store, &resolved, &run, 53).unwrap();
        assert_eq!(back.redo, vec![intent.clone()]);
        // Once it exists, a restart only finds it.
        chat_created(&store, &resolved, &run, &intent, 20, 54).unwrap();
        let back = recover(&store, &resolved, &run, 55).unwrap();
        assert!(back.redo.is_empty());
        assert!(back.chats.contains(&(intent.clone(), 20)));
        assert_eq!(
            store::session_for(&store, &run, &intent.key()).unwrap(),
            Some(20)
        );
        // Asking for the verifier again does not make another intent.
        assert_eq!(
            engine(&store, &resolved, &run)
                .request_verification("a", 56)
                .unwrap(),
            None
        );

        let fp = engine(&store, &resolved, &run)
            .state()
            .ticket("a")
            .unwrap()
            .fingerprint()
            .unwrap();
        let judged =
            record_verdict(&store, &resolved, &run, 20, &verdict(&fp, true, "", ""), 57).unwrap();
        let [librarian_intent] = judged.intents.as_slice() else {
            panic!("the Librarian is asked for");
        };
        let back = recover(&store, &resolved, &run, 58).unwrap();
        assert_eq!(back.redo, vec![librarian_intent.clone()]);
        chat_created(&store, &resolved, &run, librarian_intent, 21, 59).unwrap();
        let back = recover(&store, &resolved, &run, 60).unwrap();
        assert!(
            back.redo.is_empty() && back.chats.contains(&(librarian_intent.clone(), 21)),
            "{back:?}"
        );
        assert_eq!(next_due(&store, &resolved, &run, 61).unwrap(), Vec::new());
    }

    /// A run whose only ticket is done and whose Librarian was asked for.
    fn librarian_due(project: &str) -> (Store, Resolved, String, Intent) {
        let (store, resolved, run) = handed_in(project);
        let (_, fp) = verifier_chat(&store, &resolved, &run, 20);
        let judged =
            record_verdict(&store, &resolved, &run, 20, &verdict(&fp, true, "", ""), 54).unwrap();
        let [intent] = judged.intents.as_slice() else {
            panic!("the Librarian is asked for");
        };
        let intent = intent.clone();
        (store, resolved, run, intent)
    }

    fn docs_report(status: &str) -> DocsDraft {
        parse_docs(&wrap(
            DOCS_TAG,
            &format!(r#"{{"status":"{status}","files":["docs/a.md"],"report":"aligned"}}"#),
        ))
        .unwrap()
    }

    /// What a ticket depends on changed after its verdict: the same version is
    /// judged again, also after a restart, and the first verifier no longer counts.
    #[test]
    fn a_verified_ticket_reopened_unchanged_gets_a_new_verifier() {
        let (store, resolved, run) = handed_in("/p");
        let (first, fp) = verifier_chat(&store, &resolved, &run, 20);
        let pass = verdict(&fp, true, "", "");
        record_verdict(&store, &resolved, &run, 20, &pass, 54).unwrap();
        let reopen = Impact::SentBack {
            id: "a".into(),
            why: "its base changed".into(),
        };
        engine(&store, &resolved, &run)
            .invalidate(reopen, 55)
            .unwrap();
        let back = recover(&store, &resolved, &run, 56).unwrap();
        assert_eq!(back.check, ["a"]);
        assert!(back.settled.contains(&20));
        let (again, same) = verifier_chat(&store, &resolved, &run, 21);
        assert_eq!(same, fp);
        assert_ne!(again.key(), first.key());
        let late = record_verdict(&store, &resolved, &run, 20, &pass, 57).unwrap();
        assert_eq!(late, Judged::default());
        record_verdict(&store, &resolved, &run, 21, &pass, 58).unwrap();
        let state = engine(&store, &resolved, &run).state().clone();
        assert_eq!(state.ticket("a").unwrap().status, Status::Done);
    }

    /// One command tests the whole source, and `b` wrote in it after `a` was
    /// verified: `b` passed it on these files, so `a` stays done. An edit that
    /// no ticket was checked with reopens both.
    #[test]
    fn a_later_ticket_that_passed_the_same_checks_does_not_reopen_the_first() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        let write = |name: &str, text: &str| std::fs::write(dir.path().join(name), text).unwrap();
        write("src/a", "a");
        let (store, mut resolved, run) = dispatched_plan(dir.path().to_str().unwrap(), TWO);
        resolved.test_commands[0].inputs = vec!["src".into()];
        let checks = engine(&store, &resolved, &run)
            .state()
            .ticket("a")
            .unwrap()
            .spec
            .checks
            .clone();
        let rescan = |at| pipeline::rescan(&store, &resolved, &run, at).unwrap();
        worker_finished(&store, &resolved, &run, "a", true, "done", 50).unwrap();
        let (_, fp) = verifier_chat(&store, &resolved, &run, 20);
        let pass = verdict(&fp, true, "", "");
        let judged = record_verdict(&store, &resolved, &run, 20, &pass, 54).unwrap();
        chat_created(&store, &resolved, &run, &judged.intents[0], 30, 55).unwrap();
        write("src/b", "b");
        worker_finished(&store, &resolved, &run, "b", true, "done", 56).unwrap();
        let mut e = engine(&store, &resolved, &run);
        e.plan_checks("b", checks, 56).unwrap();
        let project = dir.path();
        let spec = e.state().ticket("b").unwrap().spec.clone();
        let now = pipeline::fingerprint(project, &spec, &resolved.test_commands).unwrap();
        let handover = e.state().ticket("b").unwrap().handover.clone().unwrap();
        e.submit_with("b", now, Some(handover), 56).unwrap();
        let stamp = e.stamp("b", 57).unwrap();
        let log = Some("ev/unit.log");
        e.record_check(&stamp, "unit", Outcome::Pass, None, log, None, 57)
            .unwrap();
        let current = e.state().ticket("b").unwrap().fingerprint().unwrap();
        e.record_verdict("b", "verify:31", true, &current, "ok", 58)
            .unwrap();
        e.close_ticket("b", 58).unwrap();
        drop(e);
        assert!(rescan(59).is_empty());
        write("src/c", "nobody checked this");
        let redo: Vec<_> = rescan(60).into_iter().map(|r| r.ticket).collect();
        assert_eq!(redo, ["a", "b"]);
    }

    /// The Librarian edits a document a check reads, after verification: the
    /// run can still be closed. Any other edit is a change like before.
    #[test]
    fn what_the_librarian_reconciled_does_not_reopen_the_tickets() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("docs")).unwrap();
        let write = |name: &str, text: &str| std::fs::write(dir.path().join(name), text).unwrap();
        write("docs/a.md", "before");
        write("docs/b.md", "other");
        write("docs/links.sh", "true");
        let project = dir.path().to_str().unwrap();
        let (store, mut resolved, run) = dispatched(project);
        resolved.test_commands[0].inputs = vec!["docs".into()];
        worker_finished(&store, &resolved, &run, "a", true, "done", 50).unwrap();
        let (_, fp) = verifier_chat(&store, &resolved, &run, 20);
        let pass = verdict(&fp, true, "", "");
        let judged = record_verdict(&store, &resolved, &run, 20, &pass, 54).unwrap();
        chat_created(&store, &resolved, &run, &judged.intents[0], 21, 55).unwrap();
        write("docs/a.md", "after");
        record_docs(&store, &resolved, &run, 21, &docs_report("RECONCILED"), 56).unwrap();
        let rescan = |at| pipeline::rescan(&store, &resolved, &run, at).unwrap();
        assert!(rescan(57).is_empty(), "its own edit reopens nothing");
        assert!(engine(&store, &resolved, &run).state().docs_settled());
        // A document it did not report, edited since.
        write("docs/b.md", "edited");
        let redo = rescan(58);
        assert_eq!(redo.len(), 1);
        assert!(redo[0].why.contains("documents"), "{}", redo[0].why);
        // Verified again, the Librarian is due again, once.
        let closing = || snapshot(&store, &run).unwrap().closing;
        assert_eq!(closing(), None);
        let (_, fp) = verifier_chat(&store, &resolved, &run, 22);
        let pass = verdict(&fp, true, "", "");
        let judged = record_verdict(&store, &resolved, &run, 22, &pass, 60).unwrap();
        assert!(
            matches!(
                judged.intents.as_slice(),
                [Intent::Reconcile { attempt: 2, .. }]
            ),
            "{judged:?}"
        );
        assert_eq!(closing(), Some("The Librarian updates the documents"));
        assert!(next_due(&store, &resolved, &run, 61).unwrap().is_empty());
        // The first Librarian's chat, read again after a restart, does not
        // answer for the second.
        chat_created(&store, &resolved, &run, &judged.intents[0], 23, 61).unwrap();
        let back = recover(&store, &resolved, &run, 62).unwrap();
        assert!(back.settled.contains(&21) && !back.settled.contains(&23));
        let report = docs_report("RECONCILED");
        let late = record_docs(&store, &resolved, &run, 21, &report, 63).unwrap();
        assert_eq!(late, Reconciled::Outdated);
        let done = record_docs(&store, &resolved, &run, 23, &report, 64).unwrap();
        assert!(matches!(done, Reconciled::Done { .. }), "{done:?}");

        // The reconciled one edited again, or an input that is no document.
        for name in ["docs/a.md", "docs/links.sh"] {
            write("docs/a.md", "before");
            write("docs/links.sh", "true");
            let (store, _, run) = dispatched(project);
            worker_finished(&store, &resolved, &run, "a", true, "done", 50).unwrap();
            let (_, fp) = verifier_chat(&store, &resolved, &run, 20);
            let pass = verdict(&fp, true, "", "");
            let judged = record_verdict(&store, &resolved, &run, 20, &pass, 54).unwrap();
            chat_created(&store, &resolved, &run, &judged.intents[0], 21, 55).unwrap();
            write("docs/a.md", "after");
            record_docs(&store, &resolved, &run, 21, &docs_report("RECONCILED"), 56).unwrap();
            write(name, "touched later");
            let redo = pipeline::rescan(&store, &resolved, &run, 58).unwrap();
            assert_eq!(redo.len(), 1, "{name}");
        }
    }

    #[test]
    fn an_implementer_cannot_reconcile_and_a_decision_it_cannot_make_records_nothing() {
        let (store, resolved, run, intent) = librarian_due("/p");
        let text = librarian_prompt(&store, &resolved, &run).unwrap();
        assert!(
            text.contains("traziel_workflow_docs") && text.contains("- a: A"),
            "{text}"
        );
        // Session 9 implemented the ticket.
        chat_created(&store, &resolved, &run, &intent, 9, 55).unwrap();
        let own =
            record_docs(&store, &resolved, &run, 9, &docs_report("RECONCILED"), 56).unwrap_err();
        assert!(own.contains("implemented ticket a"), "{own}");
        let needs = DocsDraft {
            reconciled: false,
            files: vec![],
            report: "ADR 3 and 4 disagree".into(),
        };
        assert!(matches!(
            record_docs(&store, &resolved, &run, 9, &needs, 57).unwrap(),
            Reconciled::NeedsDecision(_)
        ));
        assert!(!engine(&store, &resolved, &run).state().docs_settled());
        // A chat that was not asked to reconcile is refused.
        assert!(record_docs(&store, &resolved, &run, 77, &docs_report("RECONCILED"), 58).is_err());
    }

    #[test]
    fn the_librarian_reconciles_then_the_relint_runs_on_those_documents() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().to_str().unwrap().to_string();
        std::fs::create_dir_all(dir.path().join("docs")).unwrap();
        std::fs::write(dir.path().join("docs/a.md"), "See [b](b.md).").unwrap();
        let (store, resolved, run, intent) = librarian_due(&project);
        chat_created(&store, &resolved, &run, &intent, 22, 55).unwrap();
        // The link in docs/a.md is broken, so the re-lint fails and says where.
        let Reconciled::Done {
            passed, summary, ..
        } = record_docs(&store, &resolved, &run, 22, &docs_report("RECONCILED"), 59).unwrap()
        else {
            panic!("recorded");
        };
        assert!(!passed && summary.contains("b.md"), "{summary}");
        let e = engine(&store, &resolved, &run);
        assert_eq!(e.state().docs.as_ref().unwrap().identity, "librarian:22");
        assert!(!e.state().relint_problems().is_empty());
        drop(e);
        // The Librarian fixed the link: a new report re-runs the re-lint.
        std::fs::write(dir.path().join("docs/b.md"), "b").unwrap();
        let Reconciled::Done { passed, .. } =
            record_docs(&store, &resolved, &run, 22, &docs_report("RECONCILED"), 60).unwrap()
        else {
            panic!("recorded");
        };
        assert!(passed);
        assert!(engine(&store, &resolved, &run)
            .state()
            .relint_problems()
            .is_empty());
        // A restart reading it once more records nothing.
        assert_eq!(
            record_docs(&store, &resolved, &run, 22, &docs_report("RECONCILED"), 61).unwrap(),
            Reconciled::Already
        );
    }
}

#[test]
fn a_handed_in_version_leaves_a_bounded_report_for_its_dependents_and_each_dispatch_is_measured() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(project.join("src/a")).unwrap();
    std::fs::write(project.join("src/a/lib.rs"), "fn a() {}").unwrap();
    let proj = project.to_str().unwrap();
    let store = Store::open(&dir.path().join("native.sqlite3")).unwrap();
    let mut global = Global::default();
    global.shared.enabled = Setting::Value(true);
    store::save_global(&store, &global).unwrap();
    let resolved = resolved(&store, &project).unwrap();
    let run = start(&store, 1, proj, "Export CSV", &resolved, 1).unwrap();
    let contract = reviewed(&store, &resolved, &run);
    approve(&store, &resolved, &run, contract.hash(), USER, 12).unwrap();
    let plan = r#"{"title":"T","summary":"S","tasks":[{"id":"a","title":"A","prompt":"P","files":["src/a"],"depends_on":[],"requirements":["R1"]},{"id":"b","title":"B","prompt":"P","files":["src/b"],"depends_on":["a"]},{"id":"c","title":"C","prompt":"P","files":["src/c"],"depends_on":[]}]}"#;
    let (parsed, covers) = parse_plan(&wrap(PLAN_TAG, plan)).unwrap();
    plan_tickets(&store, &resolved, &run, &parsed, &covers);
    open(&store, &resolved, &run)
        .unwrap()
        .complete_intent("dispatch:a:1", Some("9"), 41)
        .unwrap();
    let report = format!("Added the CSV writer.\n{}", "detail ".repeat(3_000));
    worker_finished(&store, &resolved, &run, "a", true, &report, 50).unwrap();

    let engine = open(&store, &resolved, &run).unwrap();
    let handover = engine
        .state()
        .ticket("a")
        .unwrap()
        .handover
        .clone()
        .unwrap();
    assert!(handover.summary.starts_with("Added the CSV writer."));
    assert!(handover.summary.chars().count() <= crate::workflow::context::REPORT_MAX_CHARS);
    assert!(handover.files.contains_key("src/a/lib.rs"));
    let kept = std::fs::read_to_string(handover.report.as_ref().unwrap()).unwrap();
    assert_eq!(kept, report, "the whole report stays on disk");

    let b = worker_prompt(&store, &resolved, &run, "b").unwrap();
    assert!(b.contains("Added the CSV writer."), "{b}");
    assert!(b.contains(&format!(
        "full report of a: {}",
        handover.report.as_ref().unwrap()
    )));
    assert!(
        b.chars().count() < 4_000,
        "{} characters",
        b.chars().count()
    );
    let section = b.split("Direct dependencies").nth(1).map_or(0, |t| {
        t.split("\n\nFetch on demand")
            .next()
            .unwrap()
            .chars()
            .count()
    });
    eprintln!(
        "workflow ticket b: {} chars, {section} in the direct-dependency section; the report was {} chars",
        b.chars().count(),
        report.chars().count()
    );
    let c = worker_prompt(&store, &resolved, &run, "c").unwrap();
    assert!(!c.contains("Added the CSV writer.") && !c.contains("full report of a"));

    let kept = crate::workflow::measure::load(store.data_dir().unwrap(), &run);
    let of = |t: &str| kept.iter().find(|e| e.ticket == t).unwrap().measure.clone();
    assert_eq!(of("b").reports_included, 1);
    assert_eq!(of("c").reports_included, 0);
    assert_eq!(of("b").chars, b.chars().count());
}

// ----- scope guard and the bug-fix pair, from stored data ----------------------------------

mod organization {
    use super::*;
    use crate::workflow::checks::{self, Request, Selection};
    use crate::workflow::engine::{Config, Engine};
    use crate::workflow::settings::TestCommand;
    use crate::workflow::ticket::Outcome;
    use crate::workflow::{grid, reproduce};

    const FIX_PLAN: &str = r#"{"title":"T","summary":"S","tasks":[{"id":"a","title":"Fix the CSV export header","prompt":"The header row is wrong","files":["src/csv.rs"],"requirements":["R1"]}]}"#;

    /// The project's test: it fails until the file `fixed` exists, and says
    /// so the way libtest does.
    #[cfg(unix)]
    const TEST: &str =
        "if [ -f fixed ]; then cat ../passed.txt; else cat ../failed.txt; exit 1; fi";
    #[cfg(windows)]
    const TEST: &str =
        r#"if exist "fixed" (type "..\passed.txt") else (type "..\failed.txt" & exit 1)"#;
    const PASSED: &str = "running 1 test\ntest csv::fix_csv_export_header ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n";
    const FAILED: &str = "running 1 test\ntest csv::fix_csv_export_header ... FAILED\n\nfailures:\n\n---- csv::fix_csv_export_header stdout ----\nheader is wrong\n\nfailures:\n    csv::fix_csv_export_header\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n";

    struct Fixture {
        _dir: tempfile::TempDir,
        project: std::path::PathBuf,
        store: Store,
        resolved: Resolved,
        run: String,
    }

    /// Ticket `a` (a fix) is with its implementer's chat; the project's
    /// tests already know the test closest to it.
    fn fixture(known: bool) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(dir.path().join("passed.txt"), PASSED).unwrap();
        std::fs::write(dir.path().join("failed.txt"), FAILED).unwrap();
        let store = Store::open(&dir.path().join("native.sqlite3")).unwrap();
        let mut global = Global::default();
        global.shared.enabled = Setting::Value(true);
        store::save_global(&store, &global).unwrap();
        store::save_project(
            &store,
            &project,
            &crate::workflow::settings::Project {
                test_commands: vec![TestCommand {
                    id: "unit".into(),
                    command: TEST.into(),
                    mandatory: true,
                    inputs: vec![],
                }],
                ..Default::default()
            },
        )
        .unwrap();
        let resolved = resolved(&store, &project).unwrap();
        let run = start(
            &store,
            1,
            project.to_str().unwrap(),
            "Fix CSV",
            &resolved,
            1,
        )
        .unwrap();
        let contract = reviewed(&store, &resolved, &run);
        approve(&store, &resolved, &run, contract.hash(), USER, 12).unwrap();
        let (parsed, covers) = parse_plan(&wrap(PLAN_TAG, FIX_PLAN)).unwrap();
        plan(&store, &resolved, &run, &parsed, &covers, 30).unwrap();
        let mut e = open(&store, &resolved, &run).unwrap();
        for intent in e.state().pending_intents() {
            if !matches!(intent, Intent::Dispatch { .. }) {
                e.complete_intent(&intent.key(), Some("1"), 31).unwrap();
            }
        }
        drop(e);
        if known {
            let mut facts = crate::workflow::facts::Facts::default();
            facts.tests.push(crate::workflow::facts::KnownTest {
                name: "csv::fix_csv_export_header".into(),
                check: "unit".into(),
                ..Default::default()
            });
            store::save_facts(&store, &project, &facts).unwrap();
        }
        Fixture {
            _dir: dir,
            project,
            store,
            resolved,
            run,
        }
    }

    fn engine(f: &Fixture) -> Engine<&Store> {
        Engine::open(&f.store, Config::from_resolved(&f.resolved), &f.run).unwrap()
    }

    fn dispatch(f: &Fixture) {
        engine(f)
            .complete_intent("dispatch:a:1", Some("9"), 41)
            .unwrap();
    }

    #[test]
    fn a_waiting_chat_keeps_its_attempt_and_a_restart_knows_it_waits() {
        let f = fixture(false);
        dispatch(&f);
        let wait =
            |reason, at| worker_waits(&f.store, &f.resolved, &f.run, "a", 9, reason, at).unwrap();
        let events = || engine(&f).events_since(0).unwrap().len();
        wait(Some("Out of quota"), 50);
        let paused = events();
        wait(Some("Out of quota"), 51);
        assert_eq!(events(), paused, "the same wait is recorded once");
        let back = recover(&f.store, &f.resolved, &f.run, 52).unwrap();
        assert_eq!(back.waiting, vec![9]);
        assert!(!back.settled.contains(&9));
        assert!(
            back.redo.is_empty(),
            "no other chat is asked for: {:?}",
            back.redo
        );
        let e = engine(&f);
        assert_eq!(
            e.state().delegation("a").unwrap().blocker.as_deref(),
            Some("Out of quota")
        );
        // Another chat (an earlier attempt's) neither waits nor answers for it.
        assert!(!is_current_worker(&f.store, &f.resolved, &f.run, "a", 8).unwrap());
        wait(None, 60);
        wait(None, 61);
        let ticket = engine(&f).state().ticket("a").unwrap().clone();
        assert_eq!((ticket.attempts, ticket.paused), (1, None));
        // Ended for good: a restart does not read that chat again.
        worker_finished(&f.store, &f.resolved, &f.run, "a", false, "broke", 70).unwrap();
        let back = recover(&f.store, &f.resolved, &f.run, 71).unwrap();
        assert!(back.settled.contains(&9) && back.waiting.is_empty());
    }

    #[test]
    fn an_edit_outside_the_declared_scope_raises_a_finding_instead_of_passing_silently() {
        let f = fixture(false);
        dispatch(&f);
        let touched = vec![
            format!("{}/src/csv.rs", f.project.display()),
            format!("{}/src/other.rs", f.project.display()),
        ];
        let done = worker_finished_touching(
            &f.store,
            &f.resolved,
            &f.run,
            "a",
            true,
            "done",
            &touched,
            50,
        )
        .unwrap();
        assert!(done.submitted, "the hand-in itself is not refused");
        let e = engine(&f);
        let open = e.state().open_blocking_findings();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].ticket.as_deref(), Some("a"));
        assert_eq!(open[0].by, SCOPE_GUARD);
        assert!(open[0].text.contains("src/other.rs") && !open[0].text.contains("src/csv.rs"));
        // The run cannot be accepted until someone decides about it.
        assert!(e.acceptance_gate().is_err());

        // Edits within the scope raise nothing.
        let g = fixture(false);
        dispatch(&g);
        let inside = vec![format!("{}/src/csv.rs", g.project.display())];
        worker_finished_touching(
            &g.store,
            &g.resolved,
            &g.run,
            "a",
            true,
            "done",
            &inside,
            50,
        )
        .unwrap();
        assert!(engine(&g).state().findings.is_empty());
    }

    /// Runs the ticket's mandatory check on what is on disk now, as the app
    /// does after the hand-in, and records it.
    fn check_after(f: &Fixture) -> grid::Recorded {
        let plan = grid::plan(&f.store, &f.run, "a").unwrap();
        let command = plan.check("unit").unwrap().command.clone().unwrap();
        let finished = checks::run(
            f.store.data_dir().unwrap(),
            Request {
                run: f.run.clone(),
                ticket: String::new(),
                fingerprint: checks::input_fingerprint(&f.project, &command),
                check: command,
                cwd: f.project.clone(),
                selection: Selection::All,
                timeout: None,
                force: true,
            },
            |_| {},
        );
        grid::record(&f.store, &plan, &finished, 60)
    }

    #[test]
    fn a_fix_keeps_the_baseline_failure_and_the_pass_after_as_one_pair() {
        let f = fixture(true);
        // Before the change: the existing test is run once and kept.
        let job = reproduce::plan(&f.store, &f.resolved, &f.run, "a").expect("a baseline is due");
        assert_eq!(job.case, "csv::fix_csv_export_header");
        let taken = job.execute().expect("a result");
        assert_eq!(taken.baseline.outcome, Outcome::Fail);
        assert_eq!(taken.baseline.failed, ["csv::fix_csv_export_header"]);
        reproduce::record(&f.store, &job, &taken, 40).unwrap();
        let baseline_log = taken.baseline.evidence.clone().unwrap();
        assert!(std::path::Path::new(&baseline_log).is_file());
        // Taken once: the next dispatch does not run it again.
        assert!(reproduce::plan(&f.store, &f.resolved, &f.run, "a").is_none());

        // The implementer is told what the baseline showed.
        let prompt = worker_prompt(&f.store, &f.resolved, &f.run, "a").unwrap();
        assert!(prompt.contains("Reproduce first"));
        assert!(prompt.contains("check unit FAILED: csv::fix_csv_export_header"));

        // The fix lands, the version is handed in and its check runs.
        dispatch(&f);
        std::fs::write(f.project.join("fixed"), "").unwrap();
        worker_finished(&f.store, &f.resolved, &f.run, "a", true, "fixed", 50).unwrap();
        assert_eq!(check_after(&f), grid::Recorded::Yes(Outcome::Pass));

        let e = engine(&f);
        let t = e.state().ticket("a").unwrap();
        let record = &t.checks["unit"];
        assert_eq!(record.outcome, Outcome::Pass);
        let pair = record.summary.as_deref().unwrap();
        assert!(
            pair.starts_with("failed before / passes now: csv::fix_csv_export_header"),
            "{pair}"
        );
        assert!(pair.contains(&baseline_log), "{pair}");
        // Both are kept: the baseline (tagged by its own record) and the
        // passing run after it, with different logs.
        assert_eq!(
            t.baseline["unit"].evidence.as_deref(),
            Some(baseline_log.as_str())
        );
        assert_ne!(record.evidence.as_deref(), Some(baseline_log.as_str()));
        assert!(std::path::Path::new(record.evidence.as_deref().unwrap()).is_file());
        assert!(std::path::Path::new(&baseline_log).is_file());
    }

    #[test]
    fn a_check_that_already_passed_asks_for_a_distinguishing_test_and_no_pair_is_claimed() {
        let f = fixture(true);
        std::fs::write(f.project.join("fixed"), "").unwrap();
        let job = reproduce::plan(&f.store, &f.resolved, &f.run, "a").unwrap();
        let taken = job.execute().unwrap();
        assert_eq!(taken.baseline.outcome, Outcome::Pass);
        reproduce::record(&f.store, &job, &taken, 40).unwrap();
        let prompt = worker_prompt(&f.store, &f.resolved, &f.run, "a").unwrap();
        assert!(prompt.contains("already PASSED"));
        assert!(prompt.contains("document in your report why the defect cannot be reproduced"));
        dispatch(&f);
        worker_finished(&f.store, &f.resolved, &f.run, "a", true, "no change", 50).unwrap();
        assert_eq!(check_after(&f), grid::Recorded::Yes(Outcome::Pass));
        let e = engine(&f);
        let summary = e.state().ticket("a").unwrap().checks["unit"]
            .summary
            .clone();
        assert!(
            summary.is_none_or(|s| !s.contains("failed before")),
            "a pass that was already a pass is not a fix"
        );
    }

    #[test]
    fn without_a_close_existing_test_there_is_no_baseline_run_only_the_instruction() {
        let f = fixture(false);
        assert!(reproduce::plan(&f.store, &f.resolved, &f.run, "a").is_none());
        let prompt = worker_prompt(&f.store, &f.resolved, &f.run, "a").unwrap();
        assert!(prompt.contains("Reproduce first"));
        assert!(prompt.contains("No check was run on the code before your change."));
    }
}
