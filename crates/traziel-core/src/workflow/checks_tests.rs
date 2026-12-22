//! Parsers on recorded runner output, and the runner on real child processes
//! (`/bin/sh`): evidence, reuse, repeat, cancellation, formal records.
use super::checks::*;
use super::formal::{self, Method, Verdict};
use super::settings::TestCommand;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn feed(parser: &mut Parser, text: &str) {
    for line in text.lines() {
        parser.line(line);
    }
}
fn state(parser: &Parser, name: &str) -> CaseState {
    parser
        .cases()
        .iter()
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("no case {name}: {:?}", parser.cases()))
        .state
}

const LIBTEST: &str = "\
running 4 tests
test math::adds ... ok
test math::slow ... ignored, needs network
test math::bad ... FAILED
test math::timed ... ok <0.002s>

failures:

---- math::bad stdout ----
thread 'math::bad' panicked at src/lib.rs:9:5:
assertion `left == right` failed
  left: 1
 right: 2


failures:
    math::bad

test result: FAILED. 2 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s
";

#[test]
fn libtest_output_identifies_each_test_and_keeps_the_failure() {
    let mut p = Parser::default();
    feed(&mut p, LIBTEST);
    assert_eq!(p.format(), Some(Format::Libtest));
    assert_eq!(p.cases().len(), 4);
    assert_eq!(state(&p, "math::adds"), CaseState::Pass);
    assert_eq!(state(&p, "math::timed"), CaseState::Pass);
    assert_eq!(state(&p, "math::slow"), CaseState::Skipped);
    assert_eq!(state(&p, "math::bad"), CaseState::Fail);
    let bad = p.cases().iter().find(|c| c.name == "math::bad").unwrap();
    let failure = bad.failure.as_deref().unwrap();
    assert!(failure.contains("panicked at src/lib.rs:9:5"), "{failure}");
    assert!(!failure.contains("test result"), "{failure}");
    let (overall, _, _) = p.finish_run("unit", &End::Exited(Some(101)));
    assert_eq!(overall, CaseState::Fail);
}

#[test]
fn libtest_partial_line_is_the_only_running_signal() {
    let mut p = Parser::default();
    p.line("running 1 test");
    let running = p.partial("test a::b ... ");
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].state, CaseState::Running);
    // Nothing else (no timer, no other line) changes it.
    assert!(p.partial("test a::b ... ").is_empty());
    p.line("test a::b ... ok");
    assert_eq!(state(&p, "a::b"), CaseState::Pass);
}

#[test]
fn a_test_that_never_reports_is_failed_by_the_exit_not_passed() {
    let mut p = Parser::default();
    p.line("running 1 test");
    p.partial("test a::abort ... ");
    let (overall, changed, _) = p.finish_run("unit", &End::Exited(None));
    assert_eq!(overall, CaseState::Fail);
    assert_eq!(changed[0].state, CaseState::Fail);
}

const NODE_TAP: &str = "\
TAP version 13
# Subtest: discount
    # Subtest: applies ten percent
    ok 1 - applies ten percent
      ---
      duration_ms: 0.4
      ...
    # Subtest: never negative
    not ok 2 - never negative
      ---
      duration_ms: 0.6
      failureType: 'testCodeFailure'
      error: 'Expected values to be strictly equal'
      ...
    1..2
not ok 1 - discount
  ---
  duration_ms: 1.2
  failureType: 'subtestsFailed'
  error: '1 subtest failed'
  ...
# Subtest: rounds
ok 2 - rounds
  ---
  duration_ms: 0.1
  ...
# Subtest: later
ok 3 - later # SKIP not ready
# Subtest: wip
not ok 4 - wip # TODO unfinished
1..4
# tests 5
# pass 2
# fail 1
";

#[test]
fn node_tap_output_identifies_leaf_tests_with_their_parents() {
    let mut p = Parser::default();
    feed(&mut p, NODE_TAP);
    assert_eq!(p.format(), Some(Format::Tap));
    let names: Vec<_> = p.cases().iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "discount › applies ten percent",
            "discount › never negative",
            "rounds",
            "later",
            "wip"
        ]
    );
    assert_eq!(p.take_removed(), ["discount"]);
    assert_eq!(state(&p, "discount › applies ten percent"), CaseState::Pass);
    assert_eq!(state(&p, "discount › never negative"), CaseState::Fail);
    assert_eq!(state(&p, "later"), CaseState::Skipped);
    assert_eq!(state(&p, "wip"), CaseState::Skipped);
    let failure = p.cases()[1].failure.clone().unwrap();
    assert!(failure.contains("strictly equal"), "{failure}");
    assert!(
        !failure.contains("duration_ms: 1.2"),
        "parent diagnostics leaked: {failure}"
    );
}

#[test]
fn plain_ok_lines_without_a_tap_header_are_not_tests() {
    let mut p = Parser::default();
    feed(
        &mut p,
        "ok, building\nok 3 things done\n4 passed, 0 failed\n",
    );
    assert!(p.cases().is_empty());
    let (overall, changed, _) = p.finish_run("links", &End::Exited(Some(0)));
    assert_eq!(overall, CaseState::Pass);
    assert_eq!(p.format(), Some(Format::Totals));
    assert!(changed[0].group);
    assert!(changed[0].label.contains("links"), "{}", changed[0].label);
    assert!(
        changed[0].label.contains("4 passed, 0 failed"),
        "{}",
        changed[0].label
    );
}

#[test]
fn totals_only_states_come_from_the_exit() {
    for (end, expected) in [
        (End::Exited(Some(1)), CaseState::Fail),
        (End::Exited(Some(127)), CaseState::Blocked),
        (End::SpawnFailed("no shell".into()), CaseState::Blocked),
        (End::Cancelled, CaseState::Cancelled),
        (End::TimedOut(Duration::from_secs(5)), CaseState::Blocked),
    ] {
        let mut p = Parser::default();
        let (overall, _, _) = p.finish_run("x", &end);
        assert_eq!(overall, expected, "{end:?}");
    }
    let mut p = Parser::default();
    p.stderr_line("error: could not compile `demo` (lib test) due to 1 previous error");
    assert_eq!(
        p.finish_run("x", &End::Exited(Some(101))).0,
        CaseState::Blocked
    );
}

#[test]
fn runners_that_mark_each_result_show_every_test() {
    let mut p = Parser::default();
    feed(
        &mut p,
        "Running 4 tests using 2 workers\n\n  ✓   2 [chromium] › e2e/a.ts:9:1 › books a seat (1.2s)\n  ✘   1 [chromium] › e2e/a.ts:3:1 › flaky (147ms)\n  ✓   3 [chromium] › e2e/a.ts:3:1 › flaky (retry #1) (90ms)\n  -   4 [chromium] › e2e/a.ts:20:1 › later\n\n  3 passed (2.0s)\n",
    );
    let name = "[chromium] › e2e/a.ts:9:1 › books a seat";
    assert_eq!(state(&p, name), CaseState::Pass);
    assert_eq!(p.cases()[0].duration_ms, Some(1200));
    assert_eq!(
        state(&p, "[chromium] › e2e/a.ts:3:1 › flaky"),
        CaseState::Pass
    );
    assert_eq!(
        state(&p, "[chromium] › e2e/a.ts:20:1 › later"),
        CaseState::Skipped
    );
    assert_eq!(p.cases().len(), 3);
    assert_eq!(
        p.finish_run("e2e", &End::Exited(Some(0))).0,
        CaseState::Pass
    );

    // Vitest with colours, a failed test and its error on standard error.
    let mut p = Parser::default();
    feed(
        &mut p,
        "\u{1b}[1m RUN \u{1b}[22m v5.1.2 /p\n \u{1b}[32m✓\u{1b}[39m src/a.ts (2 tests) 18\u{1b}[2mms\u{1b}[22m\n ❯ src/b.ts (2 tests | 1 failed) 9ms\n     × adds the total 4ms\n",
    );
    p.stderr_line(" FAIL  src/b.ts > adds the total");
    p.stderr_line("AssertionError: expected 1 to be 2");
    p.stderr_line("⎯⎯⎯⎯[1/1]⎯");
    p.stderr_line("unrelated");
    assert_eq!(state(&p, "src/a.ts (2 tests)"), CaseState::Pass);
    let failed = p
        .cases()
        .iter()
        .find(|c| c.name == "adds the total")
        .unwrap();
    assert_eq!(
        failed.failure.as_deref(),
        Some("AssertionError: expected 1 to be 2")
    );
    assert_eq!(
        p.finish_run("unit", &End::Exited(Some(1))).0,
        CaseState::Fail
    );
}

#[test]
fn marks_never_replace_the_exit_status_nor_name_build_steps_as_tests() {
    // Every mark passed and the command failed: not a pass.
    let mut p = Parser::default();
    feed(&mut p, "PASS src/a.test.js\n  ✓ adds (5 ms)\n");
    assert_eq!(state(&p, "adds"), CaseState::Pass);
    assert_eq!(p.cases()[0].duration_ms, Some(5));
    assert_eq!(
        p.finish_run("unit", &End::Exited(Some(1))).0,
        CaseState::Fail
    );
    // Cancelled half way: not a pass either.
    let mut p = Parser::default();
    feed(&mut p, "PASS src/a.test.js\n  ✓ adds (5 ms)\n");
    assert_eq!(
        p.finish_run("unit", &End::Cancelled).0,
        CaseState::Cancelled
    );
    // A build tool's own marks are steps, not tests.
    let mut p = Parser::default();
    feed(
        &mut p,
        "vite v8.4.5 building\n✓ 35 modules transformed.\n✓ built in 100ms\n",
    );
    assert!(p.cases().is_empty());
    assert_eq!(
        p.finish_run("build", &End::Exited(Some(0))).0,
        CaseState::Pass
    );
}

#[test]
fn passing_tests_with_a_failing_exit_are_not_green() {
    let mut p = Parser::default();
    feed(&mut p, "running 1 test\ntest a ... ok\n");
    let (overall, changed, _) = p.finish_run("unit", &End::Exited(Some(3)));
    assert_eq!(overall, CaseState::Fail);
    assert!(changed
        .iter()
        .any(|c| c.group && c.state == CaseState::Fail));
}

#[test]
fn filters_select_one_test_when_the_runner_allows_it() {
    assert_eq!(
        command_for_case("cargo test -p core", Format::Libtest, "a::b").unwrap(),
        "cargo test -p core -- 'a::b' --exact"
    );
    assert_eq!(
        command_for_case("cargo test -- --test-threads=1", Format::Libtest, "a::b").unwrap(),
        "cargo test -- --test-threads=1 'a::b' --exact"
    );
    assert_eq!(
        command_for_case(
            "node --test --test-reporter=tap tests/",
            Format::Tap,
            "suite › x (1)"
        )
        .unwrap(),
        "node --test --test-name-pattern='^x \\(1\\)$' --test-reporter=tap tests/"
    );
    assert_eq!(command_for_case("prove -r t", Format::Tap, "x"), None);
    assert_eq!(command_for_case("make check", Format::Totals, "x"), None);
}

// ----- runner on real processes ---------------------------------------------

const FAKE_LIBTEST: &str = r#"
filter="$1"
echo run >> runs.log
t() { if [ -z "$filter" ] || [ "$filter" = "$1" ]; then printf 'test %s ... ' "$1"; sleep 0.05; echo "$2"; fi; }
echo "running 3 tests"
t a::one ok
if [ -f fail-two ]; then t a::two FAILED; else t a::two ok; fi
t a::three 'ignored, slow'
if [ -f fail-two ] && { [ -z "$filter" ] || [ "$filter" = a::two ]; }; then
  printf '\nfailures:\n\n---- a::two stdout ----\nboom from the switch\n\nfailures:\n    a::two\n\n'
  echo "test result: FAILED. 1 passed; 1 failed; 1 ignored"
  exit 101
fi
echo "test result: ok."
"#;

