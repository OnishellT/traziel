//! The live grid as data: tiles from real runner events, the engine record,
//! and the delivery report against what really happened.
use super::checks::*;
use super::engine::{Config, Engine};
use super::engine_tests::{contract_with, implement, spec};
use super::grid::*;
use super::settings::{Project, TestCommand};
use super::spec::{Level, Profile};
use super::ticket::Outcome;
use super::{report, store as wstore};
use crate::store::Store;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
fn plan_of(checks: &[(&str, bool, Option<&str>)]) -> Plan {
    Plan {
        run: "run1".into(),
        ticket: "a".into(),
        project: PathBuf::from("/p"),
        checks: checks
            .iter()
            .map(|(id, mandatory, command)| PlannedCheck {
                id: (*id).into(),
                mandatory: *mandatory,
                command: command.map(|c| TestCommand {
                    id: (*id).into(),
                    command: c.into(),
                    mandatory: *mandatory,
                    inputs: vec![],
                }),
            })
            .collect(),
        timeout: None,
        stamp: None,
        stale: vec![],
    }
}
fn started(check: &str, scope: Scope) -> RunEvent {
    RunEvent::Started {
        check: check.into(),
        attempt: 1,
        evidence: PathBuf::from("/e.log"),
        scope,
    }
}
fn on(check: &str, c: Case) -> RunEvent {
    RunEvent::Case {
        check: check.into(),
        case: c,
    }
}

#[test]
fn tiles_change_only_by_events_and_counts_are_real() {
    let mut grid = Grid::new(
        &plan_of(&[("unit", true, Some("x")), ("lint", false, None)]),
        &Registry::default(),
    );
    assert_eq!(grid.counts(), Counts::default());
    assert!(!grid.busy());
    // A check without a command exists as a row, but nothing can run it.
    assert!(!grid.row("lint").unwrap().configured);
    assert_eq!(grid.mandatory_not_run().len(), 1);

    grid.queue("unit");
    assert!(grid.busy());
    grid.apply(&started("unit", Scope::All));
    grid.apply(&on("unit", case("a", CaseState::Running)));
    grid.apply(&on("unit", case("b", CaseState::Waiting)));
    let c = grid.counts();
    assert_eq!((c.total, c.finished, c.running, c.waiting), (2, 0, 1, 1));
    grid.apply(&on("unit", case("a", CaseState::Pass)));
    grid.apply(&on("unit", case("b", CaseState::Fail)));
    let c = grid.counts();
    assert_eq!((c.total, c.finished, c.pass, c.fail), (2, 2, 1, 1));
    // The tile keeps its place when it changes.
    let names: Vec<_> = grid
        .row("unit")
        .unwrap()
        .cases
        .iter()
        .map(|c| &c.name)
        .collect();
    assert_eq!(names, ["a", "b"]);
    assert_eq!(grid.mandatory_failures().len(), 1);
    // An event for a check this ticket does not have changes nothing.
    assert!(!grid.apply(&on("other", case("z", CaseState::Pass))));
    grid.apply(&RunEvent::Removed {
        check: "unit".into(),
        name: "a".into(),
    });
    assert_eq!(grid.counts().total, 1);
}

#[test]
fn a_new_run_makes_tiles_wait_instead_of_keeping_the_old_result() {
    let mut grid = Grid::new(&plan_of(&[("unit", true, Some("x"))]), &Registry::default());
    let mut group = case("unit (whole command)", CaseState::Fail);
    group.group = true;
    grid.apply(&on("unit", case("a", CaseState::Fail)));
    grid.apply(&on("unit", group));
    grid.apply(&started("unit", Scope::All));
    let states: Vec<_> = grid
        .row("unit")
        .unwrap()
        .cases
        .iter()
        .map(|c| c.state)
        .collect();
    assert_eq!(states, [CaseState::Waiting, CaseState::Running]);
    // A repeat of one test leaves the others as they were.
    grid.apply(&on("unit", case("a", CaseState::Pass)));
    grid.apply(&on("unit", case("b", CaseState::Fail)));
    grid.apply(&started("unit", Scope::Case("a".into())));
    let row = grid.row("unit").unwrap();
    assert_eq!(row.case("a").unwrap().state, CaseState::Waiting);
    assert_eq!(row.case("b").unwrap().state, CaseState::Fail);
}

