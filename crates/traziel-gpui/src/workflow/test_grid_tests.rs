//! The live test grid: tiles from what the runner reports, glyph and colour
//! per state, selection opening error and evidence, repeat, cancel, batching,
//! reduced motion and the state a restart finds.
// Test launchers live on the one test thread; they are never sent across threads.
#![allow(clippy::arc_with_non_send_sync)]
use super::{
    test_grid::{self, TestGrid, look},
    test_runs::{Key, Launcher, TestRuns, default_launcher},
};
use crate::runtime::Database;
use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext, WindowHandle};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};
use traziel_core::{
    store::Store,
    workflow::{
        checks::{self, Case, CaseState, CheckRun, Format, RunEvent, Scope, Selection},
        engine::{Config, Engine},
        grid::{Cancel, Event, Job, Recorded},
        settings::{Project, TestCommand},
        store as wstore,
        ticket::{CheckSpec, TicketSpec},
    },
};

/// A folder removed when the test ends.
struct Temp(PathBuf);
impl Temp {
    fn new(name: &str) -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "traziel-grid-{name}-{}-{}",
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

const RUN: &str = "run-grid";

struct Rig {
    store: Database,
    window: WindowHandle<TestGrid>,
    runs: Entity<TestRuns>,
    key: Key,
    data: PathBuf,
    dir: PathBuf,
    jobs: Rc<RefCell<Vec<Vec<Job>>>>,
    cancels: Rc<RefCell<Vec<Cancel>>>,
    _temp: Temp,
}

fn command(id: &str, cmd: &str, mandatory: bool) -> TestCommand {
    TestCommand {
        id: id.into(),
        command: cmd.into(),
        mandatory,
        inputs: vec!["fake.sh".into(), "fail".into()],
    }
}

const SCRIPT: &str = r#"
echo "running 3 tests"
echo 'test a::one ... ok'
if [ -f fail ]; then echo 'test a::two ... FAILED'; else echo 'test a::two ... ok'; fi
echo 'test a::three ... ignored'
if [ -f fail ]; then
  printf '\nfailures:\n\n---- a::two stdout ----\nboom from the switch\n\nfailures:\n    a::two\n\n'
  echo "test result: FAILED."
  exit 101
fi
echo "test result: ok."
"#;

fn rig_with(cx: &mut TestAppContext, launcher: Option<Launcher>) -> Rig {
    let temp = Temp::new("rig");
    let dir = temp.0.join("project");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("fake.sh"), SCRIPT).unwrap();
    let data = temp.0.join("data");
    let store = Store::open(Path::new(":memory:")).unwrap();
    wstore::save_project(
        &store,
        &dir,
        &Project {
            test_commands: vec![
                command("unit", "sh fake.sh", true),
                command("lint", "echo fine", false),
            ],
            ..Project::default()
        },
    )
    .unwrap();
    let cwd = dir.to_string_lossy().to_string();
    let mut engine = Engine::start(&store, Config::default(), RUN, "request-1", &cwd, 1).unwrap();
    engine
        .create_ticket(
            TicketSpec {
                id: "a".into(),
                title: "Ticket a".into(),
                body: "Do it".into(),
                scope: vec!["src".into()],
                depends_on: vec![],
                requirements: vec![],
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
            },
            2,
        )
        .unwrap();
    drop(engine);
    let store: Database = Arc::new(Mutex::new(store));
    let jobs: Rc<RefCell<Vec<Vec<Job>>>> = Rc::default();
    let cancels: Rc<RefCell<Vec<Cancel>>> = Rc::default();
    let launcher = launcher.unwrap_or_else(|| {
        let (jobs, cancels) = (jobs.clone(), cancels.clone());
        Arc::new(move |_, _, asked, _, _| {
            jobs.borrow_mut().push(asked);
            let cancel = Cancel::default();
            cancels.borrow_mut().push(cancel.clone());
            cancel
        })
    });
    let key: Key = (RUN.into(), "a".into());
    let runs =
        cx.update(|cx| cx.new(|cx| TestRuns::new(store.clone(), data.clone(), launcher, cx)));
    let window = cx.update(|cx| {
        crate::input::bind(cx);
        let (runs, key) = (runs.clone(), key.clone());
        cx.open_window(Default::default(), |_, cx| {
            cx.new(|cx| TestGrid::new(runs, key, cx))
        })
        .unwrap()
    });
    cx.run_until_parked();
    Rig {
        store,
        window,
        runs,
        key,
        data,
        dir,
        jobs,
        cancels,
        _temp: temp,
    }
}

fn rig(cx: &mut TestAppContext) -> Rig {
    rig_with(cx, None)
}

