//! Step 9: runs a project's test commands off the UI thread and streams what
//! the runner really reports.
//!
//! * Individual tests are identified from libtest (`cargo test`, `rustc
//!   --test`) and TAP (`node --test --test-reporter=tap`, any TAP 13 runner).
//!   A runner that prints neither becomes one clearly labelled group case.
//! * A case changes state only on a line from the runner (or on cancel, exit
//!   and spawn failure); nothing advances on a timer.
//! * Evidence goes to `<data dir>/workflow/<run>/evidence/`, and the record in
//!   `<data dir>/workflow/<run>/checks.json` names the file.
//! * A PASS is reused when the check declares inputs and their fingerprint is
//!   unchanged; reused cases say so.
//! * One case can be repeated when the runner supports a filter (libtest,
//!   `node --test`); otherwise the whole group runs again and the record says
//!   so.
//! * Cancelling kills the command's process group.
use super::settings::TestCommand;
use super::ticket::Outcome;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaseState {
    Waiting,
    Running,
    Pass,
    Fail,
    Blocked,
    Skipped,
    Cancelled,
}
impl CaseState {
    /// Text shown next to the colour, so state never depends on colour alone.
    pub fn label(self) -> &'static str {
        match self {
            Self::Waiting => "Waiting",
            Self::Running => "Running",
            Self::Pass => "Pass",
            Self::Fail => "Fail",
            Self::Blocked => "Blocked",
            Self::Skipped => "Skipped",
            Self::Cancelled => "Cancelled",
        }
    }
    pub fn is_final(self) -> bool {
        !matches!(self, Self::Waiting | Self::Running)
    }
    /// The protocol outcome a finished state stands for.
    pub fn outcome(self) -> Option<Outcome> {
        match self {
            Self::Pass => Some(Outcome::Pass),
            Self::Fail => Some(Outcome::Fail),
            Self::Blocked | Self::Cancelled => Some(Outcome::Blocked),
            Self::Skipped => Some(Outcome::Skipped),
            Self::Waiting | Self::Running => None,
        }
    }
}

/// How the runner's output was understood.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Libtest,
    Tap,
    /// Only totals or an exit status: one labelled group.
    Totals,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Case {
    /// Identity within the check (the runner's test name).
    pub name: String,
    /// `true` when this tile stands for a whole command, not one test.
    pub group: bool,
    pub label: String,
    pub state: CaseState,
    pub reused: bool,
    pub duration_ms: Option<u64>,
    /// Runner output about the failure (libtest stdout block, TAP diagnostics).
    pub failure: Option<String>,
    /// Log of the run that produced this state.
    pub evidence: Option<PathBuf>,
}
impl Case {
    fn new(name: &str, state: CaseState) -> Self {
        Self {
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
}

/// What a repeat covered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "case", rename_all = "snake_case")]
pub enum Scope {
    All,
    /// Exactly this test was run again.
    Case(String),
    /// The runner cannot select one test; the whole command ran for it.
    Group(String),
}

/// How the process ended, kept apart from what the tests said: a run that was
/// stopped (time limit, cancel) or could not start is never a pass, whatever
/// its cases reported before.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessEnd {
    /// The command ended by itself (its exit code, or a signal, is `exit_code`).
    #[default]
    Exited,
    Cancelled,
    TimedOut,
    SpawnFailed,
}

/// The latest result of one check, as kept in the registry.
///
/// `state` is the one final verdict ([`final_verdict`]), decided after every
/// result was merged. The grid, the stored history, the report, the engine
/// record and the cache all read it; they do not recompute it. What it was
/// decided from stays beside it: how the process ended (`ended`,
/// `exit_code`), the cases observed, and the scope that was executed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckRun {
    pub check: String,
    /// The ticket this result belongs to; empty for a run made outside a
    /// ticket (and for records written before results were kept per ticket).
    #[serde(default)]
    pub ticket: String,
    /// When this result was reused from another ticket's identical run, that
    /// ticket (the origin of the run): it is not this ticket's own run.
    #[serde(default)]
    pub reused_from: Option<String>,
    pub command: String,
    /// The command actually executed (with a test filter when repeating).
    pub executed: String,
    pub cwd: PathBuf,
    pub mandatory: bool,
    pub fingerprint: String,
    pub format: Format,
    pub attempt: u32,
    pub scope: Scope,
    pub state: CaseState,
    pub reused: bool,
    #[serde(default)]
    pub ended: ProcessEnd,
    pub exit_code: Option<i32>,
    /// Why the run cannot count as complete although the process ended well:
    /// a TAP plan that was not met, a bail out, a partial repeat.
    #[serde(default)]
    pub incomplete: Option<String>,
    pub started_at: u64,
    pub finished_at: u64,
    pub duration_ms: u64,
    pub cases: Vec<Case>,
    pub evidence: PathBuf,
    pub note: Option<String>,
}
impl CheckRun {
    pub fn counts(&self) -> HashMap<CaseState, usize> {
        let mut out = HashMap::new();
        for case in &self.cases {
            *out.entry(case.state).or_default() += 1;
        }
        out
    }
    pub fn outcome(&self) -> Option<Outcome> {
        self.state.outcome()
    }
    /// Tests that really ran (passed or failed), not skipped or blocked.
    pub fn executed(&self) -> usize {
        executed(&self.cases)
    }
    /// A runner that lists its tests (libtest, TAP) ran none.
    pub fn ran_no_tests(&self) -> bool {
        self.format != Format::Totals && self.executed() == 0
    }
    /// A finished PASS that a later run may reuse: the process ended by
    /// itself with status 0, the whole check ran, nothing was left
    /// incomplete, and the inputs it was run on are known and unchanged.
    pub fn reusable_for(&self, fingerprint: &str, command: &str) -> bool {
        self.state == CaseState::Pass
            && self.ended == ProcessEnd::Exited
            && self.exit_code == Some(0)
            && self.incomplete.is_none()
            && self.scope == Scope::All
            && self.command == command
            && known_fingerprint(fingerprint)
            && self.fingerprint == fingerprint
    }
    /// What the state alone does not say, in a few words (shown beside it).
    pub fn detail(&self) -> Option<String> {
        verdict_detail(self.ended, self.incomplete.as_deref(), self.ran_no_tests())
    }
}

/// Tests that really ran: passed or failed. Group tiles stand for a whole
/// command and skipped, blocked or cancelled tests did not run.
pub fn executed(cases: &[Case]) -> usize {
    cases
        .iter()
        .filter(|c| !c.group && matches!(c.state, CaseState::Pass | CaseState::Fail))
        .count()
}

/// The words that go with a final state when the process or the completeness
/// is the reason, so "Pass" or "Blocked" never stands alone.
pub fn verdict_detail(
    ended: ProcessEnd,
    incomplete: Option<&str>,
    ran_no_tests: bool,
) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    match ended {
        ProcessEnd::Exited => {}
        ProcessEnd::Cancelled => parts.push("cancelled".into()),
        ProcessEnd::TimedOut => parts.push("stopped at the time limit".into()),
        ProcessEnd::SpawnFailed => parts.push("could not start".into()),
    }
    if let Some(why) = incomplete {
        parts.push(format!("incomplete: {why}"));
    }
    if ran_no_tests && ended == ProcessEnd::Exited {
        parts.push("0 executed".into());
    }
    (!parts.is_empty()).then(|| parts.join(" \u{b7} "))
}

/// A fingerprint that stands for known inputs. `unreusable:` marks a check
/// with no declared inputs, or inputs that could not be read completely.
pub fn known_fingerprint(fingerprint: &str) -> bool {
    !fingerprint.is_empty() && !fingerprint.starts_with("unreusable:")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub check: String,
    /// The ticket the attempt belongs to (empty: made outside a ticket).
    #[serde(default)]
    pub ticket: String,
    pub attempt: u32,
    pub scope: Scope,
    pub state: CaseState,
    pub reused: bool,
    #[serde(default)]
    pub ended: ProcessEnd,
    #[serde(default)]
    pub incomplete: Option<String>,
    pub evidence: PathBuf,
    pub at: u64,
    /// Tests that failed or could not run in this attempt.
    #[serde(default)]
    pub failed: Vec<String>,
    #[serde(default)]
    pub passed: usize,
    #[serde(default)]
    pub total: usize,
}

/// `<data dir>/workflow/<run>/checks.json`: the latest run of every check and
/// every attempt with its evidence path.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Registry {
    /// The latest result of every check of every ticket, under [`key`].
    pub checks: std::collections::BTreeMap<String, CheckRun>,
    pub history: Vec<HistoryEntry>,
}
impl Registry {
    /// The latest result of `check` for `ticket` only. A ticket never sees
    /// another ticket's result as its own, even for the same check id.
    pub fn get(&self, ticket: &str, check: &str) -> Option<&CheckRun> {
        self.checks.get(&key(ticket, check))
    }
}

