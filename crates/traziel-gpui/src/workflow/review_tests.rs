//! Review and delivery: what the view shows from stored data, the two closes
//! that must fail (a mandatory check still pending, an approval for an older
//! version) with their reasons on screen, the close that succeeds, publication
//! staying a separate act of the user, and the report read in one place.
// Test launchers live on the one test thread; they are never sent across threads.
#![allow(clippy::arc_with_non_send_sync)]
use super::*;
use crate::workflow::test_runs::{Finished, Launcher, TestRuns};
use crate::workflow_fixture::{root, seed, seed_review, seed_stale};
use gpui::{Modifiers, TestAppContext, VisualTestContext, WindowHandle};
use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
};
use traziel_core::{
    store::Store,
    workflow::{
        delivery,
        engine::{Config, Engine},
        grid::{Cancel, Event as GridEvent, Job},
        settings::TestCommand,
        store as wstore,
        ticket::Outcome,
    },
};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "traziel-review-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Rig {
    store: Database,
    window: WindowHandle<ReviewPanel>,
    run: String,
    project: PathBuf,
    data: PathBuf,
    _temp: Temp,
}

/// Quick commands standing in for the fixture's `node` and `rustc` ones, with
/// the same ids, so what a ticket checks does not depend on the machine.
fn quick_commands() -> Vec<TestCommand> {
    ["node-unit", "rust-unit"]
        .into_iter()
        .map(|id| TestCommand {
            id: id.into(),
            command: "true".into(),
            mandatory: true,
            inputs: vec![],
        })
        .collect()
}

fn rig(cx: &mut TestAppContext, formal: bool, launcher: Option<Launcher>) -> Rig {
    let temp = Temp::new();
    let data = temp.0.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let mut db = Store::open_shared(&data.join("traziel.db")).unwrap();
    seed(&data, &mut db).unwrap();
    let project = root(&data).join("alpha").canonicalize().unwrap();
    let cwd = project.to_string_lossy().to_string();
    let mut settings = wstore::project(&db, &project).unwrap();
    settings.test_commands = quick_commands();
    wstore::save_project(&db, &project, &settings).unwrap();
    let run = seed_review(&mut db, &project, &cwd, formal, &mut Vec::new()).unwrap();
    let data = db.data_dir().unwrap().to_path_buf();
    let store: Database = Arc::new(Mutex::new(db));
    let window = cx.update(|cx| {
        if let Some(launcher) = launcher {
            TestRuns::install(&store, launcher, cx);
        }
        let (store, project, run) = (store.clone(), cwd.clone(), run.clone());
        cx.open_window(Default::default(), |_, cx| {
            cx.new(|cx| ReviewPanel::new(store, project, run, cx))
        })
        .unwrap()
    });
    Rig {
        store,
        window,
        run,
        project,
        data,
        _temp: temp,
    }
}

fn visual(rig: &Rig, cx: &mut TestAppContext) -> VisualTestContext {
    let mut cx = VisualTestContext::from_window(rig.window.into(), cx);
    settle(&mut cx);
    cx
}
fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(30));
    }
    cx.run_until_parked();
}
fn click(selector: &'static str, cx: &mut VisualTestContext) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not on screen"));
    cx.simulate_click(bounds.center(), Modifiers::default());
    settle(cx);
}
fn has(selector: &'static str, cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds(selector).is_some()
}
fn notice(rig: &Rig, cx: &mut VisualTestContext) -> (Tone, String) {
    rig.window
        .update(cx, |panel, _, _| {
            let n = panel.notice().expect("a notice is shown");
            (n.tone, n.text.clone())
        })
        .unwrap()
}
fn open(rig: &Rig, section: Section, cx: &mut VisualTestContext) {
    rig.window
        .update(cx, |panel, _, cx| panel.open_section(section, cx))
        .unwrap();
    settle(cx);
}
fn review(rig: &Rig) -> delivery::Review {
    let store = rig.store.lock().unwrap();
    delivery::load(&store, &rig.data, &rig.run).unwrap()
}
fn engine<'a>(store: &'a Store, rig: &Rig) -> Engine<&'a Store> {
    let resolved = traziel_core::workflow::flow::resolved(store, &rig.project).unwrap();
    Engine::open(store, Config::from_resolved(&resolved), &rig.run).unwrap()
}
/// What the runner would record when the ticket's mandatory checks pass.
fn pass_checks(rig: &Rig, ticket: &str) {
    let store = rig.store.lock().unwrap();
    let mut e = engine(&store, rig);
    let checks: Vec<String> = e
        .state()
        .ticket(ticket)
        .unwrap()
        .spec
        .checks
        .iter()
        .filter(|c| c.mandatory)
        .map(|c| c.id.clone())
        .collect();
    for check in checks {
        e.record_check(
            &e.stamp(ticket, traziel_core::time::now_ms()).unwrap(),
            &check,
            Outcome::Pass,
            None,
            Some("evidence/test.log"),
            Some("ok"),
            traziel_core::time::now_ms(),
        )
        .unwrap();
    }
}