fn case(name: &str, state: CaseState) -> Case {
    Case {
        name: name.into(),
        group: false,
        label: name.into(),
        state,
        reused: false,
        duration_ms: None,
        failure: None,
        evidence: None,
    }
}
fn group(check: &str, state: CaseState) -> Case {
    Case {
        name: format!("{check} (whole command)"),
        group: true,
        label: format!("{check} \u{b7} whole command, no per-test output (3 checked)"),
        ..case("", state)
    }
}
fn on(check: &str, case: Case) -> Event {
    Event::Run(RunEvent::Case {
        check: check.into(),
        case,
    })
}
fn started(check: &str, attempt: u32) -> Event {
    Event::Run(RunEvent::Started {
        check: check.into(),
        attempt,
        evidence: PathBuf::from("/e.log"),
        scope: Scope::All,
    })
}
fn finished(check: &str, state: CaseState, cases: Vec<Case>, mandatory: bool) -> Event {
    Event::Run(RunEvent::Finished(Box::new(CheckRun {
        check: check.into(),
        ticket: String::new(),
        reused_from: None,
        command: "x".into(),
        executed: "x".into(),
        cwd: PathBuf::new(),
        mandatory,
        fingerprint: String::new(),
        format: Format::Libtest,
        attempt: 1,
        scope: Scope::All,
        state,
        reused: false,
        ended: Default::default(),
        exit_code: None,
        incomplete: None,
        started_at: 0,
        finished_at: 0,
        duration_ms: 5,
        cases,
        evidence: PathBuf::from("/e.log"),
        note: None,
    })))
}