/// Registry key of a ticket's check. Check ids are shared by the tickets of a
/// project; a result is kept per ticket. Without a ticket it is the bare id.
pub fn key(ticket: &str, check: &str) -> String {
    if ticket.is_empty() {
        check.to_string()
    } else {
        format!("{ticket}\u{1f}{check}")
    }
}

/// Streamed to the caller as the run happens.
#[derive(Clone, Debug, PartialEq)]
pub enum RunEvent {
    Started {
        check: String,
        attempt: u32,
        evidence: PathBuf,
        scope: Scope,
    },
    Case {
        check: String,
        case: Case,
    },
    /// A running tile that turned out to be a parent of reported tests.
    Removed {
        check: String,
        name: String,
    },
    Finished(Box<CheckRun>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    All,
    Case(String),
}

#[derive(Clone, Debug)]
pub struct Request {
    pub run: String,
    /// The ticket the result is kept for ("" outside a ticket).
    pub ticket: String,
    pub check: TestCommand,
    /// Project directory the command runs in.
    pub cwd: PathBuf,
    /// From [`input_fingerprint`]; a matching PASS is reused.
    pub fingerprint: String,
    pub selection: Selection,
    pub timeout: Option<Duration>,
    /// Run even when an unchanged PASS could be reused.
    pub force: bool,
}

// ----- parsers ----------------------------------------------------------

/// Line parser shared by libtest and TAP. Returns the cases whose state or
/// failure text changed.
#[derive(Default)]
pub struct Parser {
    format: Option<Format>,
    cases: Vec<Case>,
    index: HashMap<String, usize>,
    started: HashMap<String, Instant>,
    /// libtest: the case whose `---- name stdout ----` block is being read.
    libtest_failure: Option<String>,
    /// The header of a runner that marks each result was seen (`marked`).
    marks: bool,
    /// The failed test whose error is being read, for those runners.
    mark_failure: Option<String>,
    /// cargo prints the binary on stderr; repeated names get it as a prefix.
    suite: Option<String>,
    /// TAP: `# Subtest:` names by depth.
    tap_stack: Vec<String>,
    /// TAP: depths whose subtest produced a result line for a child.
    tap_children: Vec<bool>,
    /// TAP: YAML diagnostics of a failing case (indent, case name).
    tap_yaml: Option<(usize, String)>,
    tap_bailed: bool,
    tap_bail_reason: Option<String>,
    /// TAP: the plan (`1..N`) announced at each indentation level and how many
    /// results that level reported, so a truncated suite is not a pass.
    tap_levels: Vec<TapLevel>,
    /// Plans that were not met, found while reading or at the end.
    plan_problems: Vec<String>,
    /// Placeholders dropped because their children stand for them.
    removed: Vec<String>,
    totals: Option<String>,
    /// A known runner said it ran no test (`go test` "[no tests to run]",
    /// jest "Tests: 0 total", pytest "no tests ran", vitest "No test files
    /// found").
    zero_signal: bool,
    /// The same runners reported tests that did run.
    count_signal: bool,
    build_failed: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct TapLevel {
    planned: Option<u64>,
    seen: u64,
}

/// `line` starts with `prefix` (both already lower case).
fn line_starts(line: &str, prefix: &str) -> bool {
    line.trim_start().starts_with(prefix)
}

fn strip_cr(line: &str) -> &str {
    line.strip_suffix('\r').unwrap_or(line)
}

/// The line without terminal colours (`ESC [ … letter`), so what a runner
/// prints reads the same with and without them.
fn plain(line: &str) -> std::borrow::Cow<'_, str> {
    let line = strip_cr(line);
    if !line.contains('\u{1b}') {
        return line.into();
    }
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            chars.by_ref().find(char::is_ascii_alphabetic);
        } else {
            out.push(c);
        }
    }
    out.into()
}

/// `(147ms)`, `18ms`, `(1.2s)` at the end of a result line.
fn split_duration(text: &str) -> (&str, Option<u64>) {
    let text = text.trim_end();
    let Some((rest, last)) = text.rsplit_once(' ') else {
        return (text, None);
    };
    // Jest writes `(5 ms)`, with the number apart.
    let (rest, last) = match (last.trim_end_matches(')'), rest.rsplit_once(" (")) {
        (unit @ ("ms" | "s"), Some((name, n))) => (name, format!("{n}{unit}")),
        (last, _) => (rest, last.trim_start_matches('(').to_string()),
    };
    let ms = if let Some(n) = last.strip_suffix("ms") {
        n.parse::<f64>().ok()
    } else {
        last.strip_suffix('s')
            .and_then(|n| n.parse::<f64>().ok())
            .map(|n| n * 1000.)
    };
    match ms {
        Some(ms) => (rest.trim_end(), Some(ms as u64)),
        None => (text, None),
    }
}

impl Parser {
    pub fn format(&self) -> Option<Format> {
        self.format
    }
    pub fn cases(&self) -> &[Case] {
        &self.cases
    }
    /// Names of running placeholders that turned out to be parents.
    pub fn take_removed(&mut self) -> Vec<String> {
        std::mem::take(&mut self.removed)
    }

    /// Cases known before the run starts (from the previous run), shown as waiting.
    pub fn expect(&mut self, cases: impl IntoIterator<Item = String>) {
        for name in cases {
            self.upsert(&name, CaseState::Waiting);
        }
    }

    fn upsert(&mut self, name: &str, state: CaseState) -> usize {
        if let Some(&i) = self.index.get(name) {
            self.cases[i].state = state;
            i
        } else {
            self.cases.push(Case::new(name, state));
            let i = self.cases.len() - 1;
            self.index.insert(name.into(), i);
            i
        }
    }

    fn running(&mut self, name: &str) -> Option<Case> {
        if self
            .index
            .get(name)
            .is_some_and(|&i| self.cases[i].state != CaseState::Waiting)
        {
            // Already running or finished: a repeated signal changes nothing.
            return None;
        }
        self.started.insert(name.into(), Instant::now());
        let i = self.upsert(name, CaseState::Running);
        Some(self.cases[i].clone())
    }

    /// A finished case. A name that already finished in this run (a second
    /// test binary with the same test) gets the suite as a prefix.
    fn finish(&mut self, name: &str, state: CaseState, note: Option<String>) -> Case {
        let mut name = name.to_string();
        if self
            .index
            .get(&name)
            .is_some_and(|&i| self.cases[i].state.is_final() && !self.cases[i].reused)
        {
            let suite = self.suite.clone().unwrap_or_else(|| "again".into());
            name = format!("{suite} · {name}");
        }
        let i = self.upsert(&name, state);
        let case = &mut self.cases[i];
        case.reused = false;
        case.duration_ms = self
            .started
            .remove(&name)
            .map(|s| s.elapsed().as_millis() as u64);
        if let Some(note) = note {
            case.failure = Some(note);
        } else if state == CaseState::Pass {
            case.failure = None;
        }
        case.clone()
    }

    fn append_failure(&mut self, name: &str, text: &str) -> Option<Case> {
        let &i = self.index.get(name)?;
        let case = &mut self.cases[i];
        let failure = case.failure.get_or_insert_with(String::new);
        if failure.len() < 16 * 1024 {
            if !failure.is_empty() {
                failure.push('\n');
            }
            failure.push_str(text);
        }
        Some(case.clone())
    }

    /// A line from standard error: cargo's binary names and build failures.
    pub fn stderr_line(&mut self, line: &str) {
        let line = plain(line);
        if self.marks {
            self.mark_detail(&line);
        }
        let line = line.trim();
        if let Some(rest) = line
            .strip_prefix("Running ")
            .or_else(|| line.strip_prefix("Doc-tests "))
        {
            self.suite = Some(rest.split(" (").next().unwrap_or(rest).to_string());
        }
        if line.starts_with("error: could not compile") || line.contains("aborting due to") {
            self.build_failed = true;
        }
        self.totals_line(line);
    }

    /// An unterminated line (the runner is mid-line). libtest with one thread
    /// prints `test name ... ` before running the test.
    pub fn partial(&mut self, text: &str) -> Vec<Case> {
        let text = strip_cr(text);
        if let Some(name) = text
            .strip_prefix("test ")
            .and_then(|rest| rest.strip_suffix(" ... "))
        {
            self.format.get_or_insert(Format::Libtest);
            return self.running(name).into_iter().collect();
        }
        Vec::new()
    }

    /// A complete line from standard output.
    pub fn line(&mut self, raw: &str) -> Vec<Case> {
        let line = &*plain(raw);
        if self.format.is_none() {
            if let Some(cases) = self.marked(line) {
                return cases;
            }
        }
        if self.format != Some(Format::Tap) {
            if let Some(cases) = self.libtest(line) {
                return cases;
            }
        }
        if self.format != Some(Format::Libtest) {
            if let Some(cases) = self.tap(line) {
                return cases;
            }
        }
        self.totals_line(line);
        Vec::new()
    }

