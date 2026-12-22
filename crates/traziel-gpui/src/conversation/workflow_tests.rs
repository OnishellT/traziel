use super::workflow_strip::*;
use super::*;
use crate::workflow::gate;
use gpui::{TestAppContext, WindowHandle};
use std::{cell::RefCell, rc::Rc, sync::Mutex};
use traziel_core::{
    store::Store,
    workflow::{
        contract::Decision,
        flow::{self, ContractDraft, QuestionDraft, ReviewDraft, Snapshot},
        settings::{Global, Role, RoleAssignment, Setting},
        store as wstore,
    },
};

const CWD: &str = "/missing/workflow-project";
const CONTRACT: &str = r#"{"will_do":["Export the report as CSV"],"how_checked":["Unit test"],"out_of_scope":["XLSX"],"requirements":[{"id":"R1","text":"Rows export as CSV","source":"user"}],"rules":[{"id":"RULE1","text":"Stay in the project"}],"spec":{"classification":{"complexity":"low","risk":"low","profile":"SMALL","complexity_reason":"one module","risk_reason":"nothing at risk"},"acceptance":[{"id":"AC1","requirements":["R1"],"kind":"positive","given":"a report","when":"exported","then":"a CSV"},{"id":"AC2","requirements":["R1"],"kind":"negative","given":"nothing","when":"exported","then":"a header"}],"traceability":[{"requirement":"R1","acceptance":["AC1","AC2"],"checks":["cargo test"]}]}}"#;

fn conversation(cx: &mut TestAppContext) -> WindowHandle<Conversation> {
    let store = Store::open(Path::new(":memory:")).unwrap();
    let mut summary = store.create("codex", CWD).unwrap();
    summary.provider = "fixture".into();
    cx.update(|cx| {
        input::bind(cx);
        cx.open_window(Default::default(), |_, cx| {
            cx.new(|cx| {
                let mut view = Conversation::new(summary, Arc::new(Mutex::new(store)), cx);
                view.loaded = true;
                view
            })
        })
        .unwrap()
    })
}

/// The chat under test runs the `fixture` harness; with the design roles
/// set to it the lead chat itself writes the design.
fn enabled_context() -> gate::Context {
    let mut context = context_with_roles(Some("fixture"));
    context.references = vec!["GLOSSARY.md".into()];
    context
}

/// `None` leaves the roles at their defaults (Claude Code).
fn context_with_roles(harness: Option<&str>) -> gate::Context {
    let mut global = Global::default();
    global.shared.enabled = Setting::Value(true);
    if let Some(harness) = harness {
        for role in [Role::Clarify, Role::Design] {
            *global.shared.roles.get_mut(role) = Setting::Value(RoleAssignment {
                harness: harness.into(),
                model: None,
            });
        }
    }
    gate::Context {
        resolved: traziel_core::workflow::settings::resolve_all(&global, None),
        template: traziel_core::workflow::template::builtin(),
        references: vec!["GLOSSARY.md".into()],
    }
}

fn store() -> Store {
    let store = Store::open(Path::new(":memory:")).unwrap();
    let mut global = Global::default();
    global.shared.enabled = Setting::Value(true);
    wstore::save_global(&store, &global).unwrap();
    store
}

fn draft() -> ContractDraft {
    flow::parse_contract(&format!("<{t}>{CONTRACT}</{t}>", t = flow::CONTRACT_TAG)).unwrap()
}

/// A run that asks one question.
fn asking() -> Snapshot {
    let store = store();
    let resolved = flow::resolved(&store, Path::new(CWD)).unwrap();
    let run = flow::start(&store, 1, CWD, "Export CSV", &resolved, 1).unwrap();
    flow::ask(
        &store,
        &resolved,
        &run,
        1,
        &[QuestionDraft {
            text: "Which delimiter?".into(),
            recommended: "comma".into(),
        }],
        2,
    )
    .unwrap();
    flow::snapshot(&store, &run).unwrap()
}

/// A run whose reviewer passed the contract, waiting for the user.
fn approvable() -> Snapshot {
    let store = store();
    let resolved = flow::resolved(&store, Path::new(CWD)).unwrap();
    let run = flow::start(&store, 1, CWD, "Export CSV", &resolved, 1).unwrap();
    let (contract, _) = flow::propose(&store, &resolved, &run, 1, &draft(), 2).unwrap();
    flow::review(
        &store,
        &resolved,
        &run,
        2,
        &ReviewDraft {
            hash: contract.hash().into(),
            decision: Decision::Pass,
            report: "ok".into(),
            back_translations: Vec::new(),
        },
        3,
    )
    .unwrap();
    flow::snapshot(&store, &run).unwrap()
}