/// The `TRAZIEL_FIXTURE_STALE` run: one ticket whose only fault is an
/// approval for an older version.
fn stale_rig(cx: &mut TestAppContext) -> Rig {
    let temp = Temp::new();
    let data = temp.0.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let mut db = Store::open_shared(&data.join("traziel.db")).unwrap();
    let run = seed_stale(&mut db, &root(&data), &mut Vec::new()).unwrap();
    let project = root(&data).join("stale").canonicalize().unwrap();
    let cwd = project.to_string_lossy().to_string();
    let data = db.data_dir().unwrap().to_path_buf();
    let store: Database = Arc::new(Mutex::new(db));
    let window = cx.update(|cx| {
        let (store, run) = (store.clone(), run.clone());
        cx.open_window(Default::default(), |_, cx| {
            cx.new(|cx| ReviewPanel::new(store, cwd, run, cx))
        })
        .unwrap()
    });
    Rig {
        store,
        window,
        run,
        project,
        data,
        _temp: temp,
    }
}

#[gpui::test]
fn an_approval_for_an_older_version_is_refused_with_that_reason_for_the_ticket_and_the_run(
    cx: &mut TestAppContext,
) {
    let rig = stale_rig(cx);
    let mut cx = visual(&rig, cx);
    open(&rig, Section::Changes, &mut cx);
    // The ticket says what is wrong with it before anything is clicked...
    assert!(has("review-change-greet", &mut cx));
    assert!(has("review-close-greet", &mut cx), "the close is there");
    assert!(has("review-close", &mut cx), "and so is the run's");
    // ...with the reason on its card, so the disabled close does nothing.
    let why = close_blocker(&rig, "greet");
    assert!(why.contains("older version"), "{why}");
    click("review-close-greet", &mut cx);
    assert!(review(&rig).changes.iter().all(|c| c.closed_by.is_none()));
    // The run does not close either, and the reason is not hidden behind the
    // generic "tickets not done".
    click("review-close", &mut cx);
    let (tone, text) = notice(&rig, &mut cx);
    assert_eq!(tone, Tone::Bad);
    assert!(
        text.starts_with("Not closed:") && text.contains("older version"),
        "{text}"
    );
    let r = review(&rig);
    assert!(!r.accepted && !r.can_close());
    // Verifying the current version is what clears it.
    click("review-verify-greet", &mut cx);
    click("review-close-greet", &mut cx);
    let (tone, _) = notice(&rig, &mut cx);
    assert_eq!(tone, Tone::Good);
}

/// Why the card says the ticket cannot close.
fn close_blocker(rig: &Rig, ticket: &str) -> String {
    let r = review(rig);
    let change = r.changes.iter().find(|c| c.ticket == ticket).unwrap();
    change.close_blocker.clone().unwrap_or_default()
}