    /// Runners that mark each result (`✓ name (12ms)`): Playwright, Vitest and
    /// Jest. Read only after the runner's own header, because build tools use
    /// the same marks for their steps. The marks only add detail: the verdict
    /// still needs the command to exit with 0.
    fn marked(&mut self, line: &str) -> Option<Vec<Case>> {
        let text = line.trim_start();
        if !self.marks {
            let words: Vec<&str> = text.split_whitespace().collect();
            self.marks = match words.as_slice() {
                ["RUN", version, ..] => version.starts_with('v'),
                ["PASS" | "FAIL", file, ..] => file.contains('.'),
                ["Running", n, "test" | "tests", "using", ..] => n.parse::<u64>().is_ok(),
                _ => false,
            };
            return self.marks.then(Vec::new);
        }
        let mut chars = text.chars();
        let state = match chars.next() {
            Some('✓' | '✔') => CaseState::Pass,
            Some('✘' | '✗' | '✕' | '×') => CaseState::Fail,
            Some('↓' | '○') => CaseState::Skipped,
            // Playwright's skipped test: `-  3 [chromium] › …`.
            Some('-') if text.contains(" › ") => CaseState::Skipped,
            _ => {
                self.mark_detail(line);
                return None;
            }
        };
        let (name, duration) = split_duration(chars.as_str().trim_start());
        // Playwright numbers its lines in the order they end.
        let name = match name.split_once(' ') {
            Some((n, rest)) if n.parse::<u64>().is_ok() && rest.trim_start().starts_with('[') => {
                rest.trim_start()
            }
            _ => name,
        };
        // A retry is the same test: its last result stands.
        let name = name.split(" (retry #").next().unwrap_or(name).trim();
        if name.is_empty() {
            return None;
        }
        self.mark_failure = None;
        let i = self.upsert(name, state);
        let case = &mut self.cases[i];
        case.reused = false;
        case.failure = None;
        case.duration_ms = duration;
        Some(vec![case.clone()])
    }

    /// The error of a failed test, which these runners print after the list
    /// under a line that names it.
    fn mark_detail(&mut self, line: &str) {
        let named = self
            .cases
            .iter()
            .find(|c| c.state == CaseState::Fail && line.contains(&c.name));
        if let Some(case) = named {
            self.mark_failure = Some(case.name.clone());
        } else if line.starts_with('⎯') || line.trim_start().starts_with("Test Files") {
            self.mark_failure = None;
        } else if let Some(name) = self.mark_failure.clone() {
            if !line.trim().is_empty() {
                self.append_failure(&name, line);
            }
        }
    }

    fn libtest(&mut self, line: &str) -> Option<Vec<Case>> {
        if line.starts_with("running ") && line.ends_with(" tests") || line == "running 1 test" {
            self.format = Some(Format::Libtest);
            self.libtest_failure = None;
            return Some(Vec::new());
        }
        if let Some(rest) = line.strip_prefix("test ") {
            if let Some((name, result)) = rest.split_once(" ... ") {
                let result = result.trim();
                let state = if result == "ok" || result.starts_with("ok <") {
                    CaseState::Pass
                } else if result.starts_with("FAILED") {
                    CaseState::Fail
                } else if result.starts_with("ignored") {
                    CaseState::Skipped
                } else if result.starts_with("bench") {
                    CaseState::Pass
                } else {
                    return None;
                };
                self.format = Some(Format::Libtest);
                let note = (state == CaseState::Skipped)
                    .then(|| result.strip_prefix("ignored, ").map(str::to_string))
                    .flatten();
                return Some(vec![self.finish(name, state, note)]);
            }
        }
        if self.format != Some(Format::Libtest) {
            return None;
        }
        if let Some(name) = line
            .strip_prefix("---- ")
            .and_then(|r| r.strip_suffix(" stdout ----"))
        {
            self.libtest_failure = Some(name.to_string());
            return Some(Vec::new());
        }
        if line == "failures:" || line.starts_with("test result: ") {
            self.libtest_failure = None;
            if let Some(summary) = line.strip_prefix("test result: ") {
                self.totals = Some(summary.to_string());
            }
            return Some(Vec::new());
        }
        if let Some(name) = self.libtest_failure.clone() {
            return Some(self.append_failure(&name, line).into_iter().collect());
        }
        None
    }

    fn tap_name(&self, depth: usize, description: &str) -> String {
        let mut parts: Vec<&str> = self
            .tap_stack
            .iter()
            .take(depth)
            .map(String::as_str)
            .collect();
        parts.push(description);
        parts.join(" › ")
    }

    fn tap(&mut self, line: &str) -> Option<Vec<Case>> {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        let depth = indent / 4;
        if let Some((yaml_indent, name)) = self.tap_yaml.clone() {
            if indent >= yaml_indent {
                if trimmed == "..." {
                    self.tap_yaml = None;
                    return Some(Vec::new());
                }
                if trimmed == "---" {
                    return Some(Vec::new());
                }
                return Some(
                    self.append_failure(&name, &line[yaml_indent.min(line.len())..])
                        .into_iter()
                        .collect(),
                );
            }
            self.tap_yaml = None;
        }
        if trimmed.starts_with("TAP version") {
            self.format = Some(Format::Tap);
            return Some(Vec::new());
        }
        let is_plan = trimmed.strip_prefix("1..").is_some_and(|n| {
            n.split_whitespace()
                .next()
                .is_some_and(|n| n.parse::<u64>().is_ok())
        });
        if is_plan {
            self.format = Some(Format::Tap);
            let count = trimmed["1..".len()..]
                .split_whitespace()
                .next()
                .and_then(|n| n.parse::<u64>().ok());
            self.tap_level(depth).planned = count;
            return Some(Vec::new());
        }
        if let Some(name) = trimmed.strip_prefix("# Subtest: ") {
            self.format = Some(Format::Tap);
            self.tap_stack.truncate(depth);
            self.tap_children.truncate(depth);
            while self.tap_stack.len() < depth {
                self.tap_stack.push(String::new());
                self.tap_children.push(true);
            }
            self.tap_stack.push(name.to_string());
            self.tap_children.push(false);
            // A new subtest starts a new level with its own plan.
            self.tap_levels.truncate(depth + 1);
            let full = self.tap_name(depth, name);
            return Some(self.running(&full).into_iter().collect());
        }
        if self.format != Some(Format::Tap) {
            return None;
        }
        if trimmed.starts_with("Bail out!") {
            self.tap_bailed = true;
            let reason = trimmed.trim_start_matches("Bail out!").trim().to_string();
            self.tap_bail_reason = Some(reason.clone());
            let mut out = Vec::new();
            for i in 0..self.cases.len() {
                if !self.cases[i].state.is_final() {
                    let name = self.cases[i].name.clone();
                    out.push(self.finish(
                        &name,
                        CaseState::Blocked,
                        Some(format!("The runner bailed out: {reason}")),
                    ));
                }
            }
            return Some(out);
        }
        let (ok, rest) = if let Some(rest) = trimmed.strip_prefix("not ok") {
            (false, rest)
        } else if let Some(rest) = trimmed.strip_prefix("ok") {
            (true, rest)
        } else {
            if let Some(t) = trimmed.strip_prefix("# ") {
                self.totals_line(t);
            }
            return Some(Vec::new());
        };
        if !(rest.is_empty() || rest.starts_with(' ')) {
            return Some(Vec::new());
        }
        // A result line closes the deeper levels (their plan is checked now)
        // and counts for its own.
        self.close_tap_levels(depth + 1);
        self.tap_level(depth).seen += 1;
        let rest = rest
            .trim_start()
            .trim_start_matches(|c: char| c.is_ascii_digit())
            .trim_start();
        let rest = rest.strip_prefix("- ").unwrap_or(rest);
        let (description, directive) = match rest.split_once(" # ") {
            Some((d, dir)) => (d.trim(), Some(dir.trim())),
            None => match rest.strip_prefix("# ") {
                Some(dir) => ("", Some(dir.trim())),
                None => (rest.trim(), None),
            },
        };
        let upper = directive.map(|d| d.to_ascii_uppercase());
        let skip = upper.as_deref().is_some_and(|d| d.starts_with("SKIP"));
        let todo = upper.as_deref().is_some_and(|d| d.starts_with("TODO"));
        let description = if description.is_empty() {
            format!("test {}", self.cases.len() + 1)
        } else {
            description.replace("\\#", "#")
        };
        // The subtest this line closes had results of its own children.
        let is_parent = self.tap_children.get(depth).copied().unwrap_or(false)
            && self.tap_stack.get(depth).map(String::as_str) == Some(description.as_str());
        if depth > 0 {
            if let Some(flag) = self.tap_children.get_mut(depth - 1) {
                *flag = true;
            }
        }
        let full = self.tap_name(depth, &description);
        self.tap_stack.truncate(depth);
        self.tap_children.truncate(depth);
        if is_parent {
            let prefix = format!("{full} › ");
            let child_failed = self
                .cases
                .iter()
                .any(|c| c.name.starts_with(&prefix) && c.state == CaseState::Fail);
            if ok || child_failed {
                // Shown through its children.
                if let Some(i) = self.index.remove(&full) {
                    self.cases.remove(i);
                    for v in self.index.values_mut() {
                        if *v > i {
                            *v -= 1;
                        }
                    }
                    self.removed.push(full);
                }
                return Some(Vec::new());
            }
        }
        let (state, note) = if skip {
            (CaseState::Skipped, directive.map(str::to_string))
        } else if todo {
            (
                CaseState::Skipped,
                directive.map(|d| format!("{d} (a TODO test does not count)")),
            )
        } else if ok {
            (CaseState::Pass, None)
        } else {
            (CaseState::Fail, None)
        };
        let case = self.finish(&full, state, note);
        if state == CaseState::Fail {
            self.tap_yaml = Some((indent + 2, case.name.clone()));
        }
        Some(vec![case])
    }