/// What the runner would push, then one frame later: shown.
fn feed(rig: &Rig, events: Vec<Event>, cx: &mut VisualTestContext) {
    rig.runs.update(cx, |runs, _| runs.push(&rig.key, events));
    settle(cx);
}
fn settle(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(20));
    cx.run_until_parked();
}
fn visual(rig: &Rig, cx: &mut TestAppContext) -> VisualTestContext {
    let cx = VisualTestContext::from_window(rig.window.into(), cx);
    cx.run_until_parked();
    cx
}
fn click(selector: &'static str, cx: &mut VisualTestContext) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not on screen"));
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}
fn has(selector: &'static str, cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds(selector).is_some()
}
fn selector(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

fn failing_run(rig: &Rig, cx: &mut VisualTestContext) {
    let mut bad = case("a::two", CaseState::Fail);
    bad.failure = Some("boom from the switch\nsecond line".into());
    bad.evidence = Some(rig.dir.join("evidence.log"));
    std::fs::write(
        rig.dir.join("evidence.log"),
        "# check: unit\ntest a::one ... ok\ntest a::two ... FAILED\n\nfailures:\n\n---- a::two stdout ----\nboom from the switch\nsecond line\n\nfailures:\n    a::two\n",
    )
    .unwrap();
    feed(
        rig,
        vec![
            started("unit", 1),
            on("unit", case("a::one", CaseState::Pass)),
            on("unit", bad.clone()),
            on("unit", case("a::three", CaseState::Skipped)),
            finished(
                "unit",
                CaseState::Fail,
                vec![
                    case("a::one", CaseState::Pass),
                    bad,
                    case("a::three", CaseState::Skipped),
                ],
                true,
            ),
        ],
        cx,
    );
}

// ----- tiles ------------------------------------------------------------------

#[gpui::test]
fn a_tile_per_identified_test_and_a_labelled_group_tile_when_only_totals(cx: &mut TestAppContext) {
    let rig = rig(cx);
    let mut cx = visual(&rig, cx);
    // Nothing has run: no tile is made up.
    assert!(!has("tile:unit:a::one", &mut cx));
    assert!(has("test-grid", &mut cx));
    feed(
        &rig,
        vec![
            started("unit", 1),
            on("unit", case("a::one", CaseState::Pass)),
            on("unit", case("a::two", CaseState::Running)),
            on("unit", case("a::three", CaseState::Waiting)),
            started("lint", 1),
            finished(
                "lint",
                CaseState::Pass,
                vec![group("lint", CaseState::Pass)],
                false,
            ),
        ],
        &mut cx,
    );
    for name in ["a::one", "a::two", "a::three"] {
        assert!(
            has(selector(format!("tile:unit:{name}")), &mut cx),
            "{name}"
        );
    }
    assert!(has("tile:lint:lint (whole command)", &mut cx));
    rig.runs.update(&mut cx, |runs, _| {
        let grid = runs.get(&rig.key).unwrap().grid.as_ref().unwrap();
        let unit = grid.row("unit").unwrap();
        assert_eq!(unit.cases.len(), 3);
        assert!(unit.cases.iter().all(|c| !c.group));
        let lint = grid.row("lint").unwrap();
        assert_eq!(lint.cases.len(), 1);
        assert!(lint.cases[0].group && lint.cases[0].label.contains("whole command"));
        let c = grid.counts();
        assert_eq!((c.total, c.finished, c.running, c.waiting), (4, 2, 1, 1));
    });
    // The header says the same, from the same data.
    assert!(has("grid-progress", &mut cx));
}

#[gpui::test]
fn every_state_has_its_own_glyph_word_and_colour_and_only_pass_is_green(_cx: &mut TestAppContext) {
    use CaseState::*;
    let all = [Waiting, Running, Pass, Fail, Blocked, Skipped, Cancelled];
    let looks: Vec<_> = all.iter().map(|s| look(*s)).collect();
    for (i, a) in looks.iter().enumerate() {
        for b in looks.iter().skip(i + 1) {
            assert_ne!(a.0, b.0, "glyphs differ");
            assert_ne!(a.1, b.1, "words differ");
        }
    }
    let green = look(Pass).2;
    for state in all.iter().filter(|s| **s != Pass) {
        let color = look(*state).2;
        assert!(
            (color.h - green.h).abs() > 0.06 || color.a < 0.9 && state != &Running,
            "{state:?} must not read as green"
        );
    }
    // Colour is never the only signal: every state has text.
    assert!(looks.iter().all(|l| !l.0.is_empty() && !l.1.is_empty()));
}

// ----- selection, evidence, repeat, cancel ---------------------------------------

#[gpui::test]
fn selecting_a_tile_opens_the_error_and_its_evidence(cx: &mut TestAppContext) {
    let rig = rig(cx);
    let mut cx = visual(&rig, cx);
    // Nothing selected and nothing failing: a line of help, no empty box.
    assert!(has("test-grid-hint", &mut cx) && !has("test-grid-detail", &mut cx));
    assert!(!has("test-grid-error", &mut cx));
    failing_run(&rig, &mut cx);
    // The mandatory failure is pinned, and its error is open without a click.
    assert!(has("pin:unit:a::two", &mut cx));
    assert!(has("test-grid-error", &mut cx));
    let before = cx.debug_bounds("test-grid-detail").unwrap();
    let selected =
        |cx: &mut VisualTestContext| rig.window.update(cx, |g, _, _| g.selected_name()).unwrap();
    assert_eq!(selected(&mut cx).as_deref(), Some("a::two"));
    // Choosing another test shows that one; choosing the failure again, its error.
    click("tile:unit:a::one", &mut cx);
    assert_eq!(selected(&mut cx).as_deref(), Some("a::one"));
    assert!(
        !has("test-grid-error", &mut cx),
        "a passing test has no error"
    );
    assert!(has("test-grid-evidence-path", &mut cx));
    click("tile:unit:a::two", &mut cx);
    assert!(has("test-grid-error", &mut cx));
    assert!(has("test-grid-evidence-path", &mut cx));
    // The slot was reserved: opening a test moves nothing.
    let after = cx.debug_bounds("test-grid-detail").unwrap();
    assert_eq!((after.size, after.origin), (before.size, before.origin));
    cx.run_until_parked();
    rig.window
        .update(&mut cx, |grid, _, _| {
            let text = grid.excerpt_text().expect("the evidence was read");
            assert!(text.contains("---- a::two stdout ----"), "{text}");
            assert!(text.contains("boom from the switch"), "{text}");
        })
        .unwrap();
}

#[gpui::test]
fn the_keyboard_moves_between_tiles_and_enter_opens_one(cx: &mut TestAppContext) {
    let rig = rig(cx);
    let mut cx = visual(&rig, cx);
    failing_run(&rig, &mut cx);
    rig.window
        .update(&mut cx, |grid, window, cx| {
            window.focus(&gpui::Focusable::focus_handle(grid, cx), cx)
        })
        .unwrap();
    cx.run_until_parked();
    // The cursor starts on the first failure; it can go back and forth.
    let at = |cx: &mut VisualTestContext| rig.window.update(cx, |g, _, _| g.cursor_name()).unwrap();
    let open =
        |cx: &mut VisualTestContext| rig.window.update(cx, |g, _, _| g.selected_name()).unwrap();
    assert_eq!(at(&mut cx).as_deref(), Some("a::two"));
    cx.simulate_keystrokes("left");
    assert_eq!(at(&mut cx).as_deref(), Some("a::one"));
    cx.simulate_keystrokes("right right");
    assert_eq!(at(&mut cx).as_deref(), Some("a::three"));
    assert_eq!(
        open(&mut cx).as_deref(),
        Some("a::two"),
        "moving does not open"
    );
    cx.simulate_keystrokes("left left enter");
    assert_eq!(open(&mut cx).as_deref(), Some("a::one"), "Enter opens it");
    // r repeats the open test.
    cx.simulate_keystrokes("r");
    assert_eq!(
        rig.jobs.borrow().last().unwrap(),
        &vec![Job {
            check: "unit".into(),
            selection: Selection::Case("a::one".into()),
            force: true
        }]
    );
}

#[gpui::test]
fn open_evidence_hands_the_file_to_the_system_and_repeat_asks_for_one_test(
    cx: &mut TestAppContext,
) {
    let rig = rig(cx);
    let mut cx = visual(&rig, cx);
    failing_run(&rig, &mut cx);
    let opened: Rc<RefCell<Vec<PathBuf>>> = Rc::default();
    let seen = opened.clone();
    let view = rig.window.root(&mut cx).unwrap();
    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &test_grid::Event, _| {
            let test_grid::Event::OpenFile(path) = event else {
                return;
            };
            seen.borrow_mut().push(path.clone());
        })
        .detach()
    });
    click("tile:unit:a::two", &mut cx);
    click("test-grid-open-evidence", &mut cx);
    assert_eq!(*opened.borrow(), [rig.dir.join("evidence.log")]);
    click("test-grid-repeat", &mut cx);
    let jobs = rig.jobs.borrow();
    assert_eq!(jobs.len(), 1);
    assert_eq!(
        jobs[0],
        vec![Job {
            check: "unit".into(),
            selection: Selection::Case("a::two".into()),
            force: true
        }],
        "one test, not the whole check"
    );
}