#[gpui::test]
fn what_decides_is_on_screen_before_anything_is_opened(cx: &mut TestAppContext) {
    let rig = rig(cx, false, None);
    let mut cx = visual(&rig, cx);
    assert!(has("review-panel", &mut cx));
    assert!(
        has("review-approval-scope", &mut cx),
        "what the approval covers"
    );
    assert!(has("review-next", &mut cx), "what it waits for");
    assert!(has("review-count-blockers", &mut cx));
    for section in [
        "review-section-requirements",
        "review-section-changes",
        "review-section-formal",
        "review-section-docs",
        "review-section-findings",
        "review-section-report",
        "review-section-publication",
    ] {
        assert!(has(section, &mut cx), "{section}");
    }
    // Details wait for a click; no second copy of the report or the list.
    assert!(!has("review-change-floor", &mut cx));
    assert!(!has("review-report-text", &mut cx));
    open(&rig, Section::Changes, &mut cx);
    assert!(has("review-change-floor", &mut cx));
    assert!(has("review-change-cap", &mut cx));
}

#[gpui::test]
fn both_closes_that_must_fail_say_why_then_the_valid_close_works_and_publishes_nothing(
    cx: &mut TestAppContext,
) {
    let rig = rig(cx, false, None);
    let mut cx = visual(&rig, cx);
    open(&rig, Section::Changes, &mut cx);

    // 1. A mandatory check is pending: the ticket does not close.
    let why = close_blocker(&rig, "floor");
    assert!(why.contains("still pending"), "{why}");
    // 2. The approval is for an older version of the ticket.
    let why = close_blocker(&rig, "cap");
    assert!(why.contains("older version"), "{why}");
    // Their closes are disabled.
    click("review-close-floor", &mut cx);
    click("review-close-cap", &mut cx);
    assert!(review(&rig).changes.iter().all(|c| c.closed_by.is_none()));
    // The run does not close either, and says so.
    click("review-close", &mut cx);
    assert!(has("review-notice", &mut cx));
    let (tone, text) = notice(&rig, &mut cx);
    assert_eq!(tone, Tone::Bad);
    assert!(text.contains("floor") && text.contains("cap"), "{text}");
    let r = review(&rig);
    assert!(!r.accepted && !r.can_close());
    assert!(
        r.blockers.iter().any(|b| b.contains("still pending")),
        "{:?}",
        r.blockers
    );
    assert!(
        r.blockers.iter().any(|b| b.contains("older version")),
        "{:?}",
        r.blockers
    );

    // The checks of `floor` pass; the user verifies the current `cap`.
    pass_checks(&rig, "floor");
    rig.window.update(&mut cx, |p, _, cx| p.reload(cx)).unwrap();
    settle(&mut cx);
    click("review-verify-cap", &mut cx);
    assert!(
        notice(&rig, &mut cx)
            .1
            .contains("You verified the current version of cap")
    );
    click("review-close-floor", &mut cx);
    assert_eq!(notice(&rig, &mut cx).1, "floor is closed.");
    click("review-close-cap", &mut cx);
    assert_eq!(notice(&rig, &mut cx).1, "cap is closed.");

    // Integration and the documents come before the end; the close names them.
    click("review-close", &mut cx);
    let text = notice(&rig, &mut cx).1;
    assert!(
        text.starts_with("Not closed: Final review pending")
            && text.contains("Documents not reconciled"),
        "{text}"
    );
    let r = review(&rig);
    assert!(
        r.blockers
            .iter()
            .any(|b| b.contains("Docs are not reconciled")),
        "{:?}",
        r.blockers
    );
    click("review-verify-integration", &mut cx);
    assert!(notice(&rig, &mut cx).1.contains("verified the integration"));
    click("review-close", &mut cx);
    assert!(
        notice(&rig, &mut cx).1 == "Not closed: Documents not reconciled",
        "{:?}",
        notice(&rig, &mut cx)
    );
    open(&rig, Section::Docs, &mut cx);
    click("review-docs-reconcile", &mut cx);
    click("review-close", &mut cx);
    let (tone, text) = notice(&rig, &mut cx);
    assert_eq!(tone, Tone::Good, "{text}");
    assert!(text.contains("Nothing was published"), "{text}");
    let r = review(&rig);
    assert!(r.accepted && r.delivered);

    // Closing authorized nothing; each action is the user's own click.
    assert!(r.publications.is_empty());
    assert!(PUBLISH_ACTIONS.iter().all(|a| !r.authorized(a)));
    open(&rig, Section::Publication, &mut cx);
    click("review-authorize-commit", &mut cx);
    let r = review(&rig);
    assert!(r.authorized("commit"));
    assert!(!r.authorized("push") && !r.authorized("pull request"));
}