fn project(dir: &Path) {
    std::fs::write(dir.join("fake.sh"), FAKE_LIBTEST).unwrap();
}
fn command(id: &str, cmd: &str, inputs: &[&str]) -> TestCommand {
    TestCommand {
        id: id.into(),
        command: cmd.into(),
        mandatory: true,
        inputs: inputs.iter().map(|s| s.to_string()).collect(),
    }
}
fn request(dir: &Path, check: TestCommand, selection: Selection) -> Request {
    Request {
        run: "run-1".into(),
        ticket: String::new(),
        fingerprint: input_fingerprint(dir, &check),
        check,
        cwd: dir.to_path_buf(),
        selection,
        timeout: Some(Duration::from_secs(60)),
        force: false,
    }
}
fn runs(dir: &Path) -> usize {
    std::fs::read_to_string(dir.join("runs.log"))
        .unwrap_or_default()
        .lines()
        .count()
}
fn collect() -> (
    Arc<Mutex<Vec<RunEvent>>>,
    impl FnMut(RunEvent) + Send + 'static,
) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    (events, move |e| sink.lock().unwrap().push(e))
}

#[test]
fn runner_streams_real_states_and_writes_evidence_and_registry() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());
    std::fs::write(dir.path().join("fail-two"), "").unwrap();
    let (events, sink) = collect();
    let check = command("unit", "sh fake.sh", &["fake.sh", "fail-two"]);
    let record = run(
        data.path(),
        request(dir.path(), check, Selection::All),
        sink,
    );
    assert_eq!(record.format, Format::Libtest);
    assert_eq!(record.state, CaseState::Fail);
    assert_eq!(record.exit_code, Some(101));
    let states: Vec<_> = record
        .cases
        .iter()
        .map(|c| (c.name.as_str(), c.state))
        .collect();
    assert_eq!(
        states,
        [
            ("a::one", CaseState::Pass),
            ("a::two", CaseState::Fail),
            ("a::three", CaseState::Skipped)
        ]
    );
    assert!(record.cases[1]
        .failure
        .as_deref()
        .unwrap()
        .contains("boom from the switch"));
    // Each test went Running (from the partial line) before its result.
    let events = events.lock().unwrap();
    let one: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            RunEvent::Case { case, .. } if case.name == "a::one" => Some(case.state),
            _ => None,
        })
        .collect();
    assert_eq!(one, [CaseState::Running, CaseState::Pass]);
    assert!(matches!(events.last(), Some(RunEvent::Finished(_))));
    // Evidence on disk, inside the data dir, named by the registry.
    assert!(record
        .evidence
        .starts_with(data.path().join("workflow/run-1/evidence")));
    let log = std::fs::read_to_string(&record.evidence).unwrap();
    assert!(log.contains("# command: sh fake.sh") && log.contains("test a::two ... FAILED"));
    let registry = load_registry(data.path(), "run-1").unwrap();
    assert_eq!(registry.checks["unit"].evidence, record.evidence);
    assert_eq!(registry.history.len(), 1);
}

#[test]
fn an_unchanged_pass_is_reused_and_marked_and_a_change_reruns() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());
    let check = command("unit", "sh fake.sh", &["fake.sh"]);
    let first = run(
        data.path(),
        request(dir.path(), check.clone(), Selection::All),
        |_| {},
    );
    assert_eq!(first.state, CaseState::Pass);
    assert_eq!(runs(dir.path()), 1);

    let (events, sink) = collect();
    let second = run(
        data.path(),
        request(dir.path(), check.clone(), Selection::All),
        sink,
    );
    assert_eq!(
        runs(dir.path()),
        1,
        "a reused result must not run the command"
    );
    assert!(second.reused && second.cases.iter().all(|c| c.reused));
    assert_eq!(second.evidence, first.evidence);
    assert!(second.note.as_deref().unwrap().contains("Reused"));
    assert!(events.lock().unwrap().iter().all(|e| match e {
        RunEvent::Case { case, .. } => case.reused && case.state.is_final(),
        _ => true,
    }));

    // Changing a declared input changes the fingerprint: it runs again.
    std::fs::write(
        dir.path().join("fake.sh"),
        format!("{FAKE_LIBTEST}\n# edited\n"),
    )
    .unwrap();
    let third = run(
        data.path(),
        request(dir.path(), check.clone(), Selection::All),
        |_| {},
    );
    assert!(!third.reused);
    assert_eq!(runs(dir.path()), 2);

    // Without declared inputs nothing is ever reused.
    let bare = command("bare", "sh fake.sh", &[]);
    run(
        data.path(),
        request(dir.path(), bare.clone(), Selection::All),
        |_| {},
    );
    run(
        data.path(),
        request(dir.path(), bare, Selection::All),
        |_| {},
    );
    assert_eq!(runs(dir.path()), 4);
}

#[test]
fn repeating_one_test_runs_only_it_and_updates_only_its_tile() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());
    std::fs::write(dir.path().join("fail-two"), "").unwrap();
    // `fail-two` is a condition of the environment, not a declared input: the
    // inputs are the same on the repeat, so what was not repeated is current.
    let check = command("unit", "sh fake.sh", &["fake.sh"]);
    let first = run(
        data.path(),
        request(dir.path(), check.clone(), Selection::All),
        |_| {},
    );
    assert_eq!(first.state, CaseState::Fail);

    // Fix, then repeat only the failed test.
    std::fs::remove_file(dir.path().join("fail-two")).unwrap();
    let (events, sink) = collect();
    let again = run(
        data.path(),
        request(dir.path(), check, Selection::Case("a::two".into())),
        sink,
    );
    assert_eq!(again.scope, Scope::Case("a::two".into()));
    assert_eq!(again.executed, "sh fake.sh 'a::two' --exact");
    assert_eq!(again.state, CaseState::Pass);
    assert_eq!(again.attempt, 2);
    let two = again.cases.iter().find(|c| c.name == "a::two").unwrap();
    assert_eq!(two.state, CaseState::Pass);
    assert_eq!(two.evidence.as_ref(), Some(&again.evidence));
    let one = again.cases.iter().find(|c| c.name == "a::one").unwrap();
    assert_eq!(
        one.evidence.as_ref(),
        Some(&first.evidence),
        "untouched tile keeps its evidence"
    );
    let log = std::fs::read_to_string(&again.evidence).unwrap();
    assert!(!log.contains("a::one"), "{log}");
    assert!(events.lock().unwrap().iter().all(|e| match e {
        RunEvent::Case { case, .. } => case.name == "a::two",
        _ => true,
    }));
}

#[test]
fn a_runner_without_a_filter_repeats_its_group_and_says_so() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let check = command("links", "echo checked; echo '2 passed, 0 failed'", &[]);
    let first = run(
        data.path(),
        request(dir.path(), check.clone(), Selection::All),
        |_| {},
    );
    assert_eq!(first.format, Format::Totals);
    assert!(first.cases[0].group);
    let name = first.cases[0].name.clone();
    let again = run(
        data.path(),
        request(dir.path(), check, Selection::Case(name.clone())),
        |_| {},
    );
    assert_eq!(again.scope, Scope::Group(name));
    assert!(again
        .note
        .as_deref()
        .unwrap()
        .contains("whole `links` group"));
    assert_eq!(again.state, CaseState::Pass);
}

#[test]
fn cancel_kills_the_whole_process_group() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    // A background grandchild writes its pid, then everything sleeps.
    let script = "sleep 30 & echo $! > child.pid; echo 'TAP version 13'; echo '# Subtest: slow'; sleep 30; echo 'ok 1 - slow'";
    let check = command("slow", script, &[]);
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = start(
        data.path(),
        request(dir.path(), check, Selection::All),
        move |e| {
            let _ = tx.send(e);
        },
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            RunEvent::Case { case, .. } if case.state == CaseState::Running => break,
            _ => assert!(Instant::now() < deadline),
        }
    }
    let cancelled_at = Instant::now();
    handle.cancel();
    let record = handle.join();
    assert!(cancelled_at.elapsed() < Duration::from_secs(5));
    assert_eq!(record.state, CaseState::Cancelled);
    assert_eq!(record.cases[0].state, CaseState::Cancelled);
    let pid: i32 = std::fs::read_to_string(dir.path().join("child.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while unsafe { libc::kill(pid, 0) } == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        unsafe { libc::kill(pid, 0) },
        -1,
        "grandchild survived the cancel"
    );
    let registry = load_registry(data.path(), "run-1").unwrap();
    assert_eq!(registry.checks["slow"].state, CaseState::Cancelled);
}

#[test]
fn a_command_that_cannot_run_is_blocked() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let check = command("missing", "definitely-not-a-command-xyz", &[]);
    let record = run(
        data.path(),
        request(dir.path(), check, Selection::All),
        |_| {},
    );
    assert_eq!(record.state, CaseState::Blocked);
    assert_eq!(record.exit_code, Some(127));
}

// ----- formal records -------------------------------------------------------

fn rule(method: Method, tool: &str, command: &str) -> formal::Rule {
    formal::Rule {
        id: "i1".into(),
        requirement: "I1".into(),
        level: if method == Method::Proof {
            formal::Level::Proof
        } else {
            formal::Level::Property
        },
        method,
        claim: "A discount never makes the total negative.".into(),
        assumptions: vec!["total ≥ 0".into(), "percent between 0 and 100".into()],
        statement: Some("statement.txt".into()),
        pin: None,
        version: None,
        tool: tool.into(),
        version_args: vec![],
        command: command.into(),
        sources: vec!["proof.rs".into()],
        escape_hatches: vec!["admit".into(), "assume".into(), "external_body".into()],
        proves: vec![],
        inputs: vec![],
    }
}

#[test]
fn a_missing_tool_is_detected_and_reported_as_unavailable() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let empty = tempfile::tempdir().unwrap();
    let r = rule(
        Method::Proof,
        "verus-not-installed",
        "verus-not-installed proof.rs",
    );
    let record = formal::check_with_path(
        data.path(),
        "run-1",
        dir.path(),
        &r,
        None,
        Some(empty.path().as_os_str()),
    )
    .unwrap();
    assert_eq!(record.verdict, Verdict::ToolUnavailable);
    assert_eq!(record.verdict.detail(), "Tool not available");
    assert_eq!(record.verdict.label(), "Not verified");
    assert!(record.explanation.contains("not installed"));
    assert!(record.evidence.is_none(), "nothing ran");
    assert_eq!(
        formal::load_records(data.path(), "run-1").unwrap()["i1"],
        record
    );
}

#[test]
fn examples_are_never_reported_as_a_proof() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("statement.txt"), "discount(t, p) >= 0").unwrap();
    let r = rule(
        Method::Examples,
        "sh",
        "echo 'TAP version 13'; echo 'ok 1 - accepted a1'; echo 'ok 2 - rejected r1'; echo 1..2",
    );
    let record = formal::check(data.path(), "run-1", dir.path(), &r, None).unwrap();
    assert_eq!(record.verdict, Verdict::ExamplesHold);
    assert_eq!((record.examples_passed, record.examples_total), (2, 2));
    assert!(record.covers.contains("not a proof"), "{}", record.covers);
    assert!(record
        .statement_pin
        .as_deref()
        .unwrap()
        .starts_with("sha256:"));
    assert!(record.evidence.as_ref().unwrap().exists());
}

struct VerusProject {
    root: tempfile::TempDir,
    project: std::path::PathBuf,
}
impl VerusProject {
    fn path(&self) -> &Path {
        &self.project
    }
}