fn row(role: &str, text: &str, first: bool) -> traziel_core::transcript::Row {
    traziel_core::transcript::Row {
        role: role.into(),
        text: text.into(),
        first,
        sent_at: None,
    }
}

fn watch<E: 'static>(
    window: &WindowHandle<Conversation>,
    cx: &mut TestAppContext,
    describe: impl Fn(&E) -> String + 'static,
) -> Rc<RefCell<Vec<String>>>
where
    Conversation: EventEmitter<E>,
{
    let log = Rc::new(RefCell::new(Vec::new()));
    let seen = log.clone();
    let view = window.root(cx).unwrap();
    cx.update(|cx| {
        cx.subscribe(&view, move |_, event: &E, _| {
            seen.borrow_mut().push(describe(event))
        })
        .detach()
    });
    log
}

#[gpui::test]
fn with_the_workflow_off_a_message_is_sent_exactly_as_before(cx: &mut TestAppContext) {
    let window = conversation(cx);
    let starts = watch::<WorkflowStart>(&window, cx, |e| e.0.clone());
    let answers = watch::<WorkflowAnswer>(&window, cx, |e| e.text.clone());
    window
        .update(cx, |view, _, cx| {
            // Even a chat with a stale run in memory is untouched while off.
            view.workflow.loaded = true;
            view.workflow.snapshot = Some(asking());
            view.input
                .update(cx, |input, cx| input.set_text("Plain question".into(), cx));
            view.send(cx);
            assert!(view.busy && view.summary.has_messages);
            assert!(view.workflow.prepared.is_none() && view.workflow.turn.is_none());
            let prompts: Vec<_> = view
                .transcript
                .read(cx)
                .source_rows()
                .iter()
                .filter(|row| row.is_prompt())
                .map(|row| row.text.clone())
                .collect();
            assert_eq!(prompts, vec!["Plain question".to_owned()]);
            assert!(view.take_workflow_prompt().is_none());
        })
        .unwrap();
    assert!(starts.borrow().is_empty() && answers.borrow().is_empty());
}

#[gpui::test]
fn enabled_a_request_starts_a_run_and_the_model_is_asked_for_a_design(cx: &mut TestAppContext) {
    let window = conversation(cx);
    let starts = watch::<WorkflowStart>(&window, cx, |e| e.0.clone());
    cx.update(|cx| gate::set(CWD, Some(enabled_context()), cx));
    window
        .update(cx, |view, _, cx| {
            view.workflow.loaded = true;
            let text = "  Export CSV\nwith  odd spacing ";
            view.input
                .update(cx, |input, cx| input.set_text(text.into(), cx));
            view.send(cx);
            assert_eq!(view.workflow.turn, Some(Turn::Design));
            // The user's own words are what the history shows.
            let rows = view.transcript.read(cx).source_rows();
            assert_eq!(
                rows.iter()
                    .filter(|r| r.is_prompt())
                    .map(|r| r.text.as_str())
                    .collect::<String>(),
                text
            );
        })
        .unwrap();
    assert_eq!(
        starts.borrow().as_slice(),
        ["  Export CSV\nwith  odd spacing ".to_owned()]
    );
}

#[gpui::test]
fn the_design_prompt_has_the_request_the_answers_and_the_tags(cx: &mut TestAppContext) {
    let window = conversation(cx);
    cx.update(|cx| gate::set(CWD, Some(enabled_context()), cx));
    window
        .update(cx, |view, _, cx| {
            view.workflow.loaded = true;
            view.workflow_prepare("Export CSV", cx);
            let prompt = view.workflow.prepared.clone().unwrap();
            for needle in [
                "Export CSV",
                flow::QUESTIONS_TAG,
                flow::CONTRACT_TAG,
                "GLOSSARY.md",
            ] {
                assert!(prompt.contains(needle), "{needle}");
            }
            // With a contract already waiting, a typed message is a change request.
            view.workflow.snapshot = Some(approvable());
            view.workflow_prepare("Also log every export", cx);
            let prompt = view.workflow.prepared.clone().unwrap();
            assert!(prompt.contains("The user asks for a change"));
            assert!(prompt.contains("Also log every export") && prompt.contains("sha256:"));
        })
        .unwrap();
}