#[test]
fn many_events_leave_one_tile_per_test_and_run_in_linear_work() {
    let mut grid = Grid::new(&plan_of(&[("unit", true, Some("x"))]), &Registry::default());
    for i in 0..2000 {
        grid.apply(&on("unit", case(&format!("t{i}"), CaseState::Running)));
        grid.apply(&on("unit", case(&format!("t{i}"), CaseState::Pass)));
    }
    let c = grid.counts();
    assert_eq!((c.total, c.pass, c.running), (2000, 2000, 0));
}

// ----- on real processes ------------------------------------------------------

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

struct World {
    _data: tempfile::TempDir,
    data: PathBuf,
    dir: PathBuf,
    store: Store,
}
fn world() -> World {
    let data = tempfile::tempdir().unwrap();
    let dir = data.path().join("project");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("fake.sh"), SCRIPT).unwrap();
    let store = Store::open(&data.path().join("traziel.db")).unwrap();
    let project = Project {
        test_commands: vec![
            TestCommand {
                id: "unit".into(),
                command: "sh fake.sh".into(),
                mandatory: true,
                inputs: vec!["fake.sh".into(), "fail".into()],
            },
            TestCommand {
                id: "lint".into(),
                command: "echo fine".into(),
                mandatory: false,
                inputs: vec![],
            },
        ],
        ..Project::default()
    };
    wstore::save_project(&store, &dir, &project).unwrap();
    let (request, contract, approvals) = contract_with(Profile::Small, Level::Low);
    let cwd = dir.to_string_lossy().to_string();
    let mut e = Engine::start(&store, Config::default(), "run1", request.id(), &cwd, 10).unwrap();
    for (phase, at) in [
        (super::phase::Phase::Spec, 11),
        (super::phase::Phase::SpecReview, 12),
        (super::phase::Phase::Approval, 13),
    ] {
        e.advance(phase, at).unwrap();
    }
    e.approve_contract(&contract, &approvals, 14).unwrap();
    e.advance(super::phase::Phase::Planning, 15).unwrap();
    e.create_ticket(spec("a", "src", &[]), 16).unwrap();
    e.advance(super::phase::Phase::Tickets, 17).unwrap();
    e.advance(super::phase::Phase::Implementation, 18).unwrap();
    drop(e);
    World {
        data: data.path().to_path_buf(),
        _data: data,
        dir,
        store,
    }
}

type Seen = Arc<Mutex<Vec<Event>>>;

/// Runs `jobs` and waits for the end; every event is kept.
fn drive(w: &World, plan: &Plan, jobs: Vec<Job>) -> Seen {
    drive_with(w, plan, jobs, true)
}
/// `restamp: false` runs the plan with the identity it already had, as a run
/// launched earlier whose result arrives only now.
fn drive_with(w: &World, plan: &Plan, jobs: Vec<Job>, restamp: bool) -> Seen {
    let seen: Seen = Arc::default();
    let sink = seen.clone();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let db = w.data.join("traziel.db");
    // Each launch is stamped with what the ticket is then, and later than
    // the one before it, as the app does.
    static LAUNCHES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1000);
    let launched = LAUNCHES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let restamped;
    let plan = if restamp {
        restamped = stamped(&Store::open(&db).unwrap(), plan, launched);
        &restamped
    } else {
        plan
    };
    let recording = plan.clone();
    super::grid::start(
        w.data.clone(),
        plan.clone(),
        jobs,
        move |run| {
            let store = Store::open(&db).unwrap();
            record(&store, &recording, run, 100)
        },
        move |e| {
            let idle = e == Event::Idle;
            sink.lock().unwrap().push(e);
            if idle {
                let _ = done_tx.send(());
            }
        },
    );
    done_rx.recv_timeout(Duration::from_secs(60)).unwrap();
    seen
}
fn all(check: &str) -> Job {
    Job {
        check: check.into(),
        selection: Selection::All,
        force: false,
    }
}

#[test]
fn plan_binds_a_tickets_checks_to_the_projects_commands() {
    let w = world();
    let plan = plan(&w.store, "run1", "a").unwrap();
    assert_eq!(plan.project, w.dir);
    let ids: Vec<_> = plan
        .checks
        .iter()
        .map(|c| (c.id.as_str(), c.mandatory))
        .collect();
    assert_eq!(ids, [("unit", true), ("lint", false)]);
    assert_eq!(
        plan.check("unit")
            .unwrap()
            .command
            .as_ref()
            .unwrap()
            .command,
        "sh fake.sh"
    );
    assert!(super::grid::plan(&w.store, "run1", "nope").is_err());
}