/// A project with a stand-in for the recognized verifier (`verus`): it prints a
/// version for `--version` and Verus's own results line otherwise.
fn verus_project(results: &str) -> VerusProject {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    let dir = VerusProject { root, project };
    std::fs::create_dir(dir.path()).unwrap();
    let verus = dir.root.path().join("verus");
    std::fs::write(
        &verus,
        format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'Verus 0.2026.12.1'; exit 0; fi\n{results}\n"
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&verus, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(dir.path().join("statement.txt"), "discount(t, p) >= 0").unwrap();
    std::fs::write(
        dir.path().join("proof.rs"),
        "verus! {\nproof fn p() { }\n}\n",
    )
    .unwrap();
    dir
}

/// A proof rule that has everything a recognized verifier needs.
fn verus_rule(dir: &Path) -> formal::Rule {
    let hash = super::sha256(&std::fs::read(dir.join("statement.txt")).unwrap());
    let mut r = rule(Method::Proof, "../verus", "../verus proof.rs");
    r.pin = Some(hash.trim_start_matches("sha256:")[..16].to_string());
    r.version = Some("0.2026".into());
    r.version_args = vec!["--version".into()];
    r.proves = vec!["p".into()];
    r
}

const VERUS_OK: &str = "echo 'verification results:: 1 verified, 0 errors'";

#[test]
fn a_recognized_verifier_with_everything_pinned_is_proved_for_the_model() {
    let data = tempfile::tempdir().unwrap();
    let dir = verus_project(VERUS_OK);
    let r = verus_rule(dir.path());
    let record = formal::check(data.path(), "run-1", dir.path(), &r, None).unwrap();
    assert_eq!(record.verdict, Verdict::Proved, "{}", record.explanation);
    assert_eq!(record.verdict.label(), "Proved for the model");
    assert_eq!(record.verdict.outcome(), super::ticket::Outcome::Pass);
    assert_eq!(record.tool_version.as_deref(), Some("Verus 0.2026.12.1"));
    assert!(record.statement_pin.is_some());
    assert!(
        record.covers.contains("Every input that meet"),
        "{}",
        record.covers
    );
}

#[test]
fn a_proof_with_an_escape_hatch_is_not_proved() {
    let data = tempfile::tempdir().unwrap();
    let dir = verus_project(VERUS_OK);
    std::fs::write(
        dir.path().join("proof.rs"),
        "verus! {\n// admit is mentioned in a comment only\nproof fn p() { admit(); }\n}\n",
    )
    .unwrap();
    let r = verus_rule(dir.path());
    let record = formal::check(data.path(), "run-1", dir.path(), &r, None).unwrap();
    assert_eq!(record.verdict, Verdict::NotProved);
    assert_eq!(record.escape_hatches, ["proof.rs:3: admit"]);
    assert_eq!(record.verdict.label(), "Not verified");
}

#[test]
fn a_verifier_that_refuses_is_not_proved_and_says_why() {
    let data = tempfile::tempdir().unwrap();
    let dir = verus_project("echo 'error: postcondition not satisfied' >&2; exit 1");
    let r = verus_rule(dir.path());
    let record = formal::check(data.path(), "run-1", dir.path(), &r, None).unwrap();
    assert_eq!(record.verdict, Verdict::NotProved);
    assert!(
        record.explanation.contains("postcondition not satisfied"),
        "{}",
        record.explanation
    );
}

#[test]
fn what_a_proof_lacks_is_not_verified_and_the_command_is_not_trusted() {
    let data = tempfile::tempdir().unwrap();
    let dir = verus_project(VERUS_OK);
    let good = verus_rule(dir.path());
    let missing = |mutate: &dyn Fn(&mut formal::Rule), needle: &str| {
        let mut r = good.clone();
        mutate(&mut r);
        let record = formal::check(data.path(), "run-1", dir.path(), &r, None).unwrap();
        assert_eq!(
            record.verdict,
            Verdict::NotVerified,
            "{needle}: {record:#?}"
        );
        assert!(
            record.explanation.contains(needle),
            "{}",
            record.explanation
        );
        assert_eq!(record.verdict.outcome(), super::ticket::Outcome::Blocked);
        assert!(
            record.evidence.is_none(),
            "{needle}: the command must not run"
        );
    };
    missing(&|r| r.statement = None, "no statement file");
    missing(
        &|r| r.statement = Some("gone.txt".into()),
        "missing or unreadable",
    );
    missing(&|r| r.pin = None, "not pinned to the approved contract");
    missing(
        &|r| r.pin = Some("0123456789abcdef".into()),
        "changed after approval",
    );
    missing(&|r| r.version = Some("9.9".into()), "not the `9.9`");
    missing(&|r| r.version_args = vec![], "could not be read");
    missing(&|r| r.sources = vec![], "no source");

    // The tool ran but never said its obligations were resolved.
    for (results, needle) in [
        ("echo done", "did not report its obligations"),
        (
            "echo 'verification results:: 0 verified, 0 errors'",
            "unresolved",
        ),
        (
            "echo 'verification results:: 2 verified, 1 errors'",
            "unresolved",
        ),
    ] {
        let dir = verus_project(results);
        let r = verus_rule(dir.path());
        let record = formal::check(data.path(), "run-1", dir.path(), &r, None).unwrap();
        assert_eq!(record.verdict, Verdict::NotVerified, "{results}");
        assert!(
            record.explanation.contains(needle),
            "{}",
            record.explanation
        );
    }
}

#[test]
fn a_changed_statement_after_the_pin_is_not_proved() {
    let data = tempfile::tempdir().unwrap();
    let dir = verus_project(VERUS_OK);
    let r = verus_rule(dir.path());
    std::fs::write(dir.path().join("statement.txt"), "1 = 2").unwrap();
    let record = formal::check(data.path(), "run-1", dir.path(), &r, None).unwrap();
    assert_eq!(record.verdict, Verdict::NotVerified);
}

#[test]
fn the_false_claim_with_a_missing_statement_is_not_verified_not_proved() {
    // The investigation's case: a rule that claims `1 = 2`, whose statement
    // file does not exist, checked by a generic tool whose command only
    // prints text and exits 0.
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut r = rule(Method::Proof, "sh", "printf 'sin verificador'");
    r.id = "demo".into();
    r.claim = "1 = 2".into();
    r.assumptions = vec![];
    r.statement = Some("enunciado-ausente".into());
    r.sources = vec![];
    r.version_args = vec!["-c".into(), "echo simulada".into()];
    let record = formal::check(data.path(), "run-1", dir.path(), &r, None).unwrap();
    assert_eq!(record.verdict, Verdict::NotVerified, "{record:#?}");
    assert_eq!(record.verdict.label(), "Not verified");
    assert!(record.statement_pin.is_none());
    assert!(
        record.evidence.is_none(),
        "the generic command must not run"
    );
}

#[test]
fn a_generic_command_that_exits_zero_never_proves_anything() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("statement.txt"), "discount(t, p) >= 0").unwrap();
    std::fs::write(dir.path().join("proof.rs"), "fn p() {}\n").unwrap();
    // Everything else is in place: statement, pin, version, sources. Only the
    // tool is not a recognized verifier.
    let mut r = rule(
        Method::Proof,
        "sh",
        "echo 'verification results:: 9 verified, 0 errors'",
    );
    r.pin = Some(
        super::sha256(&std::fs::read(dir.path().join("statement.txt")).unwrap())
            .trim_start_matches("sha256:")[..16]
            .to_string(),
    );
    r.version_args = vec!["-c".into(), "echo sh".into()];
    let record = formal::check(data.path(), "run-1", dir.path(), &r, None).unwrap();
    assert_eq!(record.verdict, Verdict::CommandCompleted, "{record:#?}");
    assert_eq!(record.verdict.label(), "Command completed");
    assert_eq!(record.verdict.outcome(), super::ticket::Outcome::Blocked);
    assert!(record.explanation.contains("not a recognized verifier"));

    // And a rule that requires proof stays unsatisfied with it.
    let row = super::delivery::FormalRow {
        rule: r.id.clone(),
        requirement: r.requirement.clone(),
        claim: r.claim.clone(),
        assumptions: vec![],
        level: r.level,
        method: r.method,
        tool: r.tool.clone(),
        tool_available: Some(true),
        tool_version: None,
        verdict: Some(record.verdict),
        explanation: record.explanation.clone(),
        covers: record.covers.clone(),
        examples: (0, 0),
        evidence: None,
        stale: false,
        version_args: r.version_args.clone(),
        command: r.command.clone(),
        approval: String::new(),
        allowed: true,
    };
    assert!(!row.satisfied());
    assert_eq!(row.result(), "Command completed");
    assert!(row.problem().is_some());
    let proved = super::delivery::FormalRow {
        verdict: Some(Verdict::Proved),
        ..row.clone()
    };
    assert!(proved.satisfied());
    assert_eq!(proved.result(), "Proved for the model");
}

#[test]
fn examples_need_cases_that_ran_and_the_labels_are_the_four_outcomes() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("statement.txt"), "x").unwrap();
    // The command exits 0 and reports no example at all.
    let r = rule(Method::Examples, "sh", "echo 'all fine'");
    let record = formal::check(data.path(), "run-1", dir.path(), &r, None).unwrap();
    assert_eq!(record.verdict, Verdict::CommandCompleted);
    // A libtest-style listing that ran no example is blocked by the runner.
    let r = rule(
        Method::Examples,
        "sh",
        "echo 'running 0 tests'; echo 'test result: ok. 0 passed; 0 failed'",
    );
    let record = formal::check(data.path(), "run-1", dir.path(), &r, None).unwrap();
    assert_eq!(record.verdict, Verdict::Blocked);
    assert_eq!(record.verdict.label(), "Not verified");
    for (verdict, label) in [
        (Verdict::ExamplesHold, "Examples passed"),
        (Verdict::CommandCompleted, "Command completed"),
        (Verdict::Proved, "Proved for the model"),
        (Verdict::NotVerified, "Not verified"),
        (Verdict::ToolUnavailable, "Not verified"),
        (Verdict::NotProved, "Not verified"),
    ] {
        assert_eq!(verdict.label(), label);
    }
}

// ----- the app fixture's controlled battery ---------------------------------

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn fixture_project() -> Option<tempfile::TempDir> {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../traziel-gpui/tests/fixtures/engineering-workflow/project");
    if !source.exists() {
        return None;
    }
    let dir = tempfile::tempdir().unwrap();
    copy_dir(&source, dir.path());
    std::fs::create_dir_all(dir.path().join("switches")).unwrap();
    Some(dir)
}

fn on_path(tool: &str) -> bool {
    formal::find_tool(tool, Path::new("."), std::env::var_os("PATH").as_deref()).is_some()
}

#[test]
fn fixture_node_battery_fails_with_the_switch_and_passes_on_repeat() {
    let Some(dir) = fixture_project() else { return };
    if !on_path("node") {
        eprintln!("node is not installed; the TAP fixture battery was not run");
        return;
    }
    let data = tempfile::tempdir().unwrap();
    let check = command(
        "node-unit",
        "node --test --test-reporter=tap tests/discount.test.mjs",
        &["src", "tests", "switches"],
    );
    let switch = "switchable: fails while switches/fail exists";
    std::fs::write(dir.path().join("switches/fail"), "").unwrap();
    let failed = run(
        data.path(),
        request(dir.path(), check.clone(), Selection::All),
        |_| {},
    );
    assert_eq!(failed.format, Format::Tap);
    assert_eq!(failed.state, CaseState::Fail, "{failed:#?}");
    let names: Vec<_> = failed
        .cases
        .iter()
        .map(|c| (c.name.as_str(), c.state))
        .collect();
    assert_eq!(
        names,
        [
            ("discount › applies ten percent", CaseState::Pass),
            ("discount › never negative", CaseState::Pass),
            ("rounds to whole cents", CaseState::Pass),
            (switch, CaseState::Fail),
            ("slow: waits while switches/slow exists", CaseState::Pass),
        ]
    );
    assert!(failed.cases[3]
        .failure
        .as_deref()
        .unwrap()
        .contains("delete it"));

    std::fs::remove_file(dir.path().join("switches/fail")).unwrap();
    let again = run(
        data.path(),
        request(dir.path(), check, Selection::Case(switch.into())),
        |_| {},
    );
    assert_eq!(again.scope, Scope::Case(switch.into()));
    // `switches` is a declared input and it changed: the repeated test passes
    // but the others ran on the old inputs, so the repeat is diagnostic.
    let repeated = again.cases.iter().find(|c| c.name == switch).unwrap();
    assert_eq!(repeated.state, CaseState::Pass, "{again:#?}");
    assert_eq!(again.state, CaseState::Blocked, "{again:#?}");
    assert_eq!(again.cases.iter().filter(|c| !c.group).count(), 5);
    // The whole check on the new inputs is what validates.
    let full = run(
        data.path(),
        request(
            dir.path(),
            command(
                "node-unit",
                "node --test --test-reporter=tap tests/discount.test.mjs",
                &["src", "tests", "switches"],
            ),
            Selection::All,
        ),
        |_| {},
    );
    assert_eq!(full.state, CaseState::Pass, "{full:#?}");
}