#[gpui::test]
fn an_open_question_takes_the_next_message_as_its_answer_without_a_turn(cx: &mut TestAppContext) {
    let window = conversation(cx);
    let answers = watch::<WorkflowAnswer>(&window, cx, |e| format!("{}={}", e.question, e.text));
    cx.update(|cx| gate::set(CWD, Some(enabled_context()), cx));
    window
        .update(cx, |view, _, cx| {
            view.workflow.loaded = true;
            view.workflow.snapshot = Some(asking());
            view.input.update(cx, |input, cx| {
                input.set_text("semicolon,  not comma".into(), cx)
            });
            view.send(cx);
            assert!(
                !view.busy,
                "an answer is recorded, it does not start a turn"
            );
            assert!(view.input.read(cx).content.is_empty());
            assert!(view.workflow.after.is_some());
            // The history keeps the answer with the question it belongs to.
            let rows = view.transcript.read(cx).source_rows();
            assert_eq!(
                traziel_core::transcript::answer::decode(&rows[0].text),
                Some(("Which delimiter?", "semicolon,  not comma"))
            );
            assert_eq!(
                view.transcript.read(cx).last_prompt_text().as_deref(),
                Some("semicolon,  not comma")
            );
        })
        .unwrap();
    assert_eq!(
        answers.borrow().as_slice(),
        ["q1=semicolon,  not comma".to_owned()]
    );
}

#[gpui::test]
fn a_reply_is_read_once_and_an_unusable_one_is_an_error_never_an_action(cx: &mut TestAppContext) {
    let window = conversation(cx);
    let replies = watch::<WorkflowReply>(&window, cx, |e| {
        format!("{:?}", std::mem::discriminant(&e.0))
            .len()
            .to_string()
    });
    cx.update(|cx| gate::set(CWD, Some(enabled_context()), cx));
    window
        .update(cx, |view, _, cx| {
            view.workflow.loaded = true;
            view.status = "Ready".into();
            // A cut-off block.
            view.workflow.turn = Some(Turn::Design);
            view.transcript.update(cx, |t, cx| {
                t.patch(
                    0,
                    vec![
                        row("user", "Export CSV", true),
                        row(
                            "assistant",
                            "Plan.\n<traziel_workflow_contract>{\"will_do\":[\"x",
                            false,
                        ),
                    ],
                    cx,
                )
            });
            view.finish_workflow_turn(cx);
            let (error, retry) = view.workflow.error.clone().unwrap();
            assert!(error.brief.contains("cut off"), "{error:?}");
            assert_eq!(retry, Retry::Turn(Turn::Design));
            assert!(view.workflow.after.is_none());
            // A turn that never ran is a failed turn, not a missing proposal.
            view.workflow.turn = Some(Turn::Design);
            view.status = "Project folder /gone does not exist".into();
            view.finish_workflow_turn(cx);
            let (error, retry) = view.workflow.error.clone().unwrap();
            assert_eq!(error.brief, "The turn failed");
            assert_eq!(error.detail, "Project folder /gone does not exist");
            assert_eq!(retry, Retry::Turn(Turn::Design));
        })
        .unwrap();
    assert!(replies.borrow().is_empty());
}

#[test]
fn routes_follow_the_state_of_the_run() {
    assert_eq!(route(false, None), Route::Normal, "not looked up yet");
    assert_eq!(route(true, None), Route::Start);
    assert_eq!(route(true, Some(&asking())), Route::Answer("q1".into()));
    assert_eq!(route(true, Some(&approvable())), Route::Revise);
}

#[test]
fn the_strip_shows_one_stage_and_the_card_the_decision() {
    let asking = asking();
    assert_eq!(stage(&asking, false, false), Stage::Question);
    assert_eq!(stage(&asking, true, false), Stage::Drafting);
    let approvable = approvable();
    assert_eq!(stage(&approvable, false, false), Stage::Approve);
    assert_eq!(
        stage(&approvable, true, false),
        Stage::Drafting,
        "a revision in progress hides the old card"
    );
    let contract = approvable.contract.as_ref().unwrap();
    assert_eq!(goal(contract), "Export the report as CSV");
    assert_eq!(
        summary(contract),
        "SMALL profile · low risk · 1 requirement · 2 acceptance criteria · 1 out of scope"
    );
    assert!(!owes_design(&approvable, false));
    assert!(
        !owes_design(&asking, false),
        "an open question owes nothing"
    );
}