#[gpui::test]
fn publishing_cannot_be_authorized_before_the_run_is_closed(cx: &mut TestAppContext) {
    let rig = rig(cx, false, None);
    let mut cx = visual(&rig, cx);
    open(&rig, Section::Publication, &mut cx);
    click("review-authorize-push", &mut cx);
    let r = review(&rig);
    assert!(r.publications.is_empty());
}

#[gpui::test]
fn the_report_is_read_in_the_view_and_matches_the_stored_data(cx: &mut TestAppContext) {
    let rig = rig(cx, false, None);
    let mut cx = visual(&rig, cx);
    open(&rig, Section::Report, &mut cx);
    assert!(has("review-report-text", &mut cx));
    let shown = rig
        .window
        .update(&mut cx, |p, _, _| p.report().map(str::to_owned))
        .unwrap()
        .expect("the report is generated from stored data");
    let stored = {
        let store = rig.store.lock().unwrap();
        let r = delivery::load(&store, &rig.data, &rig.run).unwrap();
        delivery::report_of(&store, &rig.data, &rig.run, &r).unwrap()
    };
    assert_eq!(shown, stored);
    assert!(shown.contains("floor") && shown.contains("cap"));
    assert!(shown.contains("Publication: not done"), "{shown}");
    assert!(shown.contains("older version"), "{shown}");
}

#[gpui::test]
fn a_formal_rule_whose_tool_is_missing_says_so_and_examples_are_not_proof(cx: &mut TestAppContext) {
    let rig = rig(cx, true, None);
    let mut cx = visual(&rig, cx);
    open(&rig, Section::Formal, &mut cx);
    assert!(has("review-formal-i1-examples", &mut cx));
    assert!(has("review-formal-i1-proof", &mut cx));
    let r = review(&rig);
    let proof = r.formal.iter().find(|f| f.rule == "i1-proof").unwrap();
    if proof.tool_available == Some(false) {
        assert_eq!(proof.result(), "Not verified");
        assert!(proof.problem().unwrap().contains("not installed"));
        assert!(!r.can_close());
    }
    // Nothing runs before the user allows the commands the cards show.
    assert!(r.formal.iter().all(|f| !f.allowed && f.verdict.is_none()));
    // Running the rules records what each tool said; nothing is assumed.
    click("review-formal-check", &mut cx);
    let r = review(&rig);
    assert!(r.formal.iter().all(|f| f.allowed));
    let examples = r.formal.iter().find(|f| f.rule == "i1-examples").unwrap();
    assert!(examples.verdict.is_some(), "the examples were run");
    let proof = r.formal.iter().find(|f| f.rule == "i1-proof").unwrap();
    assert!(
        !proof.satisfied(),
        "holding examples never stand for the proof: {:?}",
        proof.verdict
    );
}