#[test]
fn fixture_rust_battery_reports_libtest_cases_and_the_totals_group() {
    let Some(dir) = fixture_project() else { return };
    let data = tempfile::tempdir().unwrap();
    if on_path("rustc") {
        let check = command(
            "rust-unit",
            "mkdir -p target && rustc --edition 2021 --test -o target/unit-tests tests/unit.rs && ./target/unit-tests --test-threads=1",
            &["tests/unit.rs"],
        );
        let record = run(
            data.path(),
            request(dir.path(), check, Selection::All),
            |_| {},
        );
        assert_eq!(record.format, Format::Libtest, "{record:#?}");
        assert_eq!(record.state, CaseState::Pass);
        let states: Vec<_> = record
            .cases
            .iter()
            .map(|c| (c.name.as_str(), c.state))
            .collect();
        assert_eq!(
            states,
            [
                ("tests::never_below_zero", CaseState::Pass),
                ("tests::sweep", CaseState::Skipped),
                ("tests::ten_percent", CaseState::Pass),
            ]
        );
    } else {
        eprintln!("rustc is not on PATH; the libtest fixture battery was not run");
    }
    let links = command("links", "sh scripts/links.sh", &["docs", "scripts"]);
    let record = run(
        data.path(),
        request(dir.path(), links, Selection::All),
        |_| {},
    );
    assert_eq!(record.format, Format::Totals);
    assert_eq!(record.state, CaseState::Pass);
    assert!(record.cases[0].group && record.cases[0].label.contains("4 passed, 0 failed"));
}

#[test]
fn fixture_formal_rules_give_examples_and_a_real_tool_check() {
    let Some(dir) = fixture_project() else { return };
    let rules: Vec<formal::Rule> =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("formal.json")).unwrap())
            .unwrap();
    let data = tempfile::tempdir().unwrap();
    let examples = rules.iter().find(|r| r.id == "i1-examples").unwrap();
    if on_path("node") {
        let record = formal::check(data.path(), "run-1", dir.path(), examples, None).unwrap();
        assert_eq!(record.verdict, Verdict::ExamplesHold, "{record:#?}");
        assert_eq!((record.examples_passed, record.examples_total), (5, 5));
    }
    let proof = rules.iter().find(|r| r.id == "i1-proof").unwrap();
    let record = formal::check(data.path(), "run-1", dir.path(), proof, None).unwrap();
    if on_path("verus") {
        assert_ne!(record.verdict, Verdict::ToolUnavailable);
    } else {
        assert_eq!(record.verdict, Verdict::ToolUnavailable);
    }
}

// ----- reliability: the final verdict ----------------------------------------
//
// Cases reproduced from the investigation (informe.md sections 1 and 4), each
// asserting the CORRECT outcome, with the positive controls beside them.

/// Runs `cmd` as a check in a fresh project directory (no declared inputs
/// unless `inputs` names them) and returns the finished record.
fn verdict_of(cmd: &str, inputs: &[&str], timeout: Option<Duration>) -> CheckRun {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a"), "1").unwrap();
    let mut req = request(dir.path(), command("c", cmd, inputs), Selection::All);
    req.timeout = timeout;
    req.force = true;
    run(data.path(), req, |_| {})
}

#[test]
fn zero_executed_tests_are_blocked_for_a_test_runner_and_fine_for_a_build() {
    // real_zero: the filter matched nothing; libtest says "running 0 tests".
    let zero = "printf 'running 0 tests\\n\\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 7 filtered out; finished in 0.00s\\n'";
    let record = verdict_of(zero, &[], None);
    assert_eq!(record.format, Format::Libtest);
    assert_eq!(record.exit_code, Some(0), "the process itself succeeded");
    assert_eq!(record.state, CaseState::Blocked, "{record:#?}");
    assert_eq!(record.executed(), 0);
    assert!(record.ran_no_tests());
    assert!(record.detail().unwrap().contains("0 executed"));
    assert!(record.cases[0].label.contains("0 executed"));
    assert!(record.cases[0]
        .failure
        .as_deref()
        .unwrap()
        .contains("0 tests executed"));
    assert_eq!(record.outcome(), Some(super::ticket::Outcome::Blocked));

    // The same with only the totals line (no `running` header).
    for line in ["Ran 0 tests in 0.000s", "0 passed, 0 failed"] {
        let record = verdict_of(&format!("echo '{line}'"), &[], None);
        assert_eq!(record.state, CaseState::Blocked, "{line}: {record:#?}");
    }

    // A build, lint or compile command prints no test list and has no cases:
    // it passes on its exit status.
    for build in [
        "echo 'Compiling demo v0.1.0'; echo 'Finished dev'",
        "true",
        "echo '2 passed, 0 failed'",
    ] {
        let record = verdict_of(build, &[], None);
        assert_eq!(record.format, Format::Totals);
        assert_eq!(record.state, CaseState::Pass, "{build}: {record:#?}");
        assert_eq!(record.detail(), None);
    }
}

#[test]
fn positive_controls_one_test_passes_one_fails_a_listing_with_tests_passes() {
    let one = "printf 'running 1 test\\ntest prueba_correcta ... ok\\n\\ntest result: ok. 1 passed; 0 failed\\n'";
    let record = verdict_of(one, &[], None);
    assert_eq!(record.state, CaseState::Pass);
    assert_eq!(record.executed(), 1);
    let fail = "printf 'running 1 test\\ntest prueba_fallida ... FAILED\\n\\ntest result: FAILED. 0 passed; 1 failed\\n'; exit 101";
    let record = verdict_of(fail, &[], None);
    assert_eq!(record.state, CaseState::Fail);
    assert_eq!(record.exit_code, Some(101));
    // ok: a plain report line; failure; duplicate name; passing but exit 1.
    assert_eq!(
        verdict_of("printf 'test reserva ... ok\\n'", &[], None).state,
        CaseState::Pass
    );
    assert_eq!(
        verdict_of("printf 'test reserva ... FAILED\\n'; exit 1", &[], None).state,
        CaseState::Fail
    );
    let dupe = verdict_of(
        "printf 'test reserva ... FAILED\\ntest reserva ... ok\\n'",
        &[],
        None,
    );
    assert_eq!(
        dupe.state,
        CaseState::Fail,
        "a failure is never hidden by a later ok"
    );
    assert_eq!(dupe.cases.len(), 2);
    let exit1 = verdict_of("printf 'test reserva ... ok\\n'; exit 1", &[], None);
    assert_eq!(exit1.state, CaseState::Fail);
    assert!(exit1
        .cases
        .iter()
        .any(|c| c.group && c.state == CaseState::Fail));
}

#[test]
fn real_libtest_binary_controls_and_a_filter_that_finds_nothing() {
    if !on_path("rustc") {
        eprintln!("rustc is not on PATH; the real libtest binary was not built");
        return;
    }
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("suite.rs"),
        "#[test]\nfn prueba_correcta() { assert_eq!(2 + 2, 4); }\n#[test]\nfn prueba_fallida() { assert_eq!(2 + 2, 5); }\n",
    )
    .unwrap();
    let built = std::process::Command::new("rustc")
        .args(["--edition", "2021", "--test", "suite.rs", "-o", "suite"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    let check = |name: &str, cmd: &str| {
        let mut req = request(dir.path(), command(name, cmd, &["suite"]), Selection::All);
        req.force = true;
        run(data.path(), req, |_| {})
    };
    let zero = check("real_zero", "./suite filtro_inexistente");
    assert_eq!(zero.state, CaseState::Blocked, "{zero:#?}");
    assert_eq!(zero.executed(), 0);
    assert_eq!(
        check("real_one", "./suite prueba_correcta").state,
        CaseState::Pass
    );
    let fail = check("real_fail", "./suite prueba_fallida");
    assert_eq!(fail.state, CaseState::Fail);
    assert_eq!(fail.exit_code, Some(101));
    // Both together: one fails, so the check fails.
    assert_eq!(check("both", "./suite").state, CaseState::Fail);
}

#[test]
fn a_timeout_after_a_pass_keeps_the_case_blocks_the_check_and_is_never_reused() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a"), "1").unwrap();
    let check = command(
        "timeout",
        "echo run >> runs.log; printf 'test reserva ... ok\\n'; sleep 30",
        &["a"],
    );
    let mut req = request(dir.path(), check.clone(), Selection::All);
    req.timeout = Some(Duration::from_millis(400));
    let first = run(data.path(), req.clone(), |_| {});
    assert_eq!(first.state, CaseState::Blocked, "{first:#?}");
    assert_eq!(first.ended, ProcessEnd::TimedOut);
    assert_eq!(first.exit_code, None);
    let reserva = first.cases.iter().find(|c| c.name == "reserva").unwrap();
    assert_eq!(
        reserva.state,
        CaseState::Pass,
        "the individual case is kept"
    );
    assert!(first.cases.iter().any(|c| c.group
        && c.state == CaseState::Blocked
        && c.failure.as_deref().unwrap().contains("time limit")));
    assert!(first.detail().unwrap().contains("time limit"));
    assert!(!first.reusable_for(&req.fingerprint, &check.command));
    assert_eq!(first.outcome(), Some(super::ticket::Outcome::Blocked));

    // The next ask runs the command again instead of reusing it.
    req.force = false;
    let second = run(data.path(), req, |_| {});
    assert!(!second.reused);
    assert_eq!(runs(dir.path()), 2);
    assert_eq!(second.state, CaseState::Blocked);
}

#[test]
fn a_timeout_without_any_case_is_blocked() {
    let record = verdict_of("sleep 30", &[], Some(Duration::from_millis(300)));
    assert_eq!(record.state, CaseState::Blocked);
    assert_eq!(record.ended, ProcessEnd::TimedOut);
    assert_eq!(record.exit_code, None);
}

#[test]
fn a_failing_case_before_a_timeout_stays_a_failure() {
    let record = verdict_of(
        "printf 'test a ... FAILED\\n'; sleep 30",
        &[],
        Some(Duration::from_millis(300)),
    );
    assert_eq!(record.state, CaseState::Fail);
    assert_eq!(record.ended, ProcessEnd::TimedOut);
}