#[test]
fn fail_fix_repeat_is_what_the_registry_the_engine_and_the_report_say() {
    let w = world();
    // The ticket has a version submitted, so results reach the engine.
    {
        let mut e = Engine::open(&w.store, Config::default(), "run1").unwrap();
        implement(&mut e, "a", "7", "v1");
    }
    let plan = plan(&w.store, "run1", "a").unwrap();

    // 1. A failure the switch causes.
    std::fs::write(w.dir.join("fail"), "").unwrap();
    let seen = drive(&w, &plan, vec![all("unit")]);
    let events = seen.lock().unwrap();
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::Run(RunEvent::Case { case, .. })
        if case.name == "a::two" && case.state == CaseState::Fail)));
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::Recorded(c, Recorded::Yes(Outcome::Fail)) if c == "unit")));
    drop(events);
    let registry = load_registry(&w.data, "run1").unwrap();
    assert_eq!(registry.get("a", "unit").unwrap().state, CaseState::Fail);
    let grid = Grid::new(&plan, &registry);
    assert_eq!(grid.mandatory_failures().len(), 1);
    assert_eq!(
        grid.row("unit").unwrap().case("a::two").unwrap().state,
        CaseState::Fail
    );
    // The evidence excerpt is the test's own failure block.
    let ev = grid.row("unit").unwrap().evidence.clone().unwrap();
    let text = excerpt(&ev, "a::two", 8).unwrap();
    assert!(
        text.contains("---- a::two stdout ----") && text.contains("boom from the switch"),
        "{text}"
    );

    // The engine refuses to close on a failed mandatory check.
    {
        let mut e = Engine::open(&w.store, Config::default(), "run1").unwrap();
        let current = e.state().ticket("a").unwrap().fingerprint().unwrap();
        e.record_verdict("a", "review:s9", true, &current, "ok", 101)
            .unwrap();
        let err = e.close_gate("a").unwrap_err();
        assert!(err.contains("unit is FAIL"), "{err}");
    }

    // 2. Fixed: only the failing test is repeated.
    std::fs::remove_file(w.dir.join("fail")).unwrap();
    let seen = drive(
        &w,
        &plan,
        vec![Job {
            check: "unit".into(),
            selection: Selection::Case("a::two".into()),
            force: false,
        }],
    );
    assert!(seen.lock().unwrap().iter().any(|e| matches!(e,
        Event::Run(RunEvent::Started { scope: Scope::Case(n), .. }) if n == "a::two")));
    // `fail` is a declared input and it changed, so the other tests ran on
    // inputs that are gone: the repeat is diagnostic. a::two passes, the check
    // does not, and the engine is told so.
    assert!(seen
        .lock()
        .unwrap()
        .iter()
        .any(|e| matches!(e, Event::Recorded(c, Recorded::Yes(Outcome::Blocked)) if c == "unit")));
    let registry = load_registry(&w.data, "run1").unwrap();
    assert_eq!(registry.get("a", "unit").unwrap().state, CaseState::Blocked);
    assert_eq!(
        registry
            .get("a", "unit")
            .unwrap()
            .cases
            .iter()
            .filter(|c| !c.group)
            .count(),
        3,
        "the other tiles stay"
    );
    assert_eq!(
        registry
            .get("a", "unit")
            .unwrap()
            .cases
            .iter()
            .find(|c| c.name == "a::two")
            .unwrap()
            .state,
        CaseState::Pass
    );
    assert_eq!(registry.history.len(), 2);
    assert_eq!(registry.history[0].failed, ["a::two"]);
    let grid = Grid::new(&plan, &registry);
    assert!(
        grid.row("unit").unwrap().detail.is_none()
            || grid
                .row("unit")
                .unwrap()
                .detail
                .as_deref()
                .unwrap()
                .contains("incomplete")
    );

    // 3. The whole check on the new inputs validates; the unchanged lint
    //    (no declared inputs) runs again.
    let seen = drive(&w, &plan, vec![all("unit"), all("lint")]);
    assert!(seen
        .lock()
        .unwrap()
        .iter()
        .any(|e| matches!(e, Event::Recorded(c, Recorded::Yes(Outcome::Pass)) if c == "unit")));
    assert!(seen
        .lock()
        .unwrap()
        .iter()
        .any(|e| matches!(e, Event::Recorded(c, Recorded::Yes(Outcome::Pass)) if c == "lint")));

    // The report says what happened, in order.
    let text = flow_report(&w);
    assert!(text.contains("## Test runs"), "{text}");
    assert!(
        text.contains("attempt 1: FAIL (whole check): a::two"),
        "{text}"
    );
    assert!(
        text.contains("attempt 2: BLOCKED [incomplete: only one test was repeated")
            && text.contains("(repeat of a::two)"),
        "{text}"
    );
    assert!(text.contains("attempt 3: PASS (whole check)"), "{text}");
    assert!(text.contains("- a/unit (mandatory): latest PASS"), "{text}");
    // The failure that was fixed is in the failures section too, with the
    // diagnostic repeat that did not validate and the full run that did.
    assert!(
        text.contains("check a/unit attempt 1 FAIL (a::two); PASS at attempt 3 (whole check)"),
        "{text}"
    );
    // The engine kept the last real outcome, with its evidence.
    let e = Engine::open(&w.store, Config::default(), "run1").unwrap();
    let record = &e.state().ticket("a").unwrap().checks["unit"];
    assert_eq!(record.outcome, Outcome::Pass);
    assert!(record
        .evidence
        .as_deref()
        .unwrap()
        .contains("evidence/a-unit-"));
    assert!(
        report::render(e.state()).contains("unit Pass (mandatory)")
            || report::render(e.state()).contains("unit PASS")
    );
}