#[gpui::test]
fn running_a_tickets_checks_asks_the_runner_for_its_mandatory_ones_only(cx: &mut TestAppContext) {
    let jobs: Rc<RefCell<Vec<Vec<Job>>>> = Rc::default();
    let seen = jobs.clone();
    let launcher: Launcher = Arc::new(move |_, _, asked, _, sink| {
        seen.borrow_mut().push(asked);
        sink(GridEvent::Idle);
        Cancel::default()
    });
    let rig = rig(cx, false, Some(launcher));
    let mut cx = visual(&rig, cx);
    open(&rig, Section::Changes, &mut cx);
    // The end of the automatic run is announced, so the gate can read it.
    let ended: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
    let heard = ended.clone();
    cx.update(|_, cx| {
        let runs = TestRuns::shared(&rig.store, cx);
        cx.subscribe(&runs, move |_, done: &Finished, _| {
            heard.borrow_mut().push(done.0.clone())
        })
        .detach();
    });
    click("review-run-floor", &mut cx);
    settle(&mut cx);
    assert_eq!(*ended.borrow(), [(rig.run.clone(), "floor".to_string())]);
    let asked = jobs.borrow();
    assert_eq!(asked.len(), 1, "one run for one ticket");
    let ids: Vec<&str> = asked[0].iter().map(|j| j.check.as_str()).collect();
    assert_eq!(ids, ["node-unit", "rust-unit"]);
}

#[gpui::test]
fn a_check_without_a_command_is_allowed_from_the_delivery_view(cx: &mut TestAppContext) {
    use traziel_core::workflow::{grid::Cancel, proof::Candidate};
    // Allowing a command runs it at once; here nothing really runs.
    let launcher: Launcher = Arc::new(|_, _, _, _, _| Cancel::default());
    let rig = rig(cx, false, Some(launcher));
    let mut cx = visual(&rig, cx);
    let missing = vec![Missing {
        check: "web-e2e".into(),
        asked: vec!["npm run test:e2e: the whole flow".into()],
        proposal: Some(Candidate {
            id: "web-e2e".into(),
            command: "npm run test:e2e".into(),
            source: "package.json".into(),
        }),
        offers: Vec::new(),
        requirements: vec!["R1".into(), "R2".into()],
        tickets: vec!["floor".into()],
    }];
    rig.window
        .update(&mut cx, |panel, _, cx| {
            let review = panel.review.as_mut().unwrap();
            review.standing.blocks = vec![Block {
                title: "2 requirements without a check to prove them".into(),
                lines: vec![],
                how: "Allow the commands".into(),
                act: Some(Act::SetUpChecks),
            }];
            review.missing = missing.clone();
            panel.offer_commands(&missing, cx);
            cx.notify();
        })
        .unwrap();
    settle(&mut cx);
    assert!(
        has("review-command-0", &mut cx),
        "the command to read and change"
    );
    // Nothing is allowed until the user says so.
    let commands = |rig: &Rig| {
        let store = rig.store.lock().unwrap();
        wstore::project(&store, &rig.project).unwrap().test_commands
    };
    assert_eq!(commands(&rig).len(), 2);
    click("review-allow-commands", &mut cx);
    let (tone, text) = notice(&rig, &mut cx);
    assert!(
        tone != Tone::Bad && text.contains("npm run test:e2e"),
        "{text}"
    );
    let saved = commands(&rig);
    assert!(
        saved
            .iter()
            .any(|c| c.id == "web-e2e" && c.command == "npm run test:e2e" && c.mandatory)
    );
}

#[gpui::test]
fn an_imported_run_only_acts_once_it_is_continued_here(cx: &mut TestAppContext) {
    let rig = rig(cx, false, None);
    let mut cx = visual(&rig, cx);
    {
        let store = rig.store.lock().unwrap();
        store
            .save_setting(
                &format!("{}{}", traziel_core::store::HELD_PREFIX, rig.run),
                "1",
            )
            .unwrap();
    }
    rig.window.update(&mut cx, |p, _, cx| p.reload(cx)).unwrap();
    settle(&mut cx);
    rig.window
        .update(&mut cx, |p, _, cx| p.close_run(cx))
        .unwrap();
    settle(&mut cx);
    assert_eq!(notice(&rig, &mut cx), (Tone::Bad, HELD.to_string()));
    click("review-take-over", &mut cx);
    assert!(!has("review-take-over", &mut cx));
}