#[test]
fn cancelling_after_a_pass_is_cancelled_without_an_exit_and_never_reused() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a"), "1").unwrap();
    let check = command(
        "cancel",
        "echo run >> runs.log; printf 'test reserva ... ok\\n'; [ $(wc -l < runs.log) -gt 1 ] || sleep 30",
        &["a"],
    );
    let mut req = request(dir.path(), check.clone(), Selection::All);
    req.force = true;
    let (events, sink) = collect();
    let handle = start(data.path(), req.clone(), sink);
    // Wait for the pass the runner really reported, then cancel.
    let waited = Instant::now();
    loop {
        let passed = events.lock().unwrap().iter().any(|e| {
            matches!(e, RunEvent::Case { case, .. } if case.name == "reserva" && case.state == CaseState::Pass)
        });
        if passed {
            break;
        }
        assert!(
            waited.elapsed() < Duration::from_secs(20),
            "no pass reported"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    handle.cancel();
    let record = handle.join();
    assert_eq!(record.state, CaseState::Cancelled, "{record:#?}");
    assert_eq!(record.ended, ProcessEnd::Cancelled);
    assert_eq!(record.exit_code, None);
    assert_eq!(
        record
            .cases
            .iter()
            .find(|c| c.name == "reserva")
            .unwrap()
            .state,
        CaseState::Pass
    );
    assert!(!record.reusable_for(&req.fingerprint, &check.command));
    req.force = false;
    let again = run(data.path(), req, |_| {});
    assert!(!again.reused, "a cancelled run is not reused");
    assert_eq!(runs(dir.path()), 2);
}

#[test]
fn tap_plans_are_respected_and_a_bail_out_aborts() {
    // tap_partial: the plan announces two and one result arrives.
    let partial = verdict_of(
        "printf 'TAP version 13\\n1..2\\nok 1 - reserva\\n'",
        &[],
        None,
    );
    assert_eq!(partial.state, CaseState::Blocked, "{partial:#?}");
    assert!(partial.incomplete.as_deref().unwrap().contains("1..2"));
    assert!(partial.incomplete.as_deref().unwrap().contains("1 result"));
    assert_eq!(partial.exit_code, Some(0));
    assert_eq!(
        partial
            .cases
            .iter()
            .find(|c| c.name == "reserva")
            .unwrap()
            .state,
        CaseState::Pass
    );
    assert!(partial.detail().unwrap().contains("incomplete"));
    assert!(!partial.reusable_for("sha256:x", "c"));

    // The plan may come at the end.
    let late = verdict_of(
        "printf 'TAP version 13\\nok 1 - reserva\\n1..2\\n'",
        &[],
        None,
    );
    assert_eq!(late.state, CaseState::Blocked);

    // tap_bail: the suite is interrupted.
    let bail = verdict_of(
        "printf 'TAP version 13\\nok 1 - reserva\\nBail out! offline\\n'",
        &[],
        None,
    );
    assert_eq!(bail.state, CaseState::Blocked, "{bail:#?}");
    assert!(bail
        .incomplete
        .as_deref()
        .unwrap()
        .contains("bailed out: offline"));

    // tap_full: control. The plan is met.
    let full = verdict_of(
        "printf 'TAP version 13\\n1..2\\nok 1 - reserva\\nok 2 - boton\\n'",
        &[],
        None,
    );
    assert_eq!(full.state, CaseState::Pass, "{full:#?}");
    assert_eq!(full.cases.len(), 2);
    assert_eq!(full.incomplete, None);
    // A plan of zero with a skip is a skipped suite, not a truncated one.
    let none = verdict_of(
        "printf 'TAP version 13\\n1..0 # SKIP nothing to do\\n'",
        &[],
        None,
    );
    assert_eq!(none.incomplete, None);
}

#[test]
fn a_tap_plan_is_checked_at_every_level() {
    // The top level is complete (two results, plan 1..2) but the subtest
    // announces three and reports two.
    let mut p = Parser::default();
    feed(
        &mut p,
        "TAP version 13\n# Subtest: suite\n    ok 1 - one\n    ok 2 - two\n    1..3\nok 1 - suite\n# Subtest: other\nok 2 - other\n1..2\n",
    );
    let (state, _, incomplete) = p.finish_run("tap", &End::Exited(Some(0)));
    assert_eq!(state, CaseState::Blocked);
    let why = incomplete.unwrap();
    assert!(why.contains("1..3") && why.contains("suite"), "{why}");
    assert!(!why.contains("1..2 "), "the top level is complete: {why}");

    // Node's own report (plans at each level, all met) stays a pass.
    let mut p = Parser::default();
    feed(
        &mut p,
        "TAP version 13\n# Subtest: a\n    ok 1 - x\n    1..1\nok 1 - a\n1..1\n",
    );
    let (state, _, incomplete) = p.finish_run("tap", &End::Exited(Some(0)));
    assert_eq!((state, incomplete), (CaseState::Pass, None));
}

#[test]
fn the_registry_history_and_the_state_agree_on_the_final_verdict() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a"), "1").unwrap();
    let mut req = request(
        dir.path(),
        command("t", "printf 'TAP version 13\\n1..2\\nok 1 - x\\n'", &["a"]),
        Selection::All,
    );
    req.run = "agree".into();
    let record = run(data.path(), req, |_| {});
    let registry = load_registry(data.path(), "agree").unwrap();
    assert_eq!(registry.checks["t"], record);
    let entry = registry.history.last().unwrap();
    assert_eq!(entry.state, record.state);
    assert_eq!(entry.state, CaseState::Blocked);
    assert_eq!(entry.incomplete, record.incomplete);
    assert!(entry.failed.iter().any(|n| n.contains("incomplete")));
}

// ----- single-test repeats ------------------------------------------------------

const SINGLE_SH: &str = "if [ $# -eq 0 ]; then echo 'test a ... FAILED'; echo 'test b ... ok'; else echo 'test a ... ok'; fi; exit 1";

#[test]
fn a_repeat_whose_process_failed_keeps_the_failure_when_combined() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("suite.sh"), SINGLE_SH).unwrap();
    let check = command("single", "sh suite.sh", &["suite.sh"]);
    let mut req = request(dir.path(), check, Selection::All);
    let full = run(data.path(), req.clone(), |_| {});
    assert_eq!(full.state, CaseState::Fail);
    assert_eq!(full.cases.len(), 2);

    // Repeat `a`: it reports ok but the process exits 1.
    req.selection = Selection::Case("a".into());
    let again = run(data.path(), req, |_| {});
    assert_eq!(again.scope, Scope::Case("a".into()));
    assert_eq!(again.exit_code, Some(1));
    assert_eq!(
        again.cases.iter().find(|c| c.name == "a").unwrap().state,
        CaseState::Pass,
        "the individual case keeps what the runner said"
    );
    assert_eq!(again.state, CaseState::Fail, "{again:#?}");
    assert!(again
        .cases
        .iter()
        .any(|c| c.group && c.state == CaseState::Fail && c.name.contains("repeat of a")));
    assert!(again.outcome() == Some(super::ticket::Outcome::Fail));
    let log = std::fs::read_to_string(&again.evidence).unwrap();
    assert!(log.contains("Fail"), "{log}");
}

#[test]
fn a_clean_repeat_after_a_failed_repeat_clears_that_repeats_failure() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    // `a` fails the first time; a repeat exits 1 once, then 0.
    std::fs::write(
        dir.path().join("suite.sh"),
        "if [ $# -eq 0 ]; then echo 'test a ... FAILED'; echo 'test b ... ok'; exit 1; fi\necho 'test a ... ok'\nif [ -f once ]; then exit 0; fi\ntouch once; exit 1\n",
    )
    .unwrap();
    let check = command("single", "sh suite.sh", &["suite.sh"]);
    let mut req = request(dir.path(), check, Selection::All);
    run(data.path(), req.clone(), |_| {});
    req.selection = Selection::Case("a".into());
    let bad = run(data.path(), req.clone(), |_| {});
    assert_eq!(bad.state, CaseState::Fail);
    let good = run(data.path(), req, |_| {});
    assert_eq!(good.exit_code, Some(0));
    assert_eq!(good.state, CaseState::Pass, "{good:#?}");
    assert!(!good.cases.iter().any(|c| c.name.contains("repeat of")));
}

#[test]
fn a_repeat_is_diagnostic_when_what_it_did_not_run_may_have_changed() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());
    std::fs::write(dir.path().join("fail-two"), "").unwrap();
    // `fail-two` IS a declared input here: fixing it changes the inputs.
    let check = command("unit", "sh fake.sh", &["fake.sh", "fail-two"]);
    let first = run(
        data.path(),
        request(dir.path(), check.clone(), Selection::All),
        |_| {},
    );
    assert_eq!(first.state, CaseState::Fail);
    std::fs::remove_file(dir.path().join("fail-two")).unwrap();
    let again = run(
        data.path(),
        request(dir.path(), check.clone(), Selection::Case("a::two".into())),
        |_| {},
    );
    let two = again.cases.iter().find(|c| c.name == "a::two").unwrap();
    assert_eq!(
        two.state,
        CaseState::Pass,
        "the repeated test itself passed"
    );
    assert_ne!(
        again.state,
        CaseState::Pass,
        "a repeat of one test cannot validate tests that ran on other inputs"
    );
    assert_eq!(again.state, CaseState::Blocked);
    assert!(again
        .incomplete
        .as_deref()
        .unwrap()
        .contains("run the whole check"));
    assert_eq!(
        again.fingerprint, first.fingerprint,
        "the record keeps the inputs of what was not repeated"
    );
    assert!(!again.reusable_for(
        &request(dir.path(), check.clone(), Selection::All).fingerprint,
        &check.command
    ));

    // The whole check on the new inputs is the validation.
    let full = run(
        data.path(),
        request(dir.path(), check, Selection::All),
        |_| {},
    );
    assert_eq!(full.state, CaseState::Pass);
}

#[test]
fn a_repeat_of_a_check_without_declared_inputs_is_never_a_full_validation() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());
    std::fs::write(dir.path().join("fail-two"), "").unwrap();
    let check = command("unit", "sh fake.sh", &[]);
    run(
        data.path(),
        request(dir.path(), check.clone(), Selection::All),
        |_| {},
    );
    std::fs::remove_file(dir.path().join("fail-two")).unwrap();
    let again = run(
        data.path(),
        request(dir.path(), check, Selection::Case("a::two".into())),
        |_| {},
    );
    assert_eq!(again.state, CaseState::Blocked, "{again:#?}");
}

#[test]
fn a_repeat_cannot_repair_a_run_that_was_stopped() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("suite.sh"),
        "echo 'test a ... ok'; if [ $# -eq 0 ]; then sleep 30; fi",
    )
    .unwrap();
    let check = command("slow", "sh suite.sh", &["suite.sh"]);
    let mut req = request(dir.path(), check, Selection::All);
    req.timeout = Some(Duration::from_millis(400));
    let first = run(data.path(), req.clone(), |_| {});
    assert_eq!(first.state, CaseState::Blocked);
    req.selection = Selection::Case("a".into());
    let again = run(data.path(), req, |_| {});
    assert_eq!(again.state, CaseState::Blocked, "{again:#?}");
}

// ----- the cache --------------------------------------------------------------

/// A check whose command is `grep -q 1 <input>`: it passes while the input
/// holds a 1.
fn cached_run(data: &Path, dir: &Path, input: &str, force: bool) -> CheckRun {
    let check = command("cache", &format!("grep -q 1 {input}"), &[input]);
    let mut req = request(dir, check, Selection::All);
    req.force = force;
    run(data, req, |_| {})
}

#[test]
fn a_direct_file_change_invalidates_the_cached_pass() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a"), "1").unwrap();
    let first = cached_run(data.path(), dir.path(), "a", false);
    assert_eq!(first.state, CaseState::Pass);
    assert!(cached_run(data.path(), dir.path(), "a", false).reused);
    std::fs::write(dir.path().join("a"), "0").unwrap();
    let after = cached_run(data.path(), dir.path(), "a", false);
    assert!(!after.reused);
    assert_eq!(after.state, CaseState::Fail);
}

#[cfg(unix)]
#[test]
fn a_symlinked_input_is_resolved_so_a_change_of_its_target_is_seen() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a"), "1").unwrap();
    std::os::unix::fs::symlink("a", dir.path().join("b")).unwrap();
    let first = cached_run(data.path(), dir.path(), "b", false);
    assert_eq!(first.state, CaseState::Pass);
    assert!(known_fingerprint(&first.fingerprint));
    assert!(
        cached_run(data.path(), dir.path(), "b", false).reused,
        "unchanged target: reused"
    );
    // The target changes; the link does not.
    std::fs::write(dir.path().join("a"), "0").unwrap();
    let after = cached_run(data.path(), dir.path(), "b", false);
    assert!(
        !after.reused,
        "the changed target must not reuse the old pass"
    );
    assert_eq!(after.state, CaseState::Fail);
    assert_ne!(after.fingerprint, first.fingerprint);
    // Forced runs agree.
    assert_eq!(
        cached_run(data.path(), dir.path(), "b", true).state,
        CaseState::Fail
    );
}

#[cfg(unix)]
#[test]
fn a_symlinked_directory_is_hashed_through_the_link() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("real")).unwrap();
    std::fs::write(dir.path().join("real/f"), "1").unwrap();
    std::os::unix::fs::symlink("real", dir.path().join("linked")).unwrap();
    let check = command("c", "true", &["linked"]);
    let before = input_fingerprint(dir.path(), &check);
    assert!(known_fingerprint(&before));
    assert_eq!(before, input_fingerprint(dir.path(), &check), "stable");
    std::fs::write(dir.path().join("real/f"), "2").unwrap();
    let after = input_fingerprint(dir.path(), &check);
    assert!(known_fingerprint(&after));
    assert_ne!(before, after);
}