    fn tap_level(&mut self, depth: usize) -> &mut TapLevel {
        if self.tap_levels.len() <= depth {
            self.tap_levels.resize(depth + 1, TapLevel::default());
        }
        &mut self.tap_levels[depth]
    }

    /// Checks the plan of every level from `from` down and forgets them.
    fn close_tap_levels(&mut self, from: usize) {
        while self.tap_levels.len() > from {
            let depth = self.tap_levels.len() - 1;
            let level = self.tap_levels.pop().unwrap_or_default();
            if let Some(planned) = level.planned.filter(|p| *p != level.seen) {
                let place = match self.tap_stack.get(depth.wrapping_sub(1)) {
                    Some(name) if depth > 0 && !name.is_empty() => format!(" in {name}"),
                    _ => String::new(),
                };
                self.plan_problems.push(format!(
                    "TAP plan 1..{planned}{place} but {} result{} reported",
                    level.seen,
                    if level.seen == 1 { "" } else { "s" }
                ));
            }
        }
    }

    /// Why the output cannot be taken as the whole suite: a plan that was not
    /// met or a bail out. Valid after [`Parser::finish_run`].
    pub fn incomplete(&self) -> Option<String> {
        let mut parts = self.plan_problems.clone();
        if self.tap_bailed {
            parts.push(match self.tap_bail_reason.as_deref() {
                Some(reason) if !reason.is_empty() => format!("the runner bailed out: {reason}"),
                _ => "the runner bailed out".into(),
            });
        }
        (!parts.is_empty()).then(|| parts.join("; "))
    }

    /// Zero-count and count signatures of runners that print no per-test
    /// list (go, jest, pytest, vitest).
    fn runner_signature(&mut self, line: &str) {
        let line = line.trim();
        let lower = line.to_ascii_lowercase();
        // go: `ok  pkg  0.3s [no tests to run]`, `?  pkg  [no test files]`.
        if line.starts_with("ok") && line[2..].starts_with([' ', '\t']) {
            if lower.contains("[no tests to run]") {
                self.zero_signal = true;
            } else {
                self.count_signal = true;
            }
        } else if line.starts_with('?') && lower.contains("[no test files]") {
            self.zero_signal = true;
        }
        // jest and vitest: `Tests:  0 total`, `Tests  3 passed (3)`.
        let words: Vec<&str> = lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        if words.first() == Some(&"tests") {
            let numbers: Vec<(u64, &str)> = words
                .windows(2)
                .filter_map(|w| w[0].parse().ok().map(|n| (n, w[1])))
                .collect();
            if numbers.iter().any(|(n, _)| *n > 0) {
                self.count_signal = true;
            } else if numbers.iter().any(|(n, w)| *n == 0 && *w == "total") {
                self.zero_signal = true;
            }
        }
        // Other runners that print no per-test list.
        let number_before = |word: &str, then: &[&str]| -> Option<u64> {
            words
                .windows(3)
                .find(|w| w[1] == word && then.contains(&w[2]))
                .and_then(|w| w[0].parse().ok())
        };
        let number_after = |prefix: &[&str]| -> Option<u64> {
            words
                .windows(prefix.len() + 1)
                .find(|w| w[..prefix.len()] == *prefix)
                .and_then(|w| w[prefix.len()].parse().ok())
        };
        let mut found: Vec<Option<u64>> = Vec::new();
        // mocha `3 passing`; minitest `3 runs, 5 assertions`.
        if words.len() >= 2 && words[1] == "passing" {
            found.push(words[0].parse().ok());
        }
        if words.get(1).is_some_and(|w| *w == "runs" || *w == "run") && words.len() > 2 {
            found.push(words[0].parse().ok());
        }
        // dotnet `Total tests: 0`; maven `Tests run: 0, Failures: 0`.
        if line_starts(&lower, "total tests") || lower.contains("tests run:") {
            let head: &[&str] = if lower.contains("tests run:") {
                &["tests", "run"]
            } else {
                &["total", "tests"]
            };
            found.push(number_after(head));
        }
        // dotnet `Passed!  - Failed: 0, Passed: 0, Skipped: 0, Total: 0`.
        if line_starts(&lower, "passed!") {
            found.push(number_after(&["total"]));
        }
        // ctest `100% tests passed, 0 tests failed out of 5`.
        if lower.contains("tests passed") && lower.contains("out of") {
            found.push(number_after(&["out", "of"]));
        }
        // phpunit `OK (3 tests, 5 assertions)`.
        if words.first() == Some(&"ok") && words.get(2) == Some(&"tests") {
            found.push(words.get(1).and_then(|w| w.parse().ok()));
        }
        // JUnit and gradle summaries: `0 tests completed`.
        found.push(number_before("tests", &["completed", "found"]));
        for n in found {
            match n {
                Some(0) => self.zero_signal = true,
                Some(_) => self.count_signal = true,
                None => {}
            }
        }
        // gradle `> Task :app:test NO-SOURCE` (it ran no test) or `:app:test`.
        if line.starts_with("> Task") && (lower.contains(":test") || lower.contains(":check")) {
            if lower.contains("no-source") {
                self.zero_signal = true;
            } else if !lower.contains("skipped") {
                self.count_signal = true;
            }
        }
        if lower.contains("no test is available")
            || lower.contains("no tests executed")
            || lower.contains("no tests were found")
            || lower.contains("no tests found, exiting with code 0")
            || lower.contains("no tests ran")
            || lower.contains("no tests found for given includes")
            || lower.contains("no test files found")
            || lower.contains("collected 0 items")
        {
            self.zero_signal = true;
        }
    }

    /// A runner that prints no list of tests said it ran none and nothing
    /// else reported tests.
    fn runner_ran_nothing(&self) -> bool {
        self.zero_signal && !self.count_signal
    }

    fn totals_line(&mut self, line: &str) {
        self.runner_signature(line);
        let lower = line.to_ascii_lowercase();
        let has_count = |word: &str| {
            lower
                .split(|c: char| !c.is_ascii_alphanumeric())
                .collect::<Vec<_>>()
                .windows(2)
                .any(|w| w[0].parse::<u64>().is_ok() && w[1] == word)
        };
        if has_count("passed") || has_count("failed") || has_count("tests") {
            self.totals = Some(line.trim().to_string());
        }
    }