#[gpui::test]
fn repeating_a_group_tile_asks_for_the_group_and_says_so(cx: &mut TestAppContext) {
    let rig = rig(cx);
    let mut cx = visual(&rig, cx);
    let mut g = group("lint", CaseState::Fail);
    g.failure = Some("The command exited with status 3.".into());
    g.evidence = Some(rig.dir.join("lint.log"));
    std::fs::write(rig.dir.join("lint.log"), "stderr| nope\n").unwrap();
    feed(
        &rig,
        vec![finished("lint", CaseState::Fail, vec![g], false)],
        &mut cx,
    );
    click("tile:lint:lint (whole command)", &mut cx);
    rig.window
        .update(&mut cx, |grid, _, cx| {
            assert_eq!(grid.repeat_label(cx), Some("Repeat group"))
        })
        .unwrap();
    click("test-grid-repeat", &mut cx);
    let jobs = rig.jobs.borrow();
    assert_eq!(
        jobs[0][0].selection,
        Selection::Case("lint (whole command)".into())
    );
}

#[gpui::test]
fn cancelling_stops_the_run_and_the_grid_says_so(cx: &mut TestAppContext) {
    let rig = rig(cx);
    let mut cx = visual(&rig, cx);
    click("test-grid-run", &mut cx);
    assert_eq!(rig.jobs.borrow().len(), 1);
    let ids: Vec<_> = rig.jobs.borrow()[0]
        .iter()
        .map(|j| j.check.clone())
        .collect();
    assert_eq!(ids, ["unit", "lint"], "every configured check, in order");
    // While queued the grid offers Cancel, not a second run.
    assert!(has("test-grid-cancel", &mut cx));
    assert!(!has("test-grid-run", &mut cx));
    assert!(has("check-status:unit", &mut cx));
    click("test-grid-cancel", &mut cx);
    assert!(rig.cancels.borrow()[0].is_cancelled());
    // The runner reports what its cancel did.
    feed(
        &rig,
        vec![
            started("unit", 1),
            on("unit", case("a::one", CaseState::Pass)),
            on("unit", case("a::two", CaseState::Cancelled)),
            finished(
                "unit",
                CaseState::Cancelled,
                vec![
                    case("a::one", CaseState::Pass),
                    case("a::two", CaseState::Cancelled),
                ],
                true,
            ),
            Event::Recorded("unit".into(), Recorded::NotAResult),
            Event::Dropped("lint".into()),
            Event::Idle,
        ],
        &mut cx,
    );
    rig.runs.update(&mut cx, |runs, _| {
        let ticket = runs.get(&rig.key).unwrap();
        assert!(!ticket.busy());
        assert!(ticket.cancelled);
        let c = ticket.grid.as_ref().unwrap().counts();
        assert_eq!((c.pass, c.cancelled), (1, 1));
    });
    assert!(has("grid-cancelled", &mut cx));
    assert!(has("test-grid-run", &mut cx), "it can be run again");
}

#[gpui::test]
fn a_second_run_is_not_started_while_one_is_in_flight(cx: &mut TestAppContext) {
    let rig = rig(cx);
    let mut cx = visual(&rig, cx);
    click("test-grid-run", &mut cx);
    rig.runs.update(&mut cx, |runs, cx| {
        runs.run_all(&rig.key, false, cx);
        runs.run_check(&rig.key, "unit", true, cx);
    });
    assert_eq!(rig.jobs.borrow().len(), 1);
}