#[cfg(unix)]
#[test]
fn inputs_that_cannot_be_known_disable_reuse() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret"), "1").unwrap();
    std::fs::write(dir.path().join("a"), "1").unwrap();
    let unknown = |input: &str| {
        let fp = input_fingerprint(dir.path(), &command("c", "true", &[input]));
        let again = input_fingerprint(dir.path(), &command("c", "true", &[input]));
        let unknown = !known_fingerprint(&fp);
        assert_eq!(
            fp != again,
            unknown,
            "{input}: only an unreusable fingerprint differs between two calls"
        );
        unknown
    };
    // A link to a file outside the project.
    std::os::unix::fs::symlink(outside.path().join("secret"), dir.path().join("out")).unwrap();
    assert!(unknown("out"));
    // A broken link, and a link loop.
    std::os::unix::fs::symlink("nowhere", dir.path().join("broken")).unwrap();
    assert!(unknown("broken"));
    std::os::unix::fs::symlink("loop2", dir.path().join("loop1")).unwrap();
    std::os::unix::fs::symlink("loop1", dir.path().join("loop2")).unwrap();
    assert!(unknown("loop1"));
    // A directory with a link out of the project inside it.
    std::fs::create_dir(dir.path().join("tree")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("secret"), dir.path().join("tree/leak"))
        .unwrap();
    assert!(unknown("tree"));
    // An unreadable file (when this user can be denied reading it).
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(dir.path().join("locked"), "1").unwrap();
    std::fs::set_permissions(
        dir.path().join("locked"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    if std::fs::read(dir.path().join("locked")).is_err() {
        assert!(unknown("locked"));
    }
    // No declared inputs.
    assert!(!known_fingerprint(&input_fingerprint(
        dir.path(),
        &command("c", "true", &[])
    )));
    // A plain file, a plain directory and a declared input that does not exist
    // are known.
    assert!(!unknown("a"));
    assert!(!unknown("tree/../a"));
    assert!(!unknown("not-there"));
}

#[cfg(unix)]
#[test]
fn an_unreadable_input_never_reuses_a_pass() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/f"), "1").unwrap();
    let check = command("c", "echo run >> runs.log; true", &["src"]);
    let first = run(
        data.path(),
        request(dir.path(), check.clone(), Selection::All),
        |_| {},
    );
    assert!(known_fingerprint(&first.fingerprint));
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(
        dir.path().join("src"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let denied = std::fs::read_dir(dir.path().join("src")).is_err();
    let second = run(
        data.path(),
        request(dir.path(), check, Selection::All),
        |_| {},
    );
    std::fs::set_permissions(
        dir.path().join("src"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    if denied {
        assert!(!second.reused);
        assert_eq!(runs(dir.path()), 2);
    }
}

// ----- verification findings: zero-test runners, formal hatches, per-ticket results

/// F3: known runners that print no per-test list say "nothing ran" in words.
#[test]
fn known_runners_that_report_zero_tests_never_pass() {
    for (name, cmd) in [
        (
            "go no tests",
            "printf 'ok  \\texample.com/p\\t0.002s [no tests to run]\\n'",
        ),
        (
            "go no files",
            "printf '?   \\texample.com/p\\t[no test files]\\n'",
        ),
        (
            "jest pass-with-no-tests",
            "printf 'No tests found, exiting with code 0\\n'",
        ),
        (
            "jest totals",
            "printf 'Test Suites: 0 total\\nTests:       0 total\\n' >&2",
        ),
        (
            "pytest nothing ran",
            "printf '============ no tests ran in 0.01s ============\\n'",
        ),
        ("pytest collected 0", "printf 'collected 0 items\\n'"),
        (
            "pytest exit 5",
            "printf 'collected 0 items\\n\\n============ no tests ran in 0.01s ============\\n'; exit 5",
        ),
        (
            "vitest",
            "printf 'No test files found, exiting with code 0\\n'",
        ),
    ] {
        let record = verdict_of(cmd, &[], None);
        assert_eq!(record.state, CaseState::Blocked, "{name}: {record:#?}");
        assert_eq!(
            record.outcome(),
            Some(super::ticket::Outcome::Blocked),
            "{name}"
        );
        assert!(
            record.cases[0].label.contains("0 executed"),
            "{name}: {}",
            record.cases[0].label
        );
        assert!(
            record.cases[0]
                .failure
                .as_deref()
                .unwrap()
                .contains("0 tests executed")
        );
    }
}

/// F3 controls: the same runners with tests that ran, and builds, still pass.
#[test]
fn runners_that_ran_tests_and_build_commands_still_pass_and_failures_still_fail() {
    for (name, cmd) in [
        ("go ok", "printf 'ok  \\texample.com/p\\t0.5s\\n'"),
        (
            "go: one package without files, one with tests",
            "printf '?   \\texample.com/a\\t[no test files]\\nok  \\texample.com/b\\t0.5s\\n'",
        ),
        ("jest", "printf 'Tests:       3 passed, 3 total\\n' >&2"),
        ("vitest", "printf ' Tests  3 passed (3)\\n'"),
        ("pytest", "printf '=== 3 passed in 0.02s ===\\n'"),
        ("build", "echo 'Compiling demo'; echo 'Finished dev'"),
    ] {
        let record = verdict_of(cmd, &[], None);
        assert_eq!(record.state, CaseState::Pass, "{name}: {record:#?}");
    }
    let failed = verdict_of("printf 'FAIL\\tp\\n' ; exit 1", &[], None);
    assert_eq!(failed.state, CaseState::Fail);
    // An exit 5 that prints no zero-count words stays what it was: a failure.
    assert_eq!(verdict_of("exit 5", &[], None).state, CaseState::Fail);
}

fn verus_hatch_rule(dir: &Path, hatches: &[&str]) -> formal::Rule {
    let mut r = verus_rule(dir);
    r.escape_hatches = hatches.iter().map(|h| h.to_string()).collect();
    r
}

/// F4: a recognized verifier is scanned for the protocol's list even when the
/// rule declares none, and comments and strings are read as Rust reads them.
#[test]
fn a_recognized_verifier_is_scanned_for_the_default_hatches_without_a_declared_list() {
    let data = tempfile::tempdir().unwrap();
    for (body, needle) in [
        ("proof fn p() { admit(); }", "admit"),
        ("proof fn p() { assume(false); }", "assume"),
        ("#[verifier::external_body]\nfn f() {}", "external_body"),
        ("#[verifier::external]\nfn f() {}", "external"),
        ("assume_specification[ f ](x: u8);", "assume_specification"),
        ("fn f() { unimplemented!() }", "unimplemented!"),
        ("proof fn p() { todo!() }", "todo!"),
        // An attribute that is not on the list of harmless ones is flagged.
        (
            "#[verifier::exec_allows_no_decreases_clause]\nfn f() {}",
            "verifier attribute",
        ),
        ("#[verifier(external)]\nfn f() {}", "external"),
        // `//` inside a string does not start a comment.
        ("proof fn p() { let s = \"//\"; admit(); }", "admit"),
        (
            "proof fn p() { let s = r#\"//\"#; assume(false); }",
            "assume",
        ),
        ("proof fn p() { let c = '\"'; admit(); }", "admit"),
        // A block comment that closes before the code.
        ("/* nothing */ proof fn p() { admit(); }", "admit"),
    ] {
        let dir = verus_project(VERUS_OK);
        std::fs::write(
            dir.path().join("proof.rs"),
            format!("verus! {{\n{body}\n}}\n"),
        )
        .unwrap();
        let r = verus_hatch_rule(dir.path(), &[]);
        let record = formal::check(data.path(), "run-1", dir.path(), &r, None).unwrap();
        assert_eq!(record.verdict, Verdict::NotProved, "{body}: {record:#?}");
        assert!(
            record.explanation.contains(needle)
                || record.escape_hatches.iter().any(|h| h.contains(needle)),
            "{body}: {record:#?}"
        );
        assert!(
            record.evidence.is_none(),
            "{body}: the verifier must not run"
        );
    }
}

#[test]
fn harmless_sources_and_comments_are_not_hatches_and_the_control_still_proves() {
    let data = tempfile::tempdir().unwrap();
    for body in [
        "// admit assume external_body in a line comment\nproof fn p() { }",
        "/* admit(); /* nested assume */ */ proof fn p() { }",
        "proof fn p() { let url = \"x\"; } // trailing admit",
        "#[verifier::opaque]\nspec fn s() -> bool { true }",
        "#[verifier::loop_isolation(false)]\nproof fn p() { }",
        "proof fn p<'a>(x: &'a u8) { }",
        "proof fn admitted() { }",
    ] {
        let dir = verus_project(VERUS_OK);
        std::fs::write(
            dir.path().join("proof.rs"),
            format!("verus! {{\n{body}\nproof fn p() {{ }}\n}}\n"),
        )
        .unwrap();
        let r = verus_hatch_rule(dir.path(), &[]);
        let record = formal::check(data.path(), "run-1", dir.path(), &r, None).unwrap();
        assert_eq!(record.verdict, Verdict::Proved, "{body}: {record:#?}");
    }
}

/// F4: an echoed OK line is not the verifier's result.
#[cfg(unix)]
#[test]
fn a_command_that_only_prints_the_verifiers_words_is_not_verified() {
    let data = tempfile::tempdir().unwrap();
    let dir = verus_project("echo 'verification results:: 0 verified, 1 errors'; exit 1");
    for command in [
        "echo 'verification results:: 1 verified, 0 errors'",
        "printf 'verification results:: 1 verified, 0 errors\\n'",
        // The tool is mentioned, but a shell runs something else around it.
        "../verus --version; echo 'verification results:: 1 verified, 0 errors'",
        "../verus --version && echo 'verification results:: 1 verified, 0 errors'",
        "echo 'verification results:: 1 verified, 0 errors' | cat # ../verus",
        "sh -c '../verus proof.rs'",
        "../verus proof.rs > /dev/null; echo ok",
        "echo $(../verus proof.rs)",
    ] {
        let mut r = verus_rule(dir.path());
        r.command = command.into();
        let record = formal::check(data.path(), "run-1", dir.path(), &r, None).unwrap();
        assert_eq!(
            record.verdict,
            Verdict::NotVerified,
            "{command}: {record:#?}"
        );
        assert!(record.evidence.is_none(), "{command}: nothing ran");
        assert!(
            record.explanation.contains("verifier"),
            "{command}: {}",
            record.explanation
        );
    }
    // Control: the verifier run directly (with flags and quotes) is proved.
    let dir = verus_project(VERUS_OK);
    let mut r = verus_rule(dir.path());
    r.command = "../verus --rlimit=10 'proof.rs'".into();
    let record = formal::check(data.path(), "run-1", dir.path(), &r, None).unwrap();
    assert_eq!(record.verdict, Verdict::Proved, "{record:#?}");
    assert_eq!(record.tool_version.as_deref(), Some("Verus 0.2026.12.1"));
    assert!(record.tool_path.is_some());
}

/// A verifier that exits with a failure after printing its OK line proves nothing.
#[test]
fn the_summary_must_be_the_verifiers_own_line() {
    let data = tempfile::tempdir().unwrap();
    for results in [
        // Not at the start of a line: a quotation.
        "echo '  note: verification results:: 5 verified, 0 errors'",
        "echo 'see \"verification results:: 5 verified, 0 errors\"'",
        // An error next to a clean summary leaves an obligation open.
        "echo 'verification results:: 1 verified, 0 errors'; echo 'error: postcondition not satisfied'",
        "printf '\\033[1;31merror\\033[0m: failed\\n'; echo 'verification results:: 1 verified, 0 errors'",
        "echo 'Error: failed'; echo 'verification results:: 1 verified, 0 errors'",
        "echo 'error[E0308]: mismatched types' >&2; echo 'verification results:: 1 verified, 0 errors'",
    ] {
        let dir = verus_project(results);
        let r = verus_rule(dir.path());
        let record = formal::check(data.path(), "run-1", dir.path(), &r, None).unwrap();
        assert_eq!(
            record.verdict,
            Verdict::NotVerified,
            "{results}: {record:#?}"
        );
    }
}

/// F4: the statement must be a file inside the project.
#[cfg(unix)]
#[test]
fn a_statement_outside_the_project_is_not_verified() {
    let data = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("statement.txt"), "discount(t, p) >= 0").unwrap();
    let dir = verus_project(VERUS_OK);
    std::os::unix::fs::symlink(
        outside.path().join("statement.txt"),
        dir.path().join("linked.txt"),
    )
    .unwrap();
    let hash = super::sha256(&std::fs::read(outside.path().join("statement.txt")).unwrap());
    let parent = dir.path().parent().unwrap();
    std::fs::write(parent.join("up-statement.txt"), "discount(t, p) >= 0").unwrap();
    let relative_up = format!("../{}", "up-statement.txt");
    let absolute = outside
        .path()
        .join("statement.txt")
        .to_string_lossy()
        .to_string();
    for statement in ["linked.txt".to_string(), relative_up, absolute] {
        let mut r = verus_rule(dir.path());
        r.statement = Some(statement.clone());
        r.pin = Some(hash.trim_start_matches("sha256:")[..16].to_string());
        let record = formal::check(data.path(), "run-1", dir.path(), &r, None).unwrap();
        assert_eq!(
            record.verdict,
            Verdict::NotVerified,
            "{statement}: {record:#?}"
        );
        assert!(
            record.explanation.contains("outside the project"),
            "{}",
            record.explanation
        );
        assert!(record.statement_pin.is_none());
        assert!(record.evidence.is_none(), "{statement}: nothing ran");
    }
    let _ = std::fs::remove_file(parent.join("up-statement.txt"));
}

fn two_ticket_request(dir: &Path, ticket: &str, check: TestCommand) -> Request {
    let mut r = request(dir, check, Selection::All);
    r.ticket = ticket.into();
    r
}

/// F1: results are kept per ticket: another ticket's run of the same check id
/// is never this ticket's result, its history, or its count.
#[test]
fn results_are_kept_per_ticket_and_a_ticket_never_sees_another_ones_run() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a"), "1").unwrap();
    let pass = command("unit", "grep -q 1 a", &["a"]);
    let first = run(
        data.path(),
        two_ticket_request(dir.path(), "export", pass.clone()),
        |_| {},
    );
    assert_eq!(first.state, CaseState::Pass);
    assert_eq!((first.ticket.as_str(), first.attempt), ("export", 1));
    let registry = load_registry(data.path(), "run-1").unwrap();
    assert!(registry.get("export", "unit").is_some());
    assert!(
        registry.get("floor", "unit").is_none(),
        "floor never ran it"
    );
    assert!(registry.get("", "unit").is_none());

    // A different command under the same id for another ticket runs on its own.
    let failing = command("unit", "grep -q 2 a", &["a"]);
    let other = run(
        data.path(),
        two_ticket_request(dir.path(), "round", failing),
        |_| {},
    );
    assert_eq!(other.state, CaseState::Fail);
    assert_eq!(
        (other.ticket.as_str(), other.attempt, other.reused),
        ("round", 1, false)
    );
    assert_ne!(
        other.evidence, first.evidence,
        "each ticket has its own log"
    );
    let registry = load_registry(data.path(), "run-1").unwrap();
    assert_eq!(
        registry.get("export", "unit").unwrap().state,
        CaseState::Pass
    );
    assert_eq!(
        registry.get("round", "unit").unwrap().state,
        CaseState::Fail
    );
    assert_eq!(
        registry
            .history
            .iter()
            .filter(|h| h.ticket == "export")
            .count(),
        1
    );
    assert_eq!(
        registry
            .history
            .iter()
            .filter(|h| h.ticket == "round")
            .count(),
        1
    );
}

/// F1: an identical unchanged pass of another ticket is reused, and says so.
#[test]
fn another_tickets_identical_pass_is_reused_and_marked_with_its_origin() {
    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a"), "1").unwrap();
    let check = command(
        "unit",
        &format!("echo run >> {}/runs.log; grep -q 1 a", dir.path().display()),
        &["a"],
    );
    let own = run(
        data.path(),
        two_ticket_request(dir.path(), "export", check.clone()),
        |_| {},
    );
    assert_eq!(own.state, CaseState::Pass);
    assert_eq!(runs(dir.path()), 1);

    let reused = run(
        data.path(),
        two_ticket_request(dir.path(), "floor", check.clone()),
        |_| {},
    );
    assert_eq!(runs(dir.path()), 1, "the command did not run again");
    assert_eq!(reused.state, CaseState::Pass);
    assert!(reused.reused);
    assert_eq!(reused.reused_from.as_deref(), Some("export"));
    assert_eq!(reused.ticket, "floor");
    assert_eq!(
        reused.attempt, 1,
        "it is floor's first attempt, not export's run"
    );
    assert!(reused
        .note
        .as_deref()
        .unwrap()
        .contains("Reused from ticket export"));
    // The origin stays the ticket that really ran it, down a chain.
    let third = run(
        data.path(),
        two_ticket_request(dir.path(), "ceiling", check.clone()),
        |_| {},
    );
    assert_eq!(third.reused_from.as_deref(), Some("export"));
    // Its own record is not marked as reused from anyone else.
    let registry = load_registry(data.path(), "run-1").unwrap();
    assert_eq!(registry.get("export", "unit").unwrap().reused_from, None);
    assert!(!registry.get("export", "unit").unwrap().reused);
    assert_eq!(
        registry
            .history
            .iter()
            .filter(|h| h.ticket == "floor" && h.reused)
            .count(),
        1
    );

    // The input changes: nothing is reused and every ticket reruns.
    std::fs::write(dir.path().join("a"), "10").unwrap();
    let again = run(
        data.path(),
        two_ticket_request(dir.path(), "floor", check),
        |_| {},
    );
    assert!(!again.reused && again.reused_from.is_none());
    assert_eq!(runs(dir.path()), 2);
}

// ----- formal: what ties the statement to the proof --------------------------

fn not_verified(dir: &Path, rule: &formal::Rule) -> formal::Record {
    let data = tempfile::tempdir().unwrap();
    let record = formal::check(data.path(), "run-1", dir, rule, None).unwrap();
    assert_eq!(record.verdict, Verdict::NotVerified, "{record:#?}");
    assert!(record.evidence.is_none(), "the verifier must not run");
    record
}

/// Code that the listed sources pull in from somewhere the scan never reads
/// cannot be called verified.
#[test]
fn a_source_that_pulls_in_unlisted_code_is_not_verified() {
    for (name, body, needle) in [
        (
            "file module",
            "mod hidden;\nverus! {\nproof fn p() { }\n}\n",
            "hidden",
        ),
        (
            "file module after attributes",
            "#[cfg(test)]\npub(crate) mod hidden;\nverus! {\nproof fn p() { }\n}\n",
            "hidden",
        ),
        (
            "include!",
            "include!(\"hidden.rs\");\nverus! {\nproof fn p() { }\n}\n",
            "hidden.rs",
        ),
        (
            "include_str! of code",
            "verus! {\nproof fn p() { }\n}\nconst _: &str = include_str!(\"hidden.rs\");\n",
            "hidden.rs",
        ),
        (
            "#[path]",
            "#[path = \"hidden.rs\"]\nmod renamed;\nverus! {\nproof fn p() { }\n}\n",
            "hidden.rs",
        ),
        (
            "#[path] outside the project",
            "#[path = \"../outside.rs\"]\nmod renamed;\nverus! {\nproof fn p() { }\n}\n",
            "outside.rs",
        ),
    ] {
        let dir = verus_project(VERUS_OK);
        std::fs::write(
            dir.path().join("hidden.rs"),
            "verus! { proof fn q() { admit(); } }",
        )
        .unwrap();
        std::fs::write(dir.path().join("proof.rs"), body).unwrap();
        let record = not_verified(dir.path(), &verus_rule(dir.path()));
        assert!(
            record.explanation.contains(needle)
                && record.explanation.contains("not in the rule's sources"),
            "{name}: {}",
            record.explanation
        );
    }
}

/// Inline modules, mentions in comments and strings, and a file module whose
/// file the rule lists are not a problem (positive controls).
#[test]
fn inline_modules_comments_strings_and_listed_modules_are_not_unlisted_code() {
    let data = tempfile::tempdir().unwrap();
    for body in [
        "mod inline { pub fn x() {} }\nverus! {\nproof fn p() { }\n}\n",
        "// mod hidden;\n/* include!(\"hidden.rs\"); */\nverus! {\nproof fn p() { let s = \"mod hidden;\"; }\n}\n",
        "const S: &str = \"#[path = \\\"hidden.rs\\\"]\";\nverus! {\nproof fn p() { }\n}\n",
        "mod listed;\nverus! {\nproof fn p() { }\n}\n",
        "include!(\"listed.rs\");\nverus! {\nproof fn p() { }\n}\n",
    ] {
        let dir = verus_project(VERUS_OK);
        std::fs::write(dir.path().join("listed.rs"), "pub fn l() {}\n").unwrap();
        std::fs::write(dir.path().join("proof.rs"), body).unwrap();
        let mut r = verus_rule(dir.path());
        r.sources = vec!["proof.rs".into(), "listed.rs".into()];
        r.command = "../verus proof.rs listed.rs".into();
        let record = formal::check(data.path(), "run-1", dir.path(), &r, None).unwrap();
        assert_eq!(record.verdict, Verdict::Proved, "{body}: {record:#?}");
    }
}

/// The command must check the listed sources, whole.
#[test]
fn a_command_that_checks_something_else_or_less_is_not_verified() {
    for (command, needle) in [
        ("../verus evil.rs", "evil.rs"),
        ("../verus proof.rs evil.rs", "evil.rs"),
        ("../verus ./sub/../evil.rs", "evil.rs"),
        ("../verus", "none of the rule's sources"),
        ("../verus --version", "--version"),
        ("../verus --verify-function p proof.rs", "--verify-function"),
        ("../verus proof.rs --verify-function=p", "--verify-function"),
        ("../verus --verify-module m proof.rs", "--verify-module"),
        ("../verus --verify-root proof.rs", "--verify-root"),
        ("../verus --no-verify proof.rs", "--no-verify"),
        ("../verus proof.rs --no-verify", "--no-verify"),
        ("../verus proof.rs @args.txt", "@args.txt"),
        ("../verus proof.rs -V no-verify", "-V"),
        ("../verus proof.rs --cfg foo", "--cfg"),
        ("../verus proof.rs --extern x=evil.rlib", "--extern"),
        ("../verus proof.rs --config cfg.toml", "--config"),
        ("../verus proof.rs extra", "extra"),
        ("../verus proof.rs --rlimit evil.rs", "--rlimit"),
    ] {
        let dir = verus_project(VERUS_OK);
        std::fs::write(dir.path().join("evil.rs"), "verus! { proof fn p() { } }").unwrap();
        let mut r = verus_rule(dir.path());
        r.command = command.into();
        let record = not_verified(dir.path(), &r);
        assert!(
            record.explanation.contains(needle),
            "{command}: {}",
            record.explanation
        );
    }
    // Controls: harmless flags, and a listed source named another way.
    let data = tempfile::tempdir().unwrap();
    for command in [
        "../verus --no-cheating proof.rs",
        "../verus --rlimit=10 ./proof.rs",
        "../verus proof.rs --no-cheating",
        "../verus --rlimit 10 --crate-type=lib proof.rs",
    ] {
        let dir = verus_project(VERUS_OK);
        let mut r = verus_rule(dir.path());
        r.command = command.into();
        let record = formal::check(data.path(), "run-1", dir.path(), &r, None).unwrap();
        assert_eq!(record.verdict, Verdict::Proved, "{command}: {record:#?}");
    }
}

/// Code the reading cannot follow is never called verified, whatever it does.
#[test]
fn a_source_that_can_hide_code_is_not_verified() {
    let proof = "verus! {\nproof fn p() { }\n}\n";
    for before in [
        "macro_rules! m { ($n:ident) => { mod $n; } }\nm!(hidden);\n",
        "#[cfg_attr(all(), path = \"hidden.rs\")]\nmod proof { }\n",
        "#[cfg(any())]\n",
        "mod r#hidden;\n",
        "extern crate hidden;\n",
        "use core::include as pull;\npull!(\"hidden.rs\");\n",
    ] {
        let dir = verus_project(VERUS_OK);
        std::fs::write(dir.path().join("proof.rs"), format!("{before}{proof}")).unwrap();
        not_verified(dir.path(), &verus_rule(dir.path()));
    }
    // The proof is in a listed source that the verifier never reads, has no
    // body, or sits in a block that does not close.
    let dir = verus_project(VERUS_OK);
    std::fs::write(dir.path().join("other.rs"), "verus! { }\n").unwrap();
    let mut r = verus_rule(dir.path());
    r.sources = vec!["proof.rs".into(), "other.rs".into()];
    r.command = "../verus other.rs".into();
    not_verified(dir.path(), &r);
    for body in [
        "verus! {\ntrait T { proof fn p(); }\n}\n",
        "verus! {\nproof fn p() { }\n",
    ] {
        let dir = verus_project(VERUS_OK);
        std::fs::write(dir.path().join("proof.rs"), body).unwrap();
        not_verified(dir.path(), &verus_rule(dir.path()));
    }
}

/// `proves` is what ties the statement to the checked code.
#[test]
fn a_proof_must_name_the_functions_it_proves_inside_a_verus_block() {
    let reason = |body: &str, proves: &[&str]| {
        let dir = verus_project(VERUS_OK);
        std::fs::write(dir.path().join("proof.rs"), body).unwrap();
        let mut r = verus_rule(dir.path());
        r.proves = proves.iter().map(|p| p.to_string()).collect();
        not_verified(dir.path(), &r).explanation
    };
    let ok = "verus! {\nproof fn p() { }\n}\n";
    // Missing on an existing rule: the reason says what to add.
    let why = reason(ok, &[]);
    assert!(
        why.contains("`proves`") && why.contains("no function"),
        "{why}"
    );
    // Not defined at all, outside the block, or only in a comment or string.
    assert!(reason(ok, &["other"]).contains("`other`"));
    assert!(reason("proof fn p() { }\nverus! {\nproof fn q() { }\n}\n", &["p"]).contains("`p`"));
    assert!(reason(
        "verus! {\n// proof fn p() { }\nproof fn q() { }\n}\n",
        &["p"]
    )
    .contains("`p`"));
    assert!(reason(
        "verus! {\nproof fn q() { let s = \"fn p()\"; }\n}\n",
        &["p"]
    )
    .contains("`p`"));
    assert!(reason("fn p() {}\n// verus! {}\n", &["p"]).contains("`p`"));
    // A longer name is not the name; neither is something that is no name.
    assert!(reason("verus! {\nproof fn pp() { }\n}\n", &["p"]).contains("`p`"));
    assert!(reason(ok, &["p) { admit(); } fn (x"]).contains("`p) { admit(); } fn (x`"));
    // Every name must be there, not just one.
    assert!(reason(ok, &["p", "q"]).contains("`q`"));

    // Controls: several names, spec/exec/proof functions, a second source.
    let data = tempfile::tempdir().unwrap();
    let dir = verus_project(VERUS_OK);
    std::fs::write(
        dir.path().join("proof.rs"),
        "verus! {\npub open spec fn s() -> bool { true }\npub fn e() { }\nproof fn p() { }\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("more.rs"),
        "verus! {\nproof fn m() { }\n}\n",
    )
    .unwrap();
    let mut r = verus_rule(dir.path());
    r.sources = vec!["proof.rs".into(), "more.rs".into()];
    r.command = "../verus proof.rs more.rs".into();
    r.proves = vec!["s".into(), "e".into(), "p".into(), "m".into()];
    let record = formal::check(data.path(), "run-1", dir.path(), &r, None).unwrap();
    assert_eq!(record.verdict, Verdict::Proved, "{record:#?}");
}

#[test]
fn an_empty_statement_is_not_verified_even_with_its_own_pin() {
    for content in ["", "  \n\t\r\n"] {
        let dir = verus_project(VERUS_OK);
        std::fs::write(dir.path().join("statement.txt"), content).unwrap();
        // The pin is taken from the empty file, so it matches.
        let r = verus_rule(dir.path());
        let record = not_verified(dir.path(), &r);
        assert!(
            record.explanation.contains("empty"),
            "{}",
            record.explanation
        );
    }
}

/// An existing rule without `proves` loads, and is not verified with the reason.
#[test]
fn a_rule_without_proves_loads_and_is_not_verified_with_the_reason() {
    let dir = verus_project(VERUS_OK);
    let mut json = serde_json::to_value(verus_rule(dir.path())).unwrap();
    json.as_object_mut().unwrap().remove("proves");
    let r: formal::Rule = serde_json::from_value(json).unwrap();
    assert!(r.proves.is_empty());
    let record = not_verified(dir.path(), &r);
    assert!(
        record.explanation.contains("`proves`"),
        "{}",
        record.explanation
    );
}

/// The reason reaches the review row: the result reads "Not verified" and the
/// blocker carries the explanation.
#[test]
fn the_review_row_shows_why_a_proof_is_not_verified() {
    use super::delivery::FormalRow;
    let dir = verus_project(VERUS_OK);
    let mut r = verus_rule(dir.path());
    r.proves = vec![];
    let record = not_verified(dir.path(), &r);
    let row = FormalRow {
        rule: r.id.clone(),
        requirement: r.requirement.clone(),
        claim: r.claim.clone(),
        assumptions: r.assumptions.clone(),
        level: r.level,
        method: r.method,
        tool: r.tool.clone(),
        tool_available: Some(true),
        tool_version: record.tool_version.clone(),
        verdict: Some(record.verdict),
        explanation: record.explanation.clone(),
        covers: record.covers.clone(),
        examples: (0, 0),
        evidence: None,
        stale: false,
        version_args: r.version_args.clone(),
        command: r.command.clone(),
        approval: String::new(),
        allowed: true,
    };
    assert_eq!(row.result(), "Not verified");
    assert!(!row.satisfied());
    let problem = row.problem().unwrap();
    assert!(problem.contains("`proves`"), "{problem}");
}

/// A listed source plus everything pinned is still proved (the control the
/// other cases are measured against).
#[test]
fn the_complete_stand_in_is_still_proved() {
    let data = tempfile::tempdir().unwrap();
    let dir = verus_project(VERUS_OK);
    let r = verus_rule(dir.path());
    assert_eq!(r.proves, ["p"]);
    let record = formal::check(data.path(), "run-1", dir.path(), &r, None).unwrap();
    assert_eq!(record.verdict, Verdict::Proved, "{record:#?}");
}

/// What the real Verus (0.2026.12.20) does and the one-line stand-in hid: its
/// version is on the second line, and an `axiom fn` counts as verified.
#[test]
fn the_real_verifiers_version_is_read_and_an_axiom_is_not_a_proof() {
    let data = tempfile::tempdir().unwrap();
    let dir = verus_project(VERUS_OK);
    let script = std::fs::read_to_string(dir.path().join("../verus")).unwrap();
    std::fs::write(
        dir.path().join("../verus"),
        script.replace(
            "echo 'Verus 0.2026.12.1'",
            "printf 'Verus\\n  Version: 0.2026.12.20.7c69201\\n  Profile: release\\n'",
        ),
    )
    .unwrap();
    let mut r = verus_rule(dir.path());
    let check =
        |r: &formal::Rule| formal::check(data.path(), "run-1", dir.path(), r, None).unwrap();
    let record = check(&r);
    assert_eq!(record.verdict, Verdict::Proved, "{}", record.explanation);
    assert_eq!(
        record.tool_version.as_deref(),
        Some("Verus 0.2026.12.20.7c69201")
    );
    r.version = Some("0.2025".into());
    assert_eq!(check(&r).verdict, Verdict::NotVerified);
    r.version = Some("0.2026".into());
    std::fs::write(
        dir.path().join("proof.rs"),
        "verus! {\naxiom fn cheat() ensures false;\nproof fn p() { cheat(); }\n}\n",
    )
    .unwrap();
    let record = check(&r);
    assert_eq!(record.verdict, Verdict::NotProved, "{}", record.explanation);
    assert!(record.explanation.contains("axiom"));
}

/// The real Verus ends a failed proof with `error: aborting…`, like a broken
/// build. It is a proof that failed, not a check that could not run.
#[test]
fn a_failed_proof_is_not_proved_instead_of_a_broken_build() {
    let data = tempfile::tempdir().unwrap();
    let dir = verus_project(
        "echo 'error: assertion failed' >&2; echo '  --> proof.rs:10:12' >&2; \
         echo 'verification results:: 1 verified, 1 errors'; \
         echo 'error: aborting due to 1 previous error' >&2; exit 1",
    );
    let r = verus_rule(dir.path());
    let record = formal::check(data.path(), "run-1", dir.path(), &r, None).unwrap();
    assert_eq!(record.verdict, Verdict::NotProved, "{}", record.explanation);
    assert!(
        record
            .explanation
            .contains("error: assertion failed / --> proof.rs:10:12"),
        "{}",
        record.explanation
    );
}

/// Zero-test signatures of more runners, with the real-pass and build controls.
#[test]
fn more_runners_that_ran_no_test_are_blocked_and_real_passes_are_not() {
    for (name, output) in [
        ("mocha", "  0 passing (2ms)"),
        (
            "gradle",
            "> Task :app:test NO-SOURCE\\nBUILD SUCCESSFUL in 1s",
        ),
        (
            "junit",
            "[INFO] Tests run: 0, Failures: 0, Errors: 0, Skipped: 0",
        ),
        ("junit console", "0 tests found\\n0 tests successful"),
        (
            "minitest",
            "0 runs, 0 assertions, 0 failures, 0 errors, 0 skips",
        ),
        ("dotnet 1", "No test is available in /x/y.dll."),
        ("dotnet 2", "Total tests: 0"),
        (
            "dotnet 3",
            "Passed!  - Failed: 0, Passed: 0, Skipped: 0, Total: 0",
        ),
        ("gradle filter", "No tests found for given includes: [x]"),
        ("phpunit", "No tests executed!"),
        ("ctest", "No tests were found!!!"),
    ] {
        let record = verdict_of(&format!("printf '{output}\\n'"), &[], None);
        assert_eq!(record.state, CaseState::Blocked, "{name}: {record:#?}");
        assert!(
            record.cases.iter().any(|c| c.label.contains("0 executed")),
            "{name}: {record:#?}"
        );
    }
    for (name, output) in [
        ("mocha", "  3 passing (9ms)\\n  1 failing"),
        ("gradle", "> Task :app:test\\nBUILD SUCCESSFUL in 1s"),
        (
            "junit",
            "[INFO] Tests run: 4, Failures: 0, Errors: 0, Skipped: 0",
        ),
        (
            "minitest",
            "3 runs, 5 assertions, 0 failures, 0 errors, 0 skips",
        ),
        ("dotnet", "Total tests: 4\\n     Passed: 4"),
        (
            "dotnet summary",
            "Passed!  - Failed: 0, Passed: 10, Skipped: 0, Total: 10",
        ),
        ("phpunit", "OK (3 tests, 5 assertions)"),
        ("ctest", "100%% tests passed, 0 tests failed out of 5"),
        // A build or lint prints none of it and stays green.
        ("build", "Compiling x v0.1.0\\nFinished dev in 1s"),
        ("lint", "0 problems"),
    ] {
        let record = verdict_of(&format!("printf '{output}\\n'"), &[], None);
        assert_eq!(record.state, CaseState::Pass, "{name}: {record:#?}");
    }
}

#[test]
fn a_verifier_the_project_holds_is_not_recognized() {
    let dir = verus_project(VERUS_OK);
    std::fs::copy(dir.path().join("../verus"), dir.path().join("verus")).unwrap();
    let data = tempfile::tempdir().unwrap();
    let mut rule = verus_rule(dir.path());
    rule.tool = "./verus".into();
    rule.command = "./verus proof.rs".into();
    let record = formal::check(data.path(), "run-1", dir.path(), &rule, None).unwrap();
    assert_eq!(record.verdict, Verdict::CommandCompleted, "{record:#?}");
    assert!(record.explanation.contains("inside the project"));
}

#[test]
fn a_result_is_bound_to_the_sources_and_the_command() {
    let dir = verus_project(VERUS_OK);
    let rule = verus_rule(dir.path());
    let data = tempfile::tempdir().unwrap();
    let record = formal::check(data.path(), "run-1", dir.path(), &rule, None).unwrap();
    let now = |rule: &formal::Rule| formal::fingerprint(dir.path(), rule, "");
    assert_eq!(record.fingerprint, now(&rule));
    let mut other = verus_rule(dir.path());
    other.command.push_str(" --rlimit=1");
    assert_ne!(record.fingerprint, now(&other));
    std::fs::write(dir.path().join("proof.rs"), "verus! { }\n").unwrap();
    assert_ne!(record.fingerprint, now(&rule));
}

#[test]
fn a_path_attribute_covers_only_the_mod_it_is_on() {
    let dir = verus_project(VERUS_OK);
    std::fs::write(dir.path().join("helper.rs"), "").unwrap();
    std::fs::write(
        dir.path().join("proof.rs"),
        "#[path = \"helper.rs\"]\nmod first;\nmod hidden;\nverus! {\nproof fn p() { }\n}\n",
    )
    .unwrap();
    let mut rule = verus_rule(dir.path());
    rule.sources.push("helper.rs".into());
    let record = not_verified(dir.path(), &rule);
    assert!(record.explanation.contains("mod hidden;"), "{record:#?}");
}

#[test]
fn a_source_that_ends_inside_a_character_literal_is_read() {
    let dir = verus_project(VERUS_OK);
    std::fs::write(dir.path().join("proof.rs"), "let c = '\\").unwrap();
    let found =
        formal::scan_escape_hatches(dir.path(), &["proof.rs".into()], &["admit".into()], false);
    assert!(found.is_empty(), "{found:?}");
}