    /// Closes the run: cases still waiting or running get a final state from
    /// how the command ended, and a runner without per-test output becomes a
    /// labelled group. Returns the overall state.
    pub fn finish_run(&mut self, check: &str, end: &End) -> (CaseState, Vec<Case>, Option<String>) {
        let mut changed = Vec::new();
        let reported = self.cases.iter().any(|c| c.state.is_final() && !c.reused);
        for i in 0..self.cases.len() {
            if self.cases[i].state.is_final() {
                continue;
            }
            let name = self.cases[i].name.clone();
            let (state, why) = match end {
                End::Cancelled => (
                    CaseState::Cancelled,
                    "Cancelled before it finished.".to_string(),
                ),
                End::TimedOut(limit) => (
                    CaseState::Blocked,
                    format!("Stopped after the {}s time limit.", limit.as_secs()),
                ),
                End::SpawnFailed(error) => {
                    (CaseState::Blocked, format!("Could not start: {error}"))
                }
                End::Exited(_) if self.cases[i].state == CaseState::Running => (
                    CaseState::Fail,
                    "The process ended while this test was running.".to_string(),
                ),
                End::Exited(code) if *code != Some(0) && !reported => (
                    CaseState::Blocked,
                    format!(
                        "Did not run: the command exited with {} before reporting tests.",
                        code_text(*code)
                    ),
                ),
                End::Exited(_) => {
                    // Expected from the previous run but not reported now:
                    // the test no longer exists.
                    self.cases[i].name.clear();
                    continue;
                }
            };
            changed.push(self.finish(&name, state, Some(why)));
        }
        self.cases.retain(|c| !c.name.is_empty());
        self.index = self
            .cases
            .iter()
            .enumerate()
            .map(|(i, c)| (c.name.clone(), i))
            .collect();
        let totals = self.totals.clone();
        let group_label = |what: &str| match &totals {
            Some(t) => format!("{check} · {what} ({t})"),
            None => format!("{check} · {what}"),
        };
        // Plans still open at the end (the level that never closed).
        self.close_tap_levels(0);
        let incomplete = self.incomplete();
        let listing = matches!(self.format, Some(Format::Libtest | Format::Tap));
        if self.cases.is_empty() {
            let (state, why) = match end {
                End::Cancelled => (CaseState::Cancelled, Some("Cancelled.".to_string())),
                End::TimedOut(limit) => (
                    CaseState::Blocked,
                    Some(format!(
                        "Stopped after the {}s time limit.",
                        limit.as_secs()
                    )),
                ),
                End::SpawnFailed(e) => (CaseState::Blocked, Some(format!("Could not start: {e}"))),
                // pytest exits with 5 when it collected nothing.
                End::Exited(Some(0 | 5))
                    if self.runner_ran_nothing()
                        || matches!(end, End::Exited(Some(0)))
                            && (listing || self.totals_say_zero()) =>
                {
                    (
                    CaseState::Blocked,
                    Some(
                        "0 tests executed: the command succeeded but ran no test, so nothing was checked."
                            .to_string(),
                    ),
                    )
                }
                End::Exited(Some(0)) => (CaseState::Pass, None),
                End::Exited(code @ (Some(126) | Some(127))) => (
                    CaseState::Blocked,
                    Some(format!(
                        "The command could not run (exit {}).",
                        code_text(*code)
                    )),
                ),
                End::Exited(code) if self.build_failed => (
                    CaseState::Blocked,
                    Some(format!(
                        "The build failed (exit {}); no test ran.",
                        code_text(*code)
                    )),
                ),
                End::Exited(code) => (
                    CaseState::Fail,
                    Some(format!("The command exited with {}.", code_text(*code))),
                ),
            };
            let zero = state == CaseState::Blocked && matches!(end, End::Exited(Some(0 | 5)));
            if self.format.is_none() {
                self.format = Some(Format::Totals);
            }
            let mut case = Case::new(&format!("{check} (whole command)"), state);
            case.group = true;
            case.label = group_label(if zero {
                "0 executed"
            } else {
                "whole command, no per-test output"
            });
            case.failure = why;
            self.cases.push(case.clone());
            self.index.insert(case.name.clone(), 0);
            changed.push(case);
            let overall = self.verdict(end, incomplete.as_deref());
            return (overall, changed, incomplete);
        }
        // The process did not end by itself: say so with a tile of its own
        // when no test tile already carries it, so the cases that did pass
        // never read as the whole result.
        let marker = match end {
            End::Cancelled => Some((
                CaseState::Cancelled,
                "Cancelled before it finished.".to_string(),
            )),
            End::TimedOut(limit) => Some((
                CaseState::Blocked,
                format!(
                    "Stopped after the {}s time limit; the tests that passed before it do not make the check pass.",
                    limit.as_secs()
                ),
            )),
            End::SpawnFailed(e) => Some((CaseState::Blocked, format!("Could not start: {e}"))),
            End::Exited(_) => None,
        };
        if let Some((state, why)) = marker {
            if !self.cases.iter().any(|c| c.state == state) {
                let mut case = Case::new(&format!("{check} (process)"), state);
                case.group = true;
                case.label = group_label("the run did not finish");
                case.failure = Some(why);
                self.index.insert(case.name.clone(), self.cases.len());
                self.cases.push(case.clone());
                changed.push(case);
            }
        }
        if let End::Exited(code) = end {
            let all_clear = self
                .cases
                .iter()
                .all(|c| matches!(c.state, CaseState::Pass | CaseState::Skipped));
            if *code != Some(0) && all_clear {
                // Every reported test passed but the command did not.
                let mut case = Case::new(&format!("{check} (exit status)"), CaseState::Fail);
                case.group = true;
                case.label = group_label("exit status");
                case.failure = Some(format!(
                    "Every reported test passed, but the command exited with {}.",
                    code_text(*code)
                ));
                self.index.insert(case.name.clone(), self.cases.len());
                self.cases.push(case.clone());
                changed.push(case);
            }
        }
        if let Some(why) = &incomplete {
            if !self.cases.iter().any(|c| c.state == CaseState::Blocked)
                && matches!(end, End::Exited(Some(0)))
            {
                // A plan that was not met, or a bail out, with every reported
                // test passing: a tile says why the check is not a pass.
                let mut case = Case::new(&format!("{check} (incomplete)"), CaseState::Blocked);
                case.group = true;
                case.label = group_label("incomplete");
                case.failure = Some(format!("The output is incomplete: {why}."));
                self.index.insert(case.name.clone(), self.cases.len());
                self.cases.push(case.clone());
                changed.push(case);
            }
        }
        let overall = self.verdict(end, incomplete.as_deref());
        (overall, changed, incomplete)
    }

    /// The totals line the runner printed counts zero tests (`0 passed`,
    /// `Ran 0 tests`) and nothing else.
    fn totals_say_zero(&self) -> bool {
        let Some(totals) = &self.totals else {
            return false;
        };
        let lower = totals.to_ascii_lowercase();
        let words: Vec<&str> = lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        let counts = |word: &str| -> Vec<u64> {
            words
                .windows(2)
                .filter(|w| w[1] == word)
                .filter_map(|w| w[0].parse().ok())
                .collect()
        };
        let counted = ["passed", "tests", "failed"].map(counts);
        let any_positive = counted.iter().flatten().any(|n| *n > 0);
        let zero = counted[0].iter().chain(&counted[1]).any(|n| *n == 0);
        zero && !any_positive
    }

    fn verdict(&self, end: &End, incomplete: Option<&str>) -> CaseState {
        final_verdict(&Facts {
            ended: end.process(),
            exit_code: match end {
                End::Exited(code) => *code,
                _ => None,
            },
            format: self.format.unwrap_or(Format::Totals),
            cases: &self.cases,
            incomplete,
        })
    }
}

/// What the final verdict is decided from.
pub struct Facts<'a> {
    /// How the process ended.
    pub ended: ProcessEnd,
    pub exit_code: Option<i32>,
    pub format: Format,
    /// Every case of the run, merged: tests and the tiles that stand for the
    /// command, its exit and its completeness.
    pub cases: &'a [Case],
    /// A plan that was not met, a bail out, a partial repeat.
    pub incomplete: Option<&'a str>,
}

/// The one final verdict of a check, decided after every result was merged.
/// The registry record, the grid, the report, the engine record and the cache
/// all read what this returns; none of them reads the cases again.
///
/// * A run that was cancelled, stopped at the time limit or could not start is
///   never a pass, whatever its cases said before: a failing test still makes
///   it a failure, otherwise it is cancelled or blocked.
/// * A command that exited with anything but 0 is never a pass.
/// * Output that is known to be incomplete (TAP plan, bail out) is blocked.
/// * A runner that lists its tests (libtest, TAP) and ran none is blocked:
///   "0 executed" checked nothing. A build or lint command prints no such
///   list and passes on its exit status.
pub fn final_verdict(f: &Facts) -> CaseState {
    let any = |s: CaseState| f.cases.iter().any(|c| c.state == s);
    match f.ended {
        ProcessEnd::Cancelled => return CaseState::Cancelled,
        ProcessEnd::TimedOut | ProcessEnd::SpawnFailed => {
            return if any(CaseState::Fail) {
                CaseState::Fail
            } else {
                CaseState::Blocked
            };
        }
        ProcessEnd::Exited => {}
    }
    if any(CaseState::Cancelled) {
        return CaseState::Cancelled;
    }
    if any(CaseState::Fail) {
        return CaseState::Fail;
    }
    if any(CaseState::Blocked) {
        return CaseState::Blocked;
    }
    if f.exit_code != Some(0) {
        return CaseState::Fail;
    }
    if f.incomplete.is_some() {
        return CaseState::Blocked;
    }
    let tests: Vec<&Case> = f.cases.iter().filter(|c| !c.group).collect();
    if f.format != Format::Totals && tests.is_empty() {
        return CaseState::Blocked;
    }
    if !f.cases.is_empty() && f.cases.iter().all(|c| c.state == CaseState::Skipped) {
        return CaseState::Skipped;
    }
    if f.cases
        .iter()
        .any(|c| matches!(c.state, CaseState::Waiting | CaseState::Running))
    {
        return CaseState::Blocked;
    }
    CaseState::Pass
}