/// F2: asking for a run does not read the store on the UI thread: the queue
/// shows at once and the runner starts when the ticket's current version has
/// been read in the background.
#[gpui::test]
fn the_runner_starts_after_the_ticket_is_read_off_the_ui_thread(cx: &mut TestAppContext) {
    let rig = rig(cx);
    let mut cx = visual(&rig, cx);
    rig.runs
        .update(&mut cx, |runs, cx| runs.run_all(&rig.key, false, cx));
    assert!(
        rig.jobs.borrow().is_empty(),
        "nothing was handed to the runner inside the call: the store is read elsewhere"
    );
    rig.runs.update(&mut cx, |runs, _| {
        let ticket = runs.get(&rig.key).unwrap();
        assert!(ticket.busy(), "the checks show as queued at once");
        assert!(!runs.running(&rig.key));
    });
    cx.run_until_parked();
    assert_eq!(rig.jobs.borrow().len(), 1, "then they start, once");
    // Same behavior as before for a second request while one is in flight.
    rig.runs.update(&mut cx, |runs, cx| {
        runs.run_check(&rig.key, "unit", true, cx)
    });
    cx.run_until_parked();
    assert_eq!(rig.jobs.borrow().len(), 1);
}

/// F2: a run cancelled while the ticket is still being read never starts.
#[gpui::test]
fn a_cancel_before_the_runner_starts_starts_nothing(cx: &mut TestAppContext) {
    let rig = rig(cx);
    let mut cx = visual(&rig, cx);
    rig.runs.update(&mut cx, |runs, cx| {
        runs.run_all(&rig.key, false, cx);
        runs.cancel(&rig.key, cx);
    });
    cx.run_until_parked();
    assert!(rig.jobs.borrow().is_empty());
    rig.runs.update(&mut cx, |runs, _| {
        let ticket = runs.get(&rig.key).unwrap();
        assert!(!ticket.busy(), "the queue was dropped");
        assert!(ticket.cancelled);
    });
    // It can be asked for again.
    rig.runs
        .update(&mut cx, |runs, cx| runs.run_all(&rig.key, false, cx));
    cx.run_until_parked();
    assert_eq!(rig.jobs.borrow().len(), 1);
}

// ----- header, pinned failures, reuse ----------------------------------------------

#[gpui::test]
fn the_header_counts_real_progress_reuse_and_failures_and_pins_mandatory_failures(
    cx: &mut TestAppContext,
) {
    let rig = rig(cx);
    let mut cx = visual(&rig, cx);
    let mut reused = case("l::one", CaseState::Pass);
    reused.reused = true;
    failing_run(&rig, &mut cx);
    feed(
        &rig,
        vec![
            on("lint", reused),
            on("lint", case("l::two", CaseState::Fail)),
        ],
        &mut cx,
    );
    rig.runs.update(&mut cx, |runs, _| {
        let c = runs.get(&rig.key).unwrap().grid.as_ref().unwrap().counts();
        assert_eq!((c.total, c.finished, c.reused, c.fail), (5, 5, 1, 2));
    });
    assert!(has("grid-progress", &mut cx));
    assert!(has("grid-reused", &mut cx));
    assert!(has("grid-failed", &mut cx));
    // The optional check's failure is counted but not pinned as mandatory.
    assert!(has("pin:unit:a::two", &mut cx));
    assert!(!has("pin:lint:l::two", &mut cx));
    // A reused tile says so when opened.
    click("tile:lint:l::one", &mut cx);
    assert!(has("test-grid-reused-note", &mut cx));
}

#[gpui::test]
fn tiles_keep_their_place_and_size_when_results_arrive(cx: &mut TestAppContext) {
    let rig = rig(cx);
    let mut cx = visual(&rig, cx);
    feed(
        &rig,
        vec![
            started("unit", 1),
            on("unit", case("a::one", CaseState::Waiting)),
            on("unit", case("a::two", CaseState::Waiting)),
            on("unit", case("a::three", CaseState::Waiting)),
        ],
        &mut cx,
    );
    let place = |cx: &mut VisualTestContext, n: &str| {
        cx.debug_bounds(selector(format!("tile:unit:{n}"))).unwrap()
    };
    let before: Vec<_> = ["a::one", "a::two", "a::three"]
        .iter()
        .map(|n| place(&mut cx, n))
        .collect();
    feed(
        &rig,
        vec![
            on("unit", case("a::one", CaseState::Running)),
            on("unit", case("a::one", CaseState::Pass)),
            on("unit", case("a::two", CaseState::Fail)),
        ],
        &mut cx,
    );
    let after: Vec<_> = ["a::one", "a::two", "a::three"]
        .iter()
        .map(|n| place(&mut cx, n))
        .collect();
    // The failure adds a pinned row above the tiles: sizes and order stay.
    for (b, a) in before.iter().zip(&after) {
        assert_eq!(b.size, a.size);
    }
    assert!(after[0].origin.x < after[1].origin.x && after[1].origin.x < after[2].origin.x);
    assert_eq!(after[0].origin.y, after[1].origin.y);
}

// ----- batching and motion ------------------------------------------------------------