fn flow_report(w: &World) -> String {
    super::flow::delivery_report(&w.store, &w.data, "run1").unwrap()
}

#[test]
fn a_ticket_not_submitted_keeps_the_result_in_the_registry_only() {
    let w = world();
    let plan = plan(&w.store, "run1", "a").unwrap();
    let seen = drive(&w, &plan, vec![all("lint")]);
    assert!(seen
        .lock()
        .unwrap()
        .iter()
        .any(|e| matches!(e, Event::Recorded(c, Recorded::NotSubmitted) if c == "lint")));
    assert_eq!(
        load_registry(&w.data, "run1")
            .unwrap()
            .get("a", "lint")
            .unwrap()
            .state,
        CaseState::Pass
    );
}

#[test]
fn cancelling_stops_the_running_command_and_drops_the_queued_ones() {
    let w = world();
    std::fs::write(
        w.dir.join("slow.sh"),
        "echo 'running 1 test'; printf 'test s::slow ... '; sleep 30; echo ok\n",
    )
    .unwrap();
    let mut plan = plan(&w.store, "run1", "a").unwrap();
    plan.checks[0].command.as_mut().unwrap().command = "sh slow.sh".into();
    let seen: Seen = Arc::default();
    let sink = seen.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let cancel = super::grid::start(
        w.data.clone(),
        plan,
        vec![all("unit"), all("lint")],
        |_| Recorded::NotSubmitted,
        move |e| {
            if matches!(&e, Event::Run(RunEvent::Case { case, .. }) if case.state == CaseState::Running)
            {
                let _ = tx.send(());
            }
            sink.lock().unwrap().push(e);
        },
    );
    rx.recv_timeout(Duration::from_secs(20)).unwrap();
    let t = std::time::Instant::now();
    cancel.cancel();
    while !matches!(seen.lock().unwrap().last(), Some(Event::Idle)) {
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "cancel did not end the run"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let events = seen.lock().unwrap();
    assert!(events.iter().any(
        |e| matches!(e, Event::Run(RunEvent::Finished(r)) if r.state == CaseState::Cancelled)
    ));
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::Dropped(c) if c == "lint")));
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::Recorded(c, _) if c == "unit")));
}

#[test]
fn a_cancelled_run_is_not_recorded_as_a_result() {
    let w = world();
    {
        let mut e = Engine::open(&w.store, Config::default(), "run1").unwrap();
        implement(&mut e, "a", "7", "v1");
    }
    let plan = plan(&w.store, "run1", "a").unwrap();
    let run = CheckRun {
        check: "unit".into(),
        ticket: String::new(),
        reused_from: None,
        command: "x".into(),
        executed: "x".into(),
        cwd: PathBuf::new(),
        mandatory: true,
        fingerprint: String::new(),
        format: Format::Totals,
        attempt: 1,
        scope: Scope::All,
        state: CaseState::Cancelled,
        reused: false,
        ended: Default::default(),
        exit_code: None,
        incomplete: None,
        started_at: 0,
        finished_at: 0,
        duration_ms: 0,
        cases: vec![],
        evidence: Path::new("/e").into(),
        note: None,
    };
    assert_eq!(record(&w.store, &plan, &run, 1), Recorded::NotAResult);
}