impl End {
    pub fn process(&self) -> ProcessEnd {
        match self {
            Self::Exited(_) => ProcessEnd::Exited,
            Self::Cancelled => ProcessEnd::Cancelled,
            Self::TimedOut(_) => ProcessEnd::TimedOut,
            Self::SpawnFailed(_) => ProcessEnd::SpawnFailed,
        }
    }
}

fn code_text(code: Option<i32>) -> String {
    code.map_or("a signal".into(), |c| format!("status {c}"))
}

/// How the command ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    Exited(Option<i32>),
    Cancelled,
    TimedOut(Duration),
    SpawnFailed(String),
}

// ----- selecting one test -------------------------------------------------

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn regex_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if "\\.+*?()|[]{}^$#&-~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The command that runs only `case`, or `None` when the runner cannot select
/// one test (the caller then runs the whole group).
pub fn command_for_case(command: &str, format: Format, case: &str) -> Option<String> {
    match format {
        Format::Libtest => {
            // A name that was prefixed with its suite is not a libtest filter.
            if case.contains(" · ") {
                return None;
            }
            Some(if command.contains(" -- ") || command.ends_with(" --") {
                format!("{command} {} --exact", sh_quote(case))
            } else if is_cargo_test(command) {
                format!("{command} -- {} --exact", sh_quote(case))
            } else {
                // A libtest binary run directly (`./target/tests`): filters
                // go on the last command of the line.
                format!("{command} {} --exact", sh_quote(case))
            })
        }
        Format::Tap => {
            let at = command.find("node --test")?;
            let leaf = case.rsplit(" › ").next().unwrap_or(case);
            let pattern = format!("^{}$", regex_escape(leaf));
            let insert = at + "node --test".len();
            Some(format!(
                "{} --test-name-pattern={}{}",
                &command[..insert],
                sh_quote(&pattern),
                &command[insert..]
            ))
        }
        Format::Totals => None,
    }
}

fn is_cargo_test(command: &str) -> bool {
    let words: Vec<&str> = command.split_whitespace().collect();
    words.windows(2).any(|w| w[0] == "cargo" && w[1] == "test")
}

// ----- fingerprints ---------------------------------------------------------

const SKIP_DIRS: &[&str] = &[".git", "target", "node_modules", ".traziel-evidence"];

/// Most entries read for one fingerprint; a larger tree is not reused.
const MAX_INPUT_FILES: usize = 20_000;
/// Symlinks followed in one chain before the input is given up.
const MAX_LINK_DEPTH: usize = 16;

/// Hash of the command and the content of every declared input (files and
/// directories, recursively).
///
/// A result is reusable only when its inputs are *known*, so the fingerprint
/// is a unique `unreusable:` value (never equal to another) when:
/// * the check declares no inputs;
/// * a declared input or a file under it cannot be read, or the read is
///   incomplete (a directory that cannot be listed, a broken or looping
///   symlink, more entries than [`MAX_INPUT_FILES`]);
/// * a symlink resolves outside the project, where the extent of what the
///   check reads cannot be told.
///
/// A symlink inside the project is resolved: the content of its target is
/// hashed (with the link's own path), so changing the target changes the
/// fingerprint. Only the command and the declared files are hashed: never the
/// environment, and nothing outside the declared inputs.
pub fn input_fingerprint(root: &Path, check: &TestCommand) -> String {
    match known_input_fingerprint(root, check) {
        Some(fingerprint) => fingerprint,
        None => format!("unreusable:{}", uuid::Uuid::new_v4()),
    }
}

pub(super) fn known_input_fingerprint(root: &Path, check: &TestCommand) -> Option<String> {
    if check.inputs.is_empty() {
        return None;
    }
    let canonical_root = std::fs::canonicalize(root).ok()?;
    let mut parts = vec![format!("command\0{}", check.command)];
    let mut inputs = check.inputs.clone();
    inputs.sort();
    for input in inputs {
        let path = root.join(&input);
        if std::fs::symlink_metadata(&path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            // A declared input that does not exist is a known state.
            parts.push(format!("missing\0{input}"));
            continue;
        }
        let mut files = Vec::new();
        collect_files(root, &canonical_root, &path, 0, &mut files)?;
        files.sort();
        files.dedup();
        for (rel, file) in files {
            let bytes = std::fs::read(&file).ok()?;
            parts.push(format!("file\0{rel}\0{}", super::sha256(&bytes)));
        }
    }
    Some(super::sha256(parts.join("\n").as_bytes()))
}

/// The files under `path` as `(name under the project, real path)`. `None`:
/// something could not be read completely, so the inputs are not known.
fn collect_files(
    root: &Path,
    canonical_root: &Path,
    path: &Path,
    links: usize,
    out: &mut Vec<(String, PathBuf)>,
) -> Option<()> {
    if out.len() > MAX_INPUT_FILES || links > MAX_LINK_DEPTH {
        return None;
    }
    let meta = std::fs::symlink_metadata(path).ok()?;
    let rel = |p: &Path| crate::scm::path_to_js(p.strip_prefix(root).unwrap_or(p));
    if meta.file_type().is_symlink() {
        // Resolved, and only when the target stays inside the project.
        let target = std::fs::canonicalize(path).ok()?;
        if !target.starts_with(canonical_root) {
            return None;
        }
        let target_meta = std::fs::metadata(&target).ok()?;
        if target_meta.is_file() {
            out.push((rel(path), target));
            return Some(());
        }
        if target_meta.is_dir() {
            for entry in std::fs::read_dir(&target).ok()? {
                let entry = entry.ok()?;
                // Files under a linked directory are named under the link.
                let under = path.join(entry.file_name());
                collect_files(root, canonical_root, &under, links + 1, out)?;
            }
            return Some(());
        }
        return None;
    }
    if meta.is_file() {
        out.push((rel(path), path.to_path_buf()));
        Some(())
    } else if meta.is_dir() {
        if path
            .file_name()
            .is_some_and(|n| SKIP_DIRS.contains(&n.to_string_lossy().as_ref()))
        {
            return Some(());
        }
        for entry in std::fs::read_dir(path).ok()? {
            let entry = entry.ok()?;
            collect_files(root, canonical_root, &entry.path(), links, out)?;
        }
        Some(())
    } else {
        // A socket, a device: its content cannot be known.
        None
    }
}

// ----- registry and evidence -----------------------------------------------

/// A name that is safe as one path component.
fn safe_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub fn run_dir(data_dir: &Path, run: &str) -> PathBuf {
    data_dir.join("workflow").join(safe_name(run))
}
pub fn registry_path(data_dir: &Path, run: &str) -> PathBuf {
    run_dir(data_dir, run).join("checks.json")
}

fn registry_lock() -> &'static Mutex<()> {
    static LOCK: Mutex<()> = Mutex::new(());
    &LOCK
}