#[gpui::test]
fn the_approval_card_shows_the_goal_counts_verdict_and_opens_the_contract(cx: &mut TestAppContext) {
    let window = conversation(cx);
    cx.update(|cx| gate::set(CWD, Some(enabled_context()), cx));
    window
        .update(cx, |view, _, _| {
            view.workflow.loaded = true;
            view.workflow.snapshot = Some(approvable());
            assert!(view.workflow.visible(false));
        })
        .unwrap();
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
    cx.run_until_parked();
    for selector in [
        "workflow-goal",
        "workflow-summary",
        "workflow-view-contract",
        "workflow-reject",
        "workflow-approve",
    ] {
        assert!(cx.debug_bounds(selector).is_some(), "{selector} is drawn");
    }
    assert!(
        cx.debug_bounds("workflow-contract").is_none(),
        "closed by default"
    );
    window
        .update(&mut cx, |view, _, cx| {
            view.workflow.viewing = true;
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("workflow-contract").is_some());
}

// ----- approval follow-ups ---------------------------------------------------

/// The approvable contract, rewritten by `author`.
fn approvable_by(author: &str) -> Snapshot {
    let mut snapshot = approvable();
    let contract = snapshot.contract.take().unwrap();
    snapshot.contract = Some(
        contract
            .revise(
                author,
                contract.body().clone(),
                contract.rules().to_vec(),
                None,
                9,
            )
            .unwrap(),
    );
    snapshot
}

fn show(window: &WindowHandle<Conversation>, snapshot: Snapshot, cx: &mut gpui::VisualTestContext) {
    window
        .update(cx, |view, _, cx| {
            view.workflow.loaded = true;
            view.workflow.snapshot = Some(snapshot);
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
}

#[gpui::test]
fn the_author_cannot_approve_so_the_button_is_off_with_the_reason_and_the_click_does_nothing(
    cx: &mut TestAppContext,
) {
    let window = conversation(cx);
    let approvals = watch::<WorkflowApprove>(&window, cx, |e| e.0.clone());
    cx.update(|cx| gate::set(CWD, Some(enabled_context()), cx));
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
    // The identity the button approves as is the identity that wrote this version.
    let snapshot = approvable_by(flow::USER);
    assert_eq!(snapshot.contract.as_ref().unwrap().author(), flow::USER);
    assert!(
        approval_barred(snapshot.contract.as_ref().unwrap(), flow::USER)
            .unwrap()
            .contains("cannot approve")
    );
    show(&window, snapshot, &mut cx);
    assert!(
        cx.debug_bounds("workflow-approve-reason").is_some(),
        "the reason is on the card"
    );
    let approve = cx
        .debug_bounds("workflow-approve")
        .expect("the button is drawn");
    cx.simulate_click(approve.center(), Default::default());
    cx.run_until_parked();
    assert!(
        approvals.borrow().is_empty(),
        "a barred approval is never sent"
    );
    // Someone else's version: no reason, and the same click approves.
    show(&window, approvable_by("design:1"), &mut cx);
    assert!(cx.debug_bounds("workflow-approve-reason").is_none());
    let approve = cx.debug_bounds("workflow-approve").unwrap();
    cx.simulate_click(approve.center(), Default::default());
    cx.run_until_parked();
    assert_eq!(approvals.borrow().len(), 1);
}

fn changed(approved_before: bool) -> Snapshot {
    let mut snapshot = approvable();
    snapshot.change = Some(flow::Change {
        from_version: 1,
        approved_before,
        sections: vec!["rules"],
        rules: vec![
            "  RULE0: keep".into(),
            "- RULE1: a".into(),
            "+ RULE1: b".into(),
        ],
    });
    snapshot
}

#[test]
fn approving_a_changed_version_says_again_and_a_first_version_just_approve() {
    assert_eq!(approve_label(Some(&changed(true))), "Approve again");
    assert_eq!(approve_label(Some(&changed(false))), "Approve");
    assert_eq!(approve_label(Some(&approvable())), "Approve");
}

#[gpui::test]
fn a_rule_change_shows_its_short_diff_only_behind_view_changes(cx: &mut TestAppContext) {
    let window = conversation(cx);
    cx.update(|cx| gate::set(CWD, Some(enabled_context()), cx));
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
    show(&window, changed(true), &mut cx);
    assert!(
        cx.debug_bounds("workflow-changed").is_some(),
        "the one-line summary stays"
    );
    assert!(cx.debug_bounds("workflow-view-changes").is_some());
    assert!(
        cx.debug_bounds("workflow-changes").is_none(),
        "closed by default"
    );
    let button = cx.debug_bounds("workflow-view-changes").unwrap();
    cx.simulate_click(button.center(), Default::default());
    cx.run_until_parked();
    let diff = cx
        .debug_bounds("workflow-changes")
        .expect("the diff opens in place");
    window
        .update(&mut cx, |view, _, _| {
            assert!(view.workflow.changes_open);
            // Folded or open, the card keeps its height bounded.
            assert!(diff.size.height < gpui::px(200.));
        })
        .unwrap();
    // A first version has nothing to compare with: no button.
    show(&window, approvable(), &mut cx);
    assert!(cx.debug_bounds("workflow-view-changes").is_none());
}

#[test]
fn the_changes_view_lists_only_added_and_removed_rule_lines() {
    let lines = changed_lines(&changed(true).change.unwrap());
    assert_eq!(
        lines,
        vec!["- RULE1: a".to_owned(), "+ RULE1: b".to_owned()]
    );
    let mut same = changed(true).change.unwrap();
    same.rules = vec!["  RULE0: keep".into()];
    assert!(
        changed_lines(&same).is_empty(),
        "context lines are not changes"
    );
}

#[gpui::test]
fn rejecting_sends_what_was_typed_as_the_reason_and_nothing_when_empty(cx: &mut TestAppContext) {
    let window = conversation(cx);
    let declines = watch::<WorkflowDecline>(&window, cx, |e| {
        format!(
            "{}|{}",
            e.hash.len() > 7,
            e.reason.clone().unwrap_or_default()
        )
    });
    cx.update(|cx| gate::set(CWD, Some(enabled_context()), cx));
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
    show(&window, approvable(), &mut cx);
    let reject = cx.debug_bounds("workflow-reject").unwrap();
    cx.simulate_click(reject.center(), Default::default());
    cx.run_until_parked();
    window
        .update(&mut cx, |view, _, cx| {
            view.input.update(cx, |input, cx| {
                input.set_text("  Too broad: drop XLSX ".into(), cx)
            });
            view.workflow.after = None;
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    let reject = cx.debug_bounds("workflow-reject").unwrap();
    cx.simulate_click(reject.center(), Default::default());
    cx.run_until_parked();
    assert_eq!(
        declines.borrow().as_slice(),
        [
            "true|".to_owned(),
            "true|  Too broad: drop XLSX ".to_owned()
        ]
    );
    window
        .update(&mut cx, |view, _, cx| {
            assert!(view.input.read(cx).content.is_empty(), "the note was taken");
        })
        .unwrap();
}

/// A run the user rejected, with the reason.
fn rejected(reason: Option<&str>) -> Snapshot {
    let store = store();
    let resolved = flow::resolved(&store, Path::new(CWD)).unwrap();
    let run = flow::start(&store, 1, CWD, "Export CSV", &resolved, 1).unwrap();
    let (contract, _) = flow::propose(&store, &resolved, &run, 1, &draft(), 2).unwrap();
    flow::review(
        &store,
        &resolved,
        &run,
        2,
        &ReviewDraft {
            hash: contract.hash().into(),
            decision: Decision::Pass,
            report: "ok".into(),
            back_translations: Vec::new(),
        },
        3,
    )
    .unwrap();
    flow::decline(
        &store,
        &resolved,
        &run,
        contract.hash(),
        flow::USER,
        reason,
        4,
    )
    .unwrap();
    flow::snapshot(&store, &run).unwrap()
}

#[gpui::test]
fn a_rejection_is_shown_with_its_reason_until_a_new_version_replaces_it(cx: &mut TestAppContext) {
    let window = conversation(cx);
    cx.update(|cx| gate::set(CWD, Some(enabled_context()), cx));
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
    let snapshot = rejected(Some("Too broad"));
    assert_eq!(stage(&snapshot, false, false), Stage::Declined);
    show(&window, snapshot, &mut cx);
    assert!(cx.debug_bounds("workflow-declined").is_some());
    assert!(cx.debug_bounds("workflow-declined-reason").is_some());
    assert!(
        cx.debug_bounds("workflow-approve").is_none(),
        "nothing to approve until a new version"
    );
    // Without a reason the strip still says it, and asks what to change.
    let snapshot = rejected(None);
    assert!(snapshot.declined.as_ref().unwrap().reason.is_none());
    show(&window, snapshot, &mut cx);
    assert!(cx.debug_bounds("workflow-declined").is_some());
}

// ----- the design role ------------------------------------------------------------

#[gpui::test]
fn the_design_turn_stays_in_the_lead_chat_when_the_role_is_its_harness(cx: &mut TestAppContext) {
    let window = conversation(cx);
    let starts = watch::<WorkflowStart>(&window, cx, |e| format!("{}|{}", e.0, e.1.is_some()));
    cx.update(|cx| gate::set(CWD, Some(enabled_context()), cx));
    window
        .update(cx, |view, _, cx| {
            view.workflow.loaded = true;
            view.input
                .update(cx, |input, cx| input.set_text("Export CSV".into(), cx));
            view.send(cx);
            assert_eq!(view.workflow.turn, Some(Turn::Design));
            assert!(view.busy && !view.workflow.designer_pending);
        })
        .unwrap();
    assert_eq!(starts.borrow().as_slice(), ["Export CSV|false".to_owned()]);
}

#[gpui::test]
fn another_harness_for_the_role_runs_the_design_in_its_own_chat_not_in_the_lead(
    cx: &mut TestAppContext,
) {
    let window = conversation(cx);
    let turns = Rc::new(RefCell::new(Vec::new()));
    {
        let turns = turns.clone();
        let view = window.root(cx).unwrap();
        cx.update(|cx| {
            cx.subscribe(&view, move |_, e: &WorkflowStart, _| {
                turns.borrow_mut().push(e.1.clone())
            })
            .detach()
        });
    }
    // The defaults: Claude Code, while this chat runs another harness.
    cx.update(|cx| gate::set(CWD, Some(context_with_roles(None)), cx));
    window
        .update(cx, |view, _, cx| {
            view.workflow.loaded = true;
            view.input
                .update(cx, |input, cx| input.set_text("Export CSV".into(), cx));
            view.send(cx);
            // This chat starts no provider turn and keeps what the user typed.
            assert!(!view.busy, "the lead's provider is not asked");
            assert!(view.workflow.turn.is_none() && view.workflow.prepared.is_none());
            assert!(view.workflow.designer_pending);
            assert!(view.summary.has_messages);
            let rows = view.transcript.read(cx).source_rows();
            assert_eq!(
                rows.iter()
                    .filter(|r| r.is_prompt())
                    .map(|r| r.text.as_str())
                    .collect::<Vec<_>>(),
                ["Export CSV"]
            );
            // The strip says the contract is being prepared.
            assert_eq!(stage(&asking(), view.designing(), false), Stage::Drafting);
        })
        .unwrap();
    let turns = turns.borrow();
    let turn = turns[0]
        .as_ref()
        .expect("the design turn rides with the start");
    assert_eq!(turn.assignment.harness, "claude");
    assert_eq!(
        (turn.role, turn.key.as_str()),
        (Role::Clarify, "design:start")
    );
    assert!(turn.prepared.contains("Export CSV") && turn.prepared.contains(flow::CONTRACT_TAG));
}

#[gpui::test]
fn a_role_that_names_another_model_also_gets_its_own_chat(cx: &mut TestAppContext) {
    let window = conversation(cx);
    let designs = watch::<WorkflowDesign>(&window, cx, |e| {
        format!("{}|{:?}", e.0.key, e.0.assignment.model)
    });
    let mut context = enabled_context();
    context.resolved = {
        let mut global = Global::default();
        global.shared.enabled = Setting::Value(true);
        global.shared.roles.design = Setting::Value(RoleAssignment {
            harness: "fixture".into(),
            model: Some("other-model".into()),
        });
        traziel_core::workflow::settings::resolve_all(&global, None)
    };
    cx.update(|cx| gate::set(CWD, Some(context), cx));
    window
        .update(cx, |view, _, cx| {
            view.workflow.loaded = true;
            view.workflow.snapshot = Some(approvable());
            // A change request is the design role's turn: the model differs from this chat's.
            view.input.update(cx, |input, cx| {
                input.set_text("Also log every export".into(), cx)
            });
            view.send(cx);
            assert!(!view.busy && view.workflow.designer_pending);
        })
        .unwrap();
    assert_eq!(designs.borrow().len(), 1);
    assert!(designs.borrow()[0].starts_with("design:"));
    assert!(designs.borrow()[0].ends_with("Some(\"other-model\")"));
}