#[test]
fn the_excerpt_finds_a_tap_failure_and_falls_back_to_the_end() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("e.log");
    std::fs::write(&log, "# check: x\nTAP version 13\nok 1 - fine\nnot ok 2 - broken thing\n  ---\n  error: 'nope'\n  ...\nok 3 - later\n").unwrap();
    let text = excerpt(&log, "suite \u{203a} broken thing", 4).unwrap();
    assert!(
        text.starts_with("not ok 2 - broken thing") && text.contains("error: 'nope'"),
        "{text}"
    );
    let tail = excerpt(&log, "missing", 2).unwrap();
    assert_eq!(tail.lines().count(), 2);
    assert!(excerpt(&dir.path().join("none"), "x", 3).is_none());
}

#[test]
fn a_tap_failure_is_summarised_by_its_error_not_its_timing() {
    let tap = "duration_ms: 0.5029\ntype: 'test'\nlocation: 'x.mjs:13:1'\nfailureType: 'testCodeFailure'\nerror: |-\n  switches/fail exists: delete it\ncode: 'ERR_ASSERTION'";
    assert_eq!(headline(tap), "switches/fail exists: delete it");
    assert_eq!(headline("error: 'plain'"), "plain");
    assert_eq!(
        headline("thread 'a' panicked at src/lib.rs:9\nleft: 1"),
        "thread 'a' panicked at src/lib.rs:9"
    );
    assert_eq!(
        failure_lines(tap, 8),
        [
            "location: 'x.mjs:13:1'",
            "error: |-",
            "  switches/fail exists: delete it"
        ]
    );
    assert_eq!(headline(""), "");
}

#[test]
fn a_row_says_why_a_run_is_blocked_and_the_engine_gets_the_same_verdict() {
    let w = world();
    {
        let mut e = Engine::open(&w.store, Config::default(), "run1").unwrap();
        implement(&mut e, "a", "7", "v1");
    }
    let plan = plan(&w.store, "run1", "a").unwrap();
    // A TAP suite that announced two tests and delivered one, then a timeout.
    for (cmd, detail) in [
        (
            "printf 'TAP version 13\\n1..2\\nok 1 - x\\n'",
            "incomplete: TAP plan 1..2",
        ),
        (
            "printf 'test x ... ok\\n'; sleep 30",
            "stopped at the time limit",
        ),
        ("printf 'running 0 tests\\n'", "0 executed"),
    ] {
        let run = run(
            &w.data,
            Request {
                run: "run1".into(),
                ticket: "a".into(),
                check: TestCommand {
                    id: "unit".into(),
                    command: cmd.into(),
                    mandatory: true,
                    inputs: vec![],
                },
                cwd: w.dir.clone(),
                fingerprint: String::new(),
                selection: Selection::All,
                timeout: Some(Duration::from_millis(400)),
                force: true,
            },
            |_| {},
        );
        assert_eq!(run.state, CaseState::Blocked, "{cmd}: {run:#?}");
        let registry = load_registry(&w.data, "run1").unwrap();
        let grid = Grid::new(&plan, &registry);
        let row = grid.row("unit").unwrap();
        assert_eq!(row.state, Some(CaseState::Blocked));
        assert!(
            row.detail.as_deref().unwrap().contains(detail),
            "{cmd}: {:?}",
            row.detail
        );
        // The one-line summary and the engine's record read the same run.
        assert!(summary(&run).is_some(), "{cmd}");
        assert_eq!(
            record(&w.store, &plan, &run, 9),
            Recorded::Yes(Outcome::Blocked),
            "{cmd}"
        );
        let text = flow_report(&w);
        assert!(
            text.contains(&format!(
                "latest BLOCKED [{}",
                detail.split(':').next().unwrap()
            )),
            "{cmd}\n{text}"
        );
    }
}