pub fn load_registry(data_dir: &Path, run: &str) -> Result<Registry, String> {
    let path = registry_path(data_dir, run);
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            serde_json::from_str(&text).map_err(|e| format!("Cannot read {}: {e}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Registry::default()),
        Err(e) => Err(format!("Cannot read {}: {e}", path.display())),
    }
}

pub(super) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

fn store(data_dir: &Path, run: &str, record: &CheckRun) -> Result<(), String> {
    let _guard = registry_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut registry = load_registry(data_dir, run)?;
    registry.history.push(HistoryEntry {
        check: record.check.clone(),
        ticket: record.ticket.clone(),
        attempt: record.attempt,
        scope: record.scope.clone(),
        state: record.state,
        reused: record.reused,
        ended: record.ended,
        incomplete: record.incomplete.clone(),
        evidence: record.evidence.clone(),
        at: record.finished_at,
        failed: record
            .cases
            .iter()
            .filter(|c| matches!(c.state, CaseState::Fail | CaseState::Blocked))
            .map(|c| c.name.clone())
            .collect(),
        passed: record
            .cases
            .iter()
            .filter(|c| c.state == CaseState::Pass)
            .count(),
        total: record.cases.len(),
    });
    registry
        .checks
        .insert(key(&record.ticket, &record.check), record.clone());
    let json = serde_json::to_vec_pretty(&registry).map_err(|e| e.to_string())?;
    write_atomic(&registry_path(data_dir, run), &json)
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ----- runner ----------------------------------------------------------------

/// A started run. Dropping it does not stop the command; call [`Handle::cancel`].
pub struct Handle {
    cancel: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<CheckRun>>,
}
impl Handle {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
    pub fn canceller(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }
    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }
    pub fn join(mut self) -> CheckRun {
        self.thread
            .take()
            .expect("joined once")
            .join()
            .expect("the check runner thread panicked")
    }
}

/// Runs `request` on a background thread; `on_event` receives every change as
/// it happens, ending with [`RunEvent::Finished`].
pub fn start(
    data_dir: &Path,
    request: Request,
    on_event: impl FnMut(RunEvent) + Send + 'static,
) -> Handle {
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let data_dir = data_dir.to_path_buf();
    let thread = std::thread::Builder::new()
        .name(format!("workflow-check-{}", request.check.id))
        .spawn(move || execute(&data_dir, request, flag, on_event))
        .expect("spawn check runner thread");
    Handle {
        cancel,
        thread: Some(thread),
    }
}

/// Blocking form for callers already off the UI thread.
pub fn run(
    data_dir: &Path,
    request: Request,
    on_event: impl FnMut(RunEvent) + Send + 'static,
) -> CheckRun {
    start(data_dir, request, on_event).join()
}

enum Msg {
    Line(bool, String),
    Partial(bool, String),
    Closed,
}

const LONGEST_LINE: usize = 256 * 1024;
/// A test runner's unfinished line is short; a longer one is not read early.
const LONGEST_PARTIAL: usize = 4096;

fn reader(mut pipe: impl Read, stderr: bool, tx: mpsc::Sender<Msg>) {
    let mut buf = [0u8; 8192];
    let mut pending: Vec<u8> = Vec::new();
    loop {
        match pipe.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                pending.extend_from_slice(&buf[..n]);
                while let Some(pos) = pending.iter().position(|&b| b == b'\n') {
                    let line: Vec<u8> = pending.drain(..=pos).collect();
                    let text = String::from_utf8_lossy(&line[..line.len() - 1]).to_string();
                    if tx.send(Msg::Line(stderr, text)).is_err() {
                        return;
                    }
                }
                // A line with no end is cut: kept whole it would be searched
                // and copied again on every read.
                if pending.len() > LONGEST_LINE {
                    let text = String::from_utf8_lossy(&pending).to_string();
                    pending.clear();
                    if tx.send(Msg::Line(stderr, text)).is_err() {
                        return;
                    }
                }
                if !pending.is_empty() && pending.len() <= LONGEST_PARTIAL {
                    let _ = tx.send(Msg::Partial(
                        stderr,
                        String::from_utf8_lossy(&pending).to_string(),
                    ));
                }
            }
        }
    }
    if !pending.is_empty() {
        let _ = tx.send(Msg::Line(
            stderr,
            String::from_utf8_lossy(&pending).to_string(),
        ));
    }
    let _ = tx.send(Msg::Closed);
}

fn shell(command: &str) -> std::process::Command {
    #[cfg(unix)]
    {
        let mut c = std::process::Command::new("/bin/sh");
        c.arg("-c").arg(command);
        c
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut c = std::process::Command::new("cmd.exe");
        // As written: `cmd` does not read the `\"` that `arg` would make of a
        // quote. With `/S` it only takes off the outer pair.
        c.args(["/D", "/S", "/C"]).raw_arg(format!("\"{command}\""));
        c
    }
}