#[gpui::test]
fn hundreds_of_results_in_a_frame_cost_one_update(cx: &mut TestAppContext) {
    let rig = rig(cx);
    let mut cx = visual(&rig, cx);
    let notified = Rc::new(Cell::new(0u32));
    let count = notified.clone();
    let view = rig.window.root(&mut cx).unwrap();
    cx.update(|_, cx| {
        cx.observe(&view, move |_, _| count.set(count.get() + 1))
            .detach();
    });
    let before = rig.runs.read_with(&cx, |runs, _| runs.updates);
    let mut events = vec![started("unit", 1)];
    for i in 0..500 {
        events.push(on("unit", case(&format!("t{i}"), CaseState::Waiting)));
    }
    for i in 0..500 {
        events.push(on("unit", case(&format!("t{i}"), CaseState::Running)));
        events.push(on("unit", case(&format!("t{i}"), CaseState::Pass)));
    }
    assert_eq!(events.len(), 1501);
    // Pushed from a runner one at a time, as it would be.
    for event in events {
        rig.runs
            .update(&mut cx, |runs, _| runs.push(&rig.key, [event]));
    }
    settle(&mut cx);
    let updates = rig.runs.read_with(&cx, |runs, _| runs.updates) - before;
    assert_eq!(updates, 1, "1501 events, one apply");
    assert!(
        notified.get() <= 2,
        "{} renders for 1501 events",
        notified.get()
    );
    rig.runs.update(&mut cx, |runs, _| {
        let c = runs.get(&rig.key).unwrap().grid.as_ref().unwrap().counts();
        assert_eq!((c.total, c.pass), (500, 500));
    });
    assert!(has("tile:unit:t0", &mut cx) && has("tile:unit:t499", &mut cx));
}

#[gpui::test]
fn running_tiles_never_pulse_and_reduced_motion_removes_the_only_spinner(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_reduce_motion(true));
    let rig = rig(cx);
    let mut cx = visual(&rig, cx);
    click("test-grid-run", &mut cx);
    feed(
        &rig,
        vec![
            started("unit", 1),
            on("unit", case("a::one", CaseState::Running)),
        ],
        &mut cx,
    );
    assert!(has("tile:unit:a::one", &mut cx));
    assert!(
        !has("test-grid-spinner", &mut cx),
        "no loop with reduced motion"
    );
    assert!(
        has("test-grid-running-still", &mut cx),
        "a still mark says it runs"
    );
    assert!(
        !cx.update(|_, cx| crate::pulse::running(cx)),
        "nothing asked the shared clock for frames"
    );
}

#[gpui::test]
fn without_reduced_motion_one_spinner_in_the_header_shows_a_run_in_flight(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_reduce_motion(false));
    let rig = rig(cx);
    let mut cx = visual(&rig, cx);
    assert!(!has("test-grid-spinner", &mut cx), "idle: nothing moves");
    click("test-grid-run", &mut cx);
    feed(
        &rig,
        vec![
            started("unit", 1),
            on("unit", case("a::one", CaseState::Running)),
        ],
        &mut cx,
    );
    assert!(has("test-grid-spinner", &mut cx));
    feed(
        &rig,
        vec![
            finished(
                "unit",
                CaseState::Pass,
                vec![case("a::one", CaseState::Pass)],
                true,
            ),
            Event::Dropped("lint".into()),
            Event::Idle,
        ],
        &mut cx,
    );
    assert!(
        !has("test-grid-spinner", &mut cx),
        "stops when the run ends"
    );
}

// ----- what a restart finds, and the real runner -----------------------------------------

fn run_real(rig: &Rig, check: &TestCommand, selection: Selection) -> CheckRun {
    checks::run(
        &rig.data,
        checks::Request {
            run: RUN.into(),
            ticket: "a".into(),
            fingerprint: checks::input_fingerprint(&rig.dir, check),
            check: check.clone(),
            cwd: rig.dir.clone(),
            selection,
            timeout: Some(Duration::from_secs(60)),
            force: false,
        },
        |_| {},
    )
}

#[gpui::test]
fn a_restart_shows_the_last_real_results_from_the_registry(cx: &mut TestAppContext) {
    // First run: a failure, recorded by the real runner in the data folder.
    let first = rig(cx);
    std::fs::write(first.dir.join("fail"), "").unwrap();
    let unit = command("unit", "sh fake.sh", true);
    assert_eq!(
        run_real(&first, &unit, Selection::All).state,
        CaseState::Fail
    );
    // A new app: new entities over the same database and data folder.
    let launcher: Launcher = Arc::new(|_, _, _, _, _| panic!("a restart runs nothing"));
    let runs = cx.update(|cx| {
        cx.new(|cx| TestRuns::new(first.store.clone(), first.data.clone(), launcher, cx))
    });
    let window = cx.update(|cx| {
        let (runs, key) = (runs.clone(), first.key.clone());
        cx.open_window(Default::default(), |_, cx| {
            cx.new(|cx| TestGrid::new(runs, key, cx))
        })
        .unwrap()
    });
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    settle(&mut cx);
    assert!(has("tile:unit:a::two", &mut cx));
    assert!(
        has("pin:unit:a::two", &mut cx),
        "the mandatory failure is pinned"
    );
    runs.update(&mut cx, |runs, _| {
        let row = runs
            .get(&first.key)
            .unwrap()
            .grid
            .as_ref()
            .unwrap()
            .row("unit")
            .unwrap()
            .clone();
        assert_eq!(row.state, Some(CaseState::Fail));
        assert_eq!(row.attempt, 1);
        assert_eq!(row.case("a::one").unwrap().state, CaseState::Pass);
        assert_eq!(row.case("a::two").unwrap().state, CaseState::Fail);
        assert_eq!(row.case("a::three").unwrap().state, CaseState::Skipped);
    });
    // Its evidence is still readable.
    click("tile:unit:a::two", &mut cx);
    settle(&mut cx);
    window
        .update(&mut cx, |grid, _, _| {
            assert!(
                grid.excerpt_text()
                    .unwrap()
                    .contains("boom from the switch")
            );
        })
        .unwrap();
}