#[test]
fn a_run_launched_for_a_version_that_changed_is_recorded_in_the_history_only() {
    let w = world();
    {
        let mut e = Engine::open(&w.store, Config::default(), "run1").unwrap();
        implement(&mut e, "a", "7", "v1");
    }
    // The checks are launched for v1 ...
    let launched = stamped(&w.store, &plan(&w.store, "run1", "a").unwrap(), 500);
    // ... the implementer hands in v2 while they run ...
    {
        let mut e = Engine::open(&w.store, Config::default(), "run1").unwrap();
        e.submit("a", super::engine_tests::fp("v2"), 501).unwrap();
    }
    // ... and the result of the v1 run arrives now.
    let seen = drive_with(&w, &launched, vec![all("unit")], false);
    let events = seen.lock().unwrap();
    assert!(
        events.iter().any(|e| matches!(e,
            Event::Recorded(c, Recorded::OtherVersion(why)) if c == "unit" && why.contains("another version"))),
        "{events:?}"
    );
    drop(events);
    let e = Engine::open(&w.store, Config::default(), "run1").unwrap();
    let ticket = e.state().ticket("a").unwrap();
    assert!(ticket.checks.is_empty(), "nothing was applied to v2");
    assert_eq!(ticket.other_versions.len(), 1);
    // A launch made after the change is for v2 and does count.
    let seen = drive(&w, &plan(&w.store, "run1", "a").unwrap(), vec![all("unit")]);
    assert!(seen
        .lock()
        .unwrap()
        .iter()
        .any(|e| matches!(e, Event::Recorded(c, Recorded::Yes(_)) if c == "unit")));
}

fn bare_plan(ticket: &str, check: &str) -> Plan {
    Plan {
        run: "run1".into(),
        ticket: ticket.into(),
        project: PathBuf::new(),
        checks: vec![PlannedCheck {
            id: check.into(),
            mandatory: true,
            command: Some(TestCommand {
                id: check.into(),
                command: "true".into(),
                mandatory: true,
                inputs: vec![],
            }),
        }],
        timeout: None,
        stamp: None,
        stale: vec![],
    }
}

/// F1: the grid of a ticket shows only the results of that ticket, even when
/// another ticket of the run declares a check with the same id.
#[test]
fn a_ticket_grid_shows_only_its_own_results_not_another_tickets_for_the_same_check() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let check = TestCommand {
        id: "unit".into(),
        command: "true".into(),
        mandatory: true,
        inputs: vec![],
    };
    let run = run(
        data.path(),
        Request {
            run: "run1".into(),
            ticket: "export".into(),
            fingerprint: String::new(),
            check,
            cwd: dir.path().to_path_buf(),
            selection: Selection::All,
            timeout: None,
            force: false,
        },
        |_| {},
    );
    assert_eq!(run.state, CaseState::Pass);
    let registry = load_registry(data.path(), "run1").unwrap();

    let export = Grid::new(&bare_plan("export", "unit"), &registry);
    assert_eq!(export.row("unit").unwrap().state, Some(CaseState::Pass));
    let floor = Grid::new(&bare_plan("floor", "unit"), &registry);
    let row = floor.row("unit").unwrap();
    assert_eq!(row.state, None, "floor never ran it");
    assert!(row.cases.is_empty() && row.evidence.is_none());
    assert_eq!(floor.mandatory_not_run().len(), 1);
    assert_eq!(floor.counts().total, 0);
}

/// F1: a result reused from another ticket is shown as that, not as a run.
#[test]
fn a_result_reused_from_another_ticket_names_its_origin_in_the_grid() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a"), "1").unwrap();
    let check = TestCommand {
        id: "unit".into(),
        command: "grep -q 1 a".into(),
        mandatory: true,
        inputs: vec!["a".into()],
    };
    let ask = |ticket: &str| {
        run(
            data.path(),
            Request {
                run: "run1".into(),
                ticket: ticket.into(),
                fingerprint: input_fingerprint(dir.path(), &check),
                check: check.clone(),
                cwd: dir.path().to_path_buf(),
                selection: Selection::All,
                timeout: None,
                force: false,
            },
            |_| {},
        )
    };
    assert!(!ask("export").reused);
    assert!(ask("floor").reused);
    let registry = load_registry(data.path(), "run1").unwrap();
    let floor = Grid::new(&bare_plan("floor", "unit"), &registry);
    let row = floor.row("unit").unwrap();
    assert!(row.reused);
    assert_eq!(row.reused_from.as_deref(), Some("export"));
    let export = Grid::new(&bare_plan("export", "unit"), &registry);
    assert_eq!(export.row("unit").unwrap().reused_from, None);
    assert!(!export.row("unit").unwrap().reused);
}

#[test]
fn the_excerpt_of_a_large_log_without_the_case_is_its_end() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("big.log");
    let text = "filler line\n".repeat(100_000) + "the last line\n";
    std::fs::write(&log, text).unwrap();
    assert!(excerpt(&log, "missing", 2)
        .unwrap()
        .ends_with("the last line"));
}