fn execute(
    data_dir: &Path,
    request: Request,
    cancel: Arc<AtomicBool>,
    mut emit: impl FnMut(RunEvent),
) -> CheckRun {
    let started_at = now();
    let started = Instant::now();
    let check = &request.check;
    let registry = load_registry(data_dir, &request.run).ok();
    let previous = registry
        .as_ref()
        .and_then(|r| r.get(&request.ticket, &check.id).cloned());
    let attempt = previous.as_ref().map_or(1, |p| p.attempt + 1);
    let evidence_name = if request.ticket.is_empty() {
        format!("{}-{attempt}.log", check.id)
    } else {
        format!("{}-{}-{attempt}.log", safe_name(&request.ticket), check.id)
    };
    let evidence = run_dir(data_dir, &request.run)
        .join("evidence")
        .join(evidence_name);

    // Reuse an unchanged PASS: only a complete, uncancelled run that ended by
    // itself with status 0, on inputs that are known (`reusable_for`).
    if request.selection == Selection::All && !request.force && !check.inputs.is_empty() {
        let own = previous
            .as_ref()
            .filter(|p| p.reusable_for(&request.fingerprint, &check.command));
        // Another ticket's identical, unchanged PASS may be reused too, unless
        // this ticket already has a run on these very inputs that did not pass.
        let other = if own.is_some() || request.ticket.is_empty() {
            None
        } else {
            registry.as_ref().and_then(|r| {
                r.checks
                    .values()
                    .filter(|o| {
                        o.check == check.id
                            && !o.ticket.is_empty()
                            && o.ticket != request.ticket
                            && o.reusable_for(&request.fingerprint, &check.command)
                    })
                    .filter(|_| {
                        previous
                            .as_ref()
                            .is_none_or(|p| p.fingerprint != request.fingerprint)
                    })
                    .max_by_key(|o| o.finished_at)
            })
        };
        if let Some(prev) = own.or(other) {
            let mut record = prev.clone();
            record.ticket = request.ticket.clone();
            record.reused = true;
            record.attempt = attempt;
            record.started_at = started_at;
            record.finished_at = started_at;
            record.duration_ms = 0;
            if own.is_none() {
                // Its origin stays the ticket that really ran it.
                record.reused_from = prev
                    .reused_from
                    .clone()
                    .or_else(|| Some(prev.ticket.clone()));
            }
            record.note = Some(match (own.is_none(), &record.reused_from) {
                (true, Some(from)) => format!(
                    "Reused from ticket {from}: inputs unchanged since its attempt {} (fingerprint {}).",
                    prev.attempt,
                    short(&prev.fingerprint)
                ),
                _ => format!(
                    "Reused: inputs unchanged since attempt {} (fingerprint {}).",
                    prev.attempt,
                    short(&prev.fingerprint)
                ),
            });
            for case in &mut record.cases {
                case.reused = true;
            }
            emit(RunEvent::Started {
                check: check.id.clone(),
                attempt,
                evidence: record.evidence.clone(),
                scope: Scope::All,
            });
            for case in &record.cases {
                emit(RunEvent::Case {
                    check: check.id.clone(),
                    case: case.clone(),
                });
            }
            if let Err(e) = store(data_dir, &request.run, &record) {
                record.note = Some(format!(
                    "{} Not saved: {e}",
                    record.note.unwrap_or_default()
                ));
            }
            emit(RunEvent::Finished(Box::new(record.clone())));
            return record;
        }
    }

    // What to run.
    let (executed, scope, note) = match &request.selection {
        Selection::All => (check.command.clone(), Scope::All, None),
        Selection::Case(case) => {
            let format = previous
                .as_ref()
                .map(|p| p.format)
                .unwrap_or(Format::Totals);
            match command_for_case(&check.command, format, case) {
                Some(cmd) => (cmd, Scope::Case(case.clone()), None),
                None => (
                    check.command.clone(),
                    Scope::Group(case.clone()),
                    Some(format!(
                        "This runner cannot run one test by itself, so the whole `{}` group ran again for {case}.",
                        check.id
                    )),
                ),
            }
        }
    };
    // Repeating one test: other tests the runner mentions (as filtered out or
    // skipped) say nothing about their real state, so they are not shown.
    let only = match &scope {
        Scope::Case(name) => Some(name.clone()),
        _ => None,
    };
    let mut emit = move |event: RunEvent| {
        let shown = match (&event, &only) {
            (RunEvent::Case { case, .. }, Some(name)) => &case.name == name,
            (RunEvent::Removed { .. }, Some(_)) => false,
            _ => true,
        };
        if shown {
            emit(event)
        }
    };
    let mut parser = Parser::default();
    match (&scope, &previous) {
        (Scope::Case(case), _) => parser.expect([case.clone()]),
        (_, Some(prev)) => parser.expect(
            prev.cases
                .iter()
                .filter(|c| !c.group)
                .map(|c| c.name.clone()),
        ),
        _ => {}
    }
    emit(RunEvent::Started {
        check: check.id.clone(),
        attempt,
        evidence: evidence.clone(),
        scope: scope.clone(),
    });
    for case in parser.cases() {
        emit(RunEvent::Case {
            check: check.id.clone(),
            case: case.clone(),
        });
    }

    let mut log = std::fs::create_dir_all(evidence.parent().unwrap())
        .and_then(|_| std::fs::File::create(&evidence))
        .ok();
    if let Some(log) = log.as_mut() {
        let _ = writeln!(
            log,
            "# check: {}\n# command: {}\n# executed: {executed}\n# cwd: {}\n# fingerprint: {}\n# attempt: {attempt}\n# started: {started_at}",
            check.id,
            check.command,
            request.cwd.display(),
            request.fingerprint
        );
    }

    let mut command = shell(&executed);
    command
        .current_dir(&request.cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    // Test commands never see the app's session credentials.
    for (key, _) in std::env::vars_os() {
        let key = key.to_string_lossy();
        if key.starts_with("TRAZIEL_APP_")
            || key.starts_with("TRAZIEL_VISUAL_")
            || key == "TRAZIEL_HARNESS_PARENT"
        {
            command.env_remove(key.as_ref());
        }
    }
    crate::process::isolate_group(&mut command);

    let end = match command.spawn() {
        Err(error) => End::SpawnFailed(error.to_string()),
        Ok(mut child) => {
            let (tx, rx) = mpsc::channel();
            let out = child.stdout.take().map(|p| {
                let tx = tx.clone();
                std::thread::spawn(move || reader(p, false, tx))
            });
            let err = child.stderr.take().map(|p| {
                let tx = tx.clone();
                std::thread::spawn(move || reader(p, true, tx))
            });
            drop(tx);
            let mut open = out.is_some() as u8 + err.is_some() as u8;
            let mut status: Option<Option<i32>> = None;
            let mut stopped: Option<End> = None;
            let mut exited_at: Option<Instant> = None;
            loop {
                match rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(Msg::Line(is_err, text)) => {
                        if let Some(log) = log.as_mut() {
                            let _ = if is_err {
                                writeln!(log, "stderr| {text}")
                            } else {
                                writeln!(log, "{text}")
                            };
                        }
                        let changed = if is_err {
                            parser.stderr_line(&text);
                            Vec::new()
                        } else {
                            parser.line(&text)
                        };
                        for mut case in changed {
                            case.evidence = Some(evidence.clone());
                            emit(RunEvent::Case {
                                check: check.id.clone(),
                                case,
                            });
                        }
                        for name in parser.take_removed() {
                            emit(RunEvent::Removed {
                                check: check.id.clone(),
                                name,
                            });
                        }
                    }
                    Ok(Msg::Partial(is_err, text)) => {
                        if !is_err {
                            for case in parser.partial(&text) {
                                emit(RunEvent::Case {
                                    check: check.id.clone(),
                                    case,
                                });
                            }
                        }
                    }
                    Ok(Msg::Closed) => open = open.saturating_sub(1),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => open = 0,
                }
                if status.is_none() {
                    if stopped.is_none() {
                        if cancel.load(Ordering::SeqCst) {
                            stopped = Some(End::Cancelled);
                        } else if let Some(limit) =
                            request.timeout.filter(|l| started.elapsed() >= *l)
                        {
                            stopped = Some(End::TimedOut(limit));
                        }
                        if stopped.is_some() {
                            // The leader is unreaped, so its group id is ours.
                            crate::process::kill_group(child.id());
                        }
                    }
                    if let Ok(Some(exit)) = child.try_wait() {
                        status = Some(exit.code());
                        exited_at = Some(Instant::now());
                    }
                }
                if status.is_some() && open == 0 {
                    break;
                }
                // A descendant that outlives the leader keeps the pipes open.
                if exited_at.is_some_and(|t| t.elapsed() > Duration::from_secs(2)) {
                    crate::process::kill_group(child.id());
                    if exited_at.is_some_and(|t| t.elapsed() > Duration::from_secs(4)) {
                        break;
                    }
                }
            }
            for handle in [out, err].into_iter().flatten() {
                if handle.is_finished() {
                    let _ = handle.join();
                }
            }
            stopped.unwrap_or(End::Exited(status.flatten()))
        }
    };
    let exit_code = match &end {
        End::Exited(code) => *code,
        _ => None,
    };
    let (mut state, changed, parser_note) = parser.finish_run(&check.id, &end);
    for mut case in changed {
        case.evidence = Some(evidence.clone());
        emit(RunEvent::Case {
            check: check.id.clone(),
            case,
        });
    }
    let finished_at = now();
    let mut cases: Vec<Case> = parser
        .cases()
        .iter()
        .cloned()
        .map(|mut c| {
            c.evidence.get_or_insert_with(|| evidence.clone());
            c
        })
        .collect();
    let mut format = parser.format().unwrap_or(Format::Totals);
    let mut incomplete = parser_note;
    let mut fingerprint = request.fingerprint.clone();

    // A repeated single test updates only that tile of the previous record.
    // The repeat is diagnostic: it replaces a full validation only when the
    // process ended well, nothing else of the previous record is open and its
    // inputs are the ones this repeat ran on (`merge_repeat`).
    if let (Scope::Case(name), Some(prev)) = (&scope, &previous) {
        let mut target = cases
            .iter()
            .find(|c| &c.name == name && !c.group)
            .cloned()
            .unwrap_or_else(|| {
                let mut case = Case::new(name, CaseState::Blocked);
                case.failure = Some(match &end {
                    End::Cancelled => "Cancelled before it finished.".into(),
                    _ => format!(
                        "The repeat did not report this test (exit {}); see the evidence.",
                        code_text(exit_code)
                    ),
                });
                if matches!(end, End::Cancelled) {
                    case.state = CaseState::Cancelled;
                }
                case
            });
        target.evidence = Some(evidence.clone());
        // Tiles for the command itself (its exit, a run that did not finish):
        // kept with the repeat that caused them.
        let own = format!(" [repeat of {name}]");
        let extra: Vec<Case> = cases
            .iter()
            .filter(|c| c.group)
            .cloned()
            .map(|mut c| {
                c.name = format!("{}{own}", c.name);
                c
            })
            .collect();
        let mut merged = prev.cases.clone();
        merged.retain(|c| !(c.group && c.name.ends_with(&own)));
        match merged.iter_mut().find(|c| &c.name == name) {
            Some(slot) => *slot = target.clone(),
            None => merged.push(target.clone()),
        }
        merged.extend(extra.iter().cloned());
        for case in &extra {
            emit(RunEvent::Case {
                check: check.id.clone(),
                case: case.clone(),
            });
        }
        if !cases.iter().any(|c| &c.name == name) {
            emit(RunEvent::Case {
                check: check.id.clone(),
                case: target,
            });
        }
        cases = merged;
        format = prev.format;
        let current = known_fingerprint(&request.fingerprint)
            && prev.fingerprint == request.fingerprint
            && prev.ended == ProcessEnd::Exited
            && prev.incomplete.is_none();
        incomplete = if current {
            incomplete
        } else {
            // What was not repeated comes from an earlier run: keep that
            // run's inputs on the record, and say what is missing.
            fingerprint = prev.fingerprint.clone();
            Some(
                "only one test was repeated and the rest is from an earlier run; run the whole check"
                    .into(),
            )
        };
        let decided = final_verdict(&Facts {
            ended: end.process(),
            exit_code,
            format,
            cases: &cases,
            incomplete: incomplete.as_deref(),
        });
        state = decided;
        if state == CaseState::Blocked
            && !cases.iter().any(|c| c.state == CaseState::Blocked)
            && incomplete.is_some()
        {
            let mut case = Case::new(
                &format!("{} (partial repeat)", check.id),
                CaseState::Blocked,
            );
            case.group = true;
            case.label = format!("{} · partial repeat", check.id);
            case.failure = incomplete.clone();
            case.evidence = Some(evidence.clone());
            cases.retain(|c| c.name != case.name);
            cases.push(case.clone());
            emit(RunEvent::Case {
                check: check.id.clone(),
                case,
            });
        }
    }
    debug_assert_eq!(
        state,
        final_verdict(&Facts {
            ended: end.process(),
            exit_code,
            format,
            cases: &cases,
            incomplete: incomplete.as_deref(),
        }),
        "the state is the one final verdict"
    );
    if let Some(log) = log.as_mut() {
        let _ = writeln!(
            log,
            "# end: {end:?}\n# state: {}\n# finished: {finished_at}",
            state.label()
        );
    }
    let record = CheckRun {
        check: check.id.clone(),
        ticket: request.ticket.clone(),
        reused_from: None,
        command: check.command.clone(),
        executed,
        cwd: request.cwd.clone(),
        mandatory: check.mandatory,
        fingerprint,
        format,
        attempt,
        scope,
        state,
        reused: false,
        ended: end.process(),
        exit_code,
        incomplete,
        started_at,
        finished_at,
        duration_ms: started.elapsed().as_millis() as u64,
        cases,
        evidence,
        note,
    };
    let mut record = record;
    if let Err(e) = store(data_dir, &request.run, &record) {
        record.note = Some(format!(
            "{}Not saved: {e}",
            record.note.map(|n| n + " ").unwrap_or_default()
        ));
    }
    emit(RunEvent::Finished(Box::new(record.clone())));
    record
}

fn short(hash: &str) -> &str {
    let hex = hash.strip_prefix("sha256:").unwrap_or(hash);
    &hex[..hex.len().min(12)]
}