#[gpui::test]
fn the_real_runner_through_the_grid_fails_then_repeats_only_the_fixed_test(
    cx: &mut TestAppContext,
) {
    let rig = rig_with(cx, Some(default_launcher()));
    let mut cx = visual(&rig, cx);
    cx.executor().allow_parking();
    let wait = |cx: &mut VisualTestContext| {
        for _ in 0..1500 {
            settle(cx);
            if !rig
                .runs
                .read_with(cx, |r, _| r.get(&rig.key).unwrap().busy())
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the run did not end");
    };
    std::fs::write(rig.dir.join("fail"), "").unwrap();
    click("test-grid-run", &mut cx);
    wait(&mut cx);
    assert!(has("pin:unit:a::two", &mut cx));
    assert!(has("tile:lint:lint (whole command)", &mut cx));
    click("tile:unit:a::two", &mut cx);
    settle(&mut cx);
    rig.window
        .update(&mut cx, |grid, _, _| {
            assert!(
                grid.excerpt_text()
                    .unwrap()
                    .contains("boom from the switch")
            );
        })
        .unwrap();
    // Fix it and repeat that one test.
    std::fs::remove_file(rig.dir.join("fail")).unwrap();
    click("test-grid-repeat", &mut cx);
    wait(&mut cx);
    rig.runs.update(&mut cx, |runs, _| {
        let ticket = runs.get(&rig.key).unwrap();
        let grid = ticket.grid.as_ref().unwrap();
        let unit = grid.row("unit").unwrap();
        assert_eq!(unit.case("a::two").unwrap().state, CaseState::Pass);
        assert_eq!(
            unit.cases.iter().filter(|c| !c.group).count(),
            3,
            "the other tiles stay"
        );
        assert_eq!(unit.scope, Some(Scope::Case("a::two".into())));
        // `fail` is a declared input and it changed: the repeat is diagnostic.
        // The test passes, the check is not validated, and the row says why.
        assert_eq!(unit.state, Some(CaseState::Blocked));
        assert!(
            unit.detail
                .as_deref()
                .is_some_and(|d| d.contains("run the whole check")),
            "{:?}",
            unit.detail
        );
        assert_eq!(grid.mandatory_failures().len(), 1);
        // The ticket was never handed in, and the grid says it kept the result only.
        assert_eq!(ticket.recorded["unit"], Recorded::NotSubmitted);
    });
    assert!(
        !has("pin:unit:a::two", &mut cx),
        "the failure of the repeated test is no longer pinned"
    );
    assert!(
        has("pin:unit:unit (partial repeat)", &mut cx),
        "what is still not validated stays in view"
    );
    // The whole check on the new inputs is what validates it.
    click("test-grid-run", &mut cx);
    wait(&mut cx);
    rig.runs.update(&mut cx, |runs, _| {
        let grid = runs.get(&rig.key).unwrap().grid.as_ref().unwrap();
        assert_eq!(grid.row("unit").unwrap().state, Some(CaseState::Pass));
        assert!(grid.mandatory_failures().is_empty());
    });
    assert!(!has("pin:unit:unit (partial repeat)", &mut cx));
    let registry = checks::load_registry(&rig.data, RUN).unwrap();
    assert_eq!(registry.history.len(), 5);
    assert_eq!(registry.history[0].failed, ["a::two"]);
}

#[gpui::test]
fn a_ticket_on_the_board_shows_its_tests_and_the_t_key_enters_them(cx: &mut TestAppContext) {
    use traziel_core::workflow::board::Simulated;
    let rig = rig(cx);
    let store = rig.store.clone();
    let project = rig.dir.to_string_lossy().to_string();
    let jira = Arc::new(Simulated::parse(r#"{"issues":[]}"#).unwrap());
    let window = cx.update(|cx| {
        crate::input::bind(cx);
        cx.open_window(Default::default(), |_, cx| {
            cx.new(|cx| {
                super::board::TaskBoard::with_source(store, project, jira.clone(), Some(jira), cx)
            })
        })
        .unwrap()
    });
    cx.run_until_parked();
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    let id = format!("ticket:{RUN}:a");
    window
        .update(&mut cx, |board, window, cx| board.open(&id, window, cx))
        .unwrap();
    settle(&mut cx);
    assert!(
        has("test-grid", &mut cx),
        "the ticket's detail has the grid"
    );
    // Both checks of the ticket are rows, with their commands unresolved
    // results (nothing has run), and a way to run them.
    assert!(has("check:unit", &mut cx) && has("check:lint", &mut cx));
    assert!(has("test-grid-run", &mut cx));
    // `t` moves the keyboard into the grid.
    cx.simulate_keystrokes("t");
    let focused = window
        .update(&mut cx, |board, window, cx| {
            board
                .grid_of(&id)
                .is_some_and(|g| gpui::Focusable::focus_handle(g.read(cx), cx).is_focused(window))
        })
        .unwrap();
    assert!(focused);
}

// ----- evidence that is no longer valid ----------------------------------------

fn record(state: CaseState, ended: checks::ProcessEnd, passed: usize) -> CheckRun {
    let case = |n: usize, state| Case {
        name: format!("t{n}"),
        group: false,
        label: format!("t{n}"),
        state,
        reused: false,
        duration_ms: Some(5),
        failure: None,
        evidence: None,
    };
    let mut cases: Vec<Case> = (0..passed).map(|n| case(n, CaseState::Pass)).collect();
    if state != CaseState::Pass {
        cases.push(case(passed, state));
    }
    CheckRun {
        check: "unit".into(),
        ticket: "a".into(),
        reused_from: None,
        command: "sh fake.sh".into(),
        executed: "sh fake.sh".into(),
        cwd: PathBuf::from("/p"),
        mandatory: true,
        fingerprint: String::new(),
        format: Format::Libtest,
        attempt: 1,
        scope: Scope::All,
        state,
        reused: false,
        ended,
        exit_code: None,
        incomplete: None,
        started_at: 1,
        finished_at: 2,
        duration_ms: 10,
        cases,
        evidence: PathBuf::from("/p/evidence/unit.log"),
        note: None,
    }
}

fn grid_of(run: CheckRun, stale: bool) -> traziel_core::workflow::grid::Grid {
    use traziel_core::workflow::grid::{Grid, Plan, PlannedCheck};
    let plan = Plan {
        run: RUN.into(),
        ticket: "a".into(),
        project: PathBuf::from("/p"),
        checks: vec![PlannedCheck {
            id: "unit".into(),
            mandatory: true,
            command: Some(command("unit", "sh fake.sh", true)),
        }],
        timeout: None,
        stamp: None,
        stale: if stale {
            vec!["unit".into()]
        } else {
            Vec::new()
        },
    };
    let mut registry = checks::Registry::default();
    registry.checks.insert(checks::key("a", "unit"), run);
    Grid::new(&plan, &registry)
}

#[test]
fn a_result_for_another_version_is_marked_with_one_action_and_a_new_run_clears_it() {
    let mut grid = grid_of(record(CaseState::Pass, checks::ProcessEnd::Exited, 3), true);
    let row = grid.row("unit").unwrap().clone();
    assert_eq!(
        test_grid::caveat(&row).as_deref(),
        Some("Another version was checked")
    );
    assert_eq!(test_grid::repeat_word(&row), "Repeat on current");
    // The same result for the current version needs no caveat.
    let fresh = grid_of(
        record(CaseState::Pass, checks::ProcessEnd::Exited, 3),
        false,
    );
    let row = fresh.row("unit").unwrap();
    assert_eq!(test_grid::caveat(row), None);
    assert_eq!(test_grid::repeat_word(row), "Run again");
    // A run launched now is for the current version.
    grid.apply(&RunEvent::Finished(Box::new(record(
        CaseState::Pass,
        checks::ProcessEnd::Exited,
        3,
    ))));
    assert_eq!(test_grid::caveat(grid.row("unit").unwrap()), None);
}

#[test]
fn an_interrupted_run_says_how_many_passed_and_offers_to_repeat() {
    let grid = grid_of(
        record(CaseState::Blocked, checks::ProcessEnd::TimedOut, 1),
        false,
    );
    let row = grid.row("unit").unwrap();
    assert_eq!(
        test_grid::caveat(row).as_deref(),
        Some("1 passed \u{b7} run interrupted")
    );
    assert_eq!(test_grid::repeat_word(row), "Repeat");
    // The reason and the log are what the details show.
    assert_eq!(row.detail.as_deref(), Some("stopped at the time limit"));
    assert_eq!(
        row.evidence.as_deref(),
        Some(Path::new("/p/evidence/unit.log"))
    );
    // A plain failure is a failure, not an interruption.
    let failed = grid_of(
        record(CaseState::Fail, checks::ProcessEnd::Exited, 1),
        false,
    );
    assert_eq!(test_grid::caveat(failed.row("unit").unwrap()), None);
}
