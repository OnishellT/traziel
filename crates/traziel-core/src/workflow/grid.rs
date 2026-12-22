//! Step 9 for the UI: the live test grid of one ticket as plain data.
//!
//! The grid is built from two things only: what the runner really reported
//! ([`RunEvent`]) and what was stored by the last runs (`checks.json`). A tile
//! changes state only because an event says so; there is no progress timer
//! here. [`start`] runs a ticket's checks one after another on a background
//! thread (reusing [`checks::start`], so reuse by fingerprint, one-test
//! repeats, evidence and cancelling through the process group are the
//! runner's), and [`record`] hands each finished result to the engine when the
//! ticket has a version submitted for checking.
use super::checks::{
    self, Case, CaseState, CheckRun, Registry, Request, RunEvent, Scope, Selection,
};
use super::engine::{Applied, Config, Engine, State};
use super::facts;
use super::flow;
use super::log::EventLog;
use super::settings::TestCommand;
use super::ticket::{Outcome, Stamp};
use crate::store::Store;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

// ----- what a ticket checks ---------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedCheck {
    pub id: String,
    /// The ticket's own word on whether the check is mandatory.
    pub mandatory: bool,
    /// `None` when the project settings have no command for this check.
    pub command: Option<TestCommand>,
}

/// A ticket's checks resolved against its project's test commands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub run: String,
    pub ticket: String,
    pub project: PathBuf,
    pub checks: Vec<PlannedCheck>,
    /// The ticket's time budget, which also bounds each command.
    pub timeout: Option<Duration>,
    /// What the checks of this plan are launched against: ticket, attempt,
    /// scope, code and test configuration, taken when they are launched
    /// ([`stamped`]). `None`: the ticket has no version handed in.
    pub stamp: Option<Stamp>,
    /// Mandatory checks whose only results belong to another version of the
    /// ticket: what is shown for them is not evidence for the current one.
    pub stale: Vec<String>,
}
impl Plan {
    pub fn check(&self, id: &str) -> Option<&PlannedCheck> {
        self.checks.iter().find(|c| c.id == id)
    }
}

/// Reads the run and the project's settings: blocking store I/O.
pub fn plan(store: &Store, run: &str, ticket: &str) -> Result<Plan, String> {
    let state = State::replay(run, &EventLog::load(store, run)?);
    let found = state
        .ticket(ticket)
        .ok_or_else(|| format!("Run {run} has no ticket {ticket}."))?;
    let project = PathBuf::from(&state.project);
    let resolved = flow::resolved(store, &project)?;
    let timeout = resolved
        .limits
        .value
        .as_ref()
        .map(|l| Duration::from_secs(u64::from(l.ticket_minutes.max(1)) * 60));
    let checks = found
        .spec
        .checks
        .iter()
        .map(|spec| PlannedCheck {
            id: spec.id.clone(),
            mandatory: spec.mandatory,
            command: resolved
                .test_commands
                .iter()
                .find(|c| c.id == spec.id)
                .map(|c| TestCommand {
                    mandatory: spec.mandatory,
                    ..c.clone()
                }),
        })
        .collect();
    Ok(Plan {
        run: run.into(),
        ticket: ticket.into(),
        project,
        checks,
        timeout,
        stamp: found.stamp(crate::time::now_ms()),
        stale: found.stale_checks(),
    })
}

/// `plan` tied to what its ticket is NOW. Call it when the checks are
/// launched: the plan may have been read before the ticket was handed in
/// again. When the store cannot be read the plan keeps the identity it had,
/// so a result can only end up in the history, never on a newer version.
/// Blocking store I/O.
pub fn stamped(store: &Store, plan: &Plan, launched: u64) -> Plan {
    let mut plan = plan.clone();
    if let Ok(events) = EventLog::load(store, &plan.run) {
        let state = State::replay(&plan.run, &events);
        plan.stamp = state.ticket(&plan.ticket).and_then(|t| t.stamp(launched));
    }
    plan
}

// ----- the grid ---------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
    Idle,
    /// Asked for, waiting for the checks before it.
    Queued,
    Running,
}

/// One check of the ticket and the tiles it reported.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub check: String,
    pub command: String,
    pub mandatory: bool,
    /// `false`: the ticket names a check the project has no command for.
    pub configured: bool,
    pub activity: Activity,
    pub attempt: u32,
    pub scope: Option<Scope>,
    /// The state of the last finished run; `None` when it never ran.
    pub state: Option<CaseState>,
    pub reused: bool,
    /// The ticket whose identical run this result was reused from; the
    /// result is not this ticket's own run.
    pub reused_from: Option<String>,
    pub exit_code: Option<i32>,
    pub duration_ms: Option<u64>,
    pub cases: Vec<Case>,
    pub evidence: Option<PathBuf>,
    pub note: Option<String>,
    /// What the state alone does not say (stopped at the time limit,
    /// cancelled, incomplete output, 0 executed): [`CheckRun::detail`].
    pub detail: Option<String>,
    /// The result shown belongs to another version of the ticket.
    pub stale: bool,
    /// The run ended before it could answer (stopped, cancelled, could not
    /// start, incomplete output): what it did report is partial.
    pub interrupted: bool,
    index: HashMap<String, usize>,
}
impl Row {
    fn new(check: &str, command: &str, mandatory: bool, configured: bool) -> Self {
        Self {
            check: check.into(),
            command: command.into(),
            mandatory,
            configured,
            activity: Activity::Idle,
            attempt: 0,
            scope: None,
            state: None,
            reused: false,
            reused_from: None,
            exit_code: None,
            duration_ms: None,
            cases: Vec::new(),
            evidence: None,
            note: None,
            detail: None,
            stale: false,
            interrupted: false,
            index: HashMap::new(),
        }
    }
    fn refresh(&mut self, run: &CheckRun) {
        self.command = run.command.clone();
        self.attempt = run.attempt;
        self.scope = Some(run.scope.clone());
        self.state = Some(run.state);
        self.reused = run.reused;
        self.reused_from = run.reused_from.clone();
        self.exit_code = run.exit_code;
        self.duration_ms = Some(run.duration_ms);
        self.evidence = Some(run.evidence.clone());
        self.note = run.note.clone();
        self.detail = run.detail();
        self.interrupted = run.ended != checks::ProcessEnd::Exited || run.incomplete.is_some();
        self.set_cases(run.cases.clone());
    }
    fn set_cases(&mut self, cases: Vec<Case>) {
        self.cases = cases;
        self.reindex();
    }
    fn reindex(&mut self) {
        self.index = self
            .cases
            .iter()
            .enumerate()
            .map(|(i, c)| (c.name.clone(), i))
            .collect();
    }
    pub fn case(&self, name: &str) -> Option<&Case> {
        self.index.get(name).map(|&i| &self.cases[i])
    }
    fn upsert(&mut self, case: &Case) {
        match self.index.get(&case.name) {
            Some(&i) => self.cases[i] = case.clone(),
            None => {
                self.index.insert(case.name.clone(), self.cases.len());
                self.cases.push(case.clone());
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub total: usize,
    /// Tiles in a final state (pass, fail, blocked, skipped, cancelled).
    pub finished: usize,
    pub pass: usize,
    pub fail: usize,
    pub blocked: usize,
    pub skipped: usize,
    pub cancelled: usize,
    pub running: usize,
    pub waiting: usize,
    pub reused: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Grid {
    pub run: String,
    pub ticket: String,
    pub rows: Vec<Row>,
}

impl Grid {
    /// The ticket's checks with the latest stored result of each.
    pub fn new(plan: &Plan, registry: &Registry) -> Self {
        let rows = plan
            .checks
            .iter()
            .map(|check| {
                let mut row = Row::new(
                    &check.id,
                    check.command.as_ref().map_or("", |c| c.command.as_str()),
                    check.mandatory,
                    check.command.is_some(),
                );
                // Only this ticket's own results: the same check id of
                // another ticket is another run.
                if let Some(run) = registry.get(&plan.ticket, &check.id) {
                    row.refresh(run);
                    row.mandatory = check.mandatory;
                }
                row.stale = plan.stale.contains(&check.id);
                row
            })
            .collect();
        Self {
            run: plan.run.clone(),
            ticket: plan.ticket.clone(),
            rows,
        }
    }

    pub fn row(&self, check: &str) -> Option<&Row> {
        self.rows.iter().find(|r| r.check == check)
    }
    fn row_mut(&mut self, check: &str) -> Option<&mut Row> {
        self.rows.iter_mut().find(|r| r.check == check)
    }

    pub fn queue(&mut self, check: &str) {
        if let Some(row) = self.row_mut(check) {
            if row.activity == Activity::Idle {
                row.activity = Activity::Queued;
            }
        }
    }
    /// A queued check that was never started (the run was cancelled first).
    pub fn unqueue(&mut self, check: &str) {
        if let Some(row) = self.row_mut(check) {
            if row.activity == Activity::Queued {
                row.activity = Activity::Idle;
            }
        }
    }

    /// Applies what the runner reported. Returns whether the grid changed.
    pub fn apply(&mut self, event: &RunEvent) -> bool {
        match event {
            RunEvent::Started {
                check,
                attempt,
                evidence,
                scope,
            } => {
                let Some(row) = self.row_mut(check) else {
                    return false;
                };
                row.activity = Activity::Running;
                row.attempt = *attempt;
                row.scope = Some(scope.clone());
                row.evidence = Some(evidence.clone());
                row.reused = false;
                row.reused_from = None;
                row.note = None;
                row.detail = None;
                // What this run will say is not known yet: tiles it covers
                // wait, instead of keeping the previous run's result.
                for case in &mut row.cases {
                    let covered = match scope {
                        Scope::Case(name) => &case.name == name,
                        _ => true,
                    };
                    if covered {
                        case.state = if case.group {
                            CaseState::Running
                        } else {
                            CaseState::Waiting
                        };
                        case.reused = false;
                        case.failure = None;
                    }
                }
                true
            }
            RunEvent::Case { check, case } => {
                let Some(row) = self.row_mut(check) else {
                    return false;
                };
                row.upsert(case);
                true
            }
            RunEvent::Removed { check, name } => {
                let Some(row) = self.row_mut(check) else {
                    return false;
                };
                let before = row.cases.len();
                row.cases.retain(|c| &c.name != name);
                row.reindex();
                row.cases.len() != before
            }
            RunEvent::Finished(run) => {
                let Some(row) = self.row_mut(&run.check) else {
                    return false;
                };
                row.activity = Activity::Idle;
                row.refresh(run);
                // A run launched now is for the version the ticket has now.
                row.stale = false;
                true
            }
        }
    }

    pub fn tiles(&self) -> impl Iterator<Item = (&Row, &Case)> {
        self.rows
            .iter()
            .flat_map(|row| row.cases.iter().map(move |case| (row, case)))
    }

    pub fn counts(&self) -> Counts {
        let mut out = Counts::default();
        for (_, case) in self.tiles() {
            out.total += 1;
            if case.state.is_final() {
                out.finished += 1;
            }
            if case.reused {
                out.reused += 1;
            }
            match case.state {
                CaseState::Waiting => out.waiting += 1,
                CaseState::Running => out.running += 1,
                CaseState::Pass => out.pass += 1,
                CaseState::Fail => out.fail += 1,
                CaseState::Blocked => out.blocked += 1,
                CaseState::Skipped => out.skipped += 1,
                CaseState::Cancelled => out.cancelled += 1,
            }
        }
        out
    }

    /// Something is queued or running.
    pub fn busy(&self) -> bool {
        self.rows.iter().any(|r| r.activity != Activity::Idle)
    }

    /// Tiles of mandatory checks that failed or could not run: they stay on
    /// screen whatever else the grid shows.
    pub fn mandatory_failures(&self) -> Vec<(&Row, &Case)> {
        self.tiles()
            .filter(|(row, case)| {
                row.mandatory && matches!(case.state, CaseState::Fail | CaseState::Blocked)
            })
            .collect()
    }

    /// Mandatory checks that have no result at all.
    pub fn mandatory_not_run(&self) -> Vec<&Row> {
        self.rows
            .iter()
            .filter(|r| r.mandatory && r.configured && r.state.is_none() && r.cases.is_empty())
            .collect()
    }
}

// ----- running ----------------------------------------------------------------

/// What the engine did with a finished check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Recorded {
    /// Stored as this outcome for the ticket's submitted version.
    Yes(Outcome),
    /// The ticket changed or was handed in again while the check ran: the
    /// result is for another version and stays in the history only.
    OtherVersion(String),
    /// A failure of the current version arrived after the ticket was closed:
    /// the ticket and what depended on it are open again.
    Reopened(Outcome),
    /// The ticket has no version submitted for checking: the result is kept
    /// in the run's registry only.
    NotSubmitted,
    /// Not a result (the run was cancelled): the previous record stands.
    NotAResult,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Run(RunEvent),
    /// A queued check that never started.
    Dropped(String),
    Recorded(String, Recorded),
    /// Nothing is left to run.
    Idle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    pub check: String,
    pub selection: Selection,
    /// Run again even when an unchanged pass could be reused.
    pub force: bool,
}

#[derive(Default)]
struct CancelState {
    flag: AtomicBool,
    current: Mutex<Option<Arc<AtomicBool>>>,
}

/// Stops the jobs not yet started and kills the one running.
#[derive(Clone, Default)]
pub struct Cancel(Arc<CancelState>);
impl Cancel {
    pub fn cancel(&self) {
        self.0.flag.store(true, Ordering::SeqCst);
        if let Some(current) = self.0.current.lock().unwrap().as_ref() {
            current.store(true, Ordering::SeqCst);
        }
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.flag.load(Ordering::SeqCst)
    }
}

/// Runs `jobs` in order on a background thread. `record` is called on that
/// thread for every finished run, and `on_event` gets everything as it
/// happens; neither may touch UI state directly.
pub fn start(
    data_dir: PathBuf,
    plan: Plan,
    jobs: Vec<Job>,
    record: impl Fn(&CheckRun) -> Recorded + Send + 'static,
    on_event: impl Fn(Event) + Send + Sync + 'static,
) -> Cancel {
    let cancel = Cancel::default();
    let state = cancel.clone();
    let on_event = Arc::new(on_event);
    std::thread::Builder::new()
        .name(format!("workflow-grid-{}", plan.ticket))
        .spawn(move || {
            for job in jobs {
                let command = plan.check(&job.check).and_then(|c| c.command.clone());
                let Some(command) = command.filter(|_| !state.is_cancelled()) else {
                    on_event(Event::Dropped(job.check));
                    continue;
                };
                let request = Request {
                    run: plan.run.clone(),
                    ticket: plan.ticket.clone(),
                    fingerprint: checks::input_fingerprint(&plan.project, &command),
                    check: command,
                    cwd: plan.project.clone(),
                    selection: job.selection.clone(),
                    timeout: plan.timeout,
                    force: job.force,
                };
                let sink = on_event.clone();
                let handle = checks::start(&data_dir, request, move |e| sink(Event::Run(e)));
                *state.0.current.lock().unwrap() = Some(handle.canceller());
                // A cancel that came between the check above and now.
                if state.is_cancelled() {
                    handle.cancel();
                }
                let finished = handle.join();
                *state.0.current.lock().unwrap() = None;
                let recorded = record(&finished);
                on_event(Event::Recorded(job.check, recorded));
            }
            on_event(Event::Idle);
        })
        .expect("spawn test grid thread");
    cancel
}

/// A runner's failure text without its bookkeeping (TAP's YAML timing and
/// type lines), at most `max` lines.
pub fn failure_lines(text: &str, max: usize) -> Vec<&str> {
    const NOISE: [&str; 7] = [
        "duration_ms:",
        "type:",
        "failureType:",
        "code:",
        "---",
        "...",
        "stack:",
    ];
    text.lines()
        .filter(|l| {
            let t = l.trim();
            !t.is_empty() && !NOISE.iter().any(|n| t.starts_with(n))
        })
        .take(max)
        .collect()
}

/// The one line that says what went wrong: TAP's `error:` (or its first
/// line when it is a block), else the first line of the failure.
pub fn headline(text: &str) -> String {
    let lines = failure_lines(text, 64);
    for (i, line) in lines.iter().enumerate() {
        if let Some(rest) = line.trim().strip_prefix("error:") {
            let rest = rest.trim();
            if rest.starts_with(['|', '>']) {
                if let Some(next) = lines.get(i + 1) {
                    return next.trim().to_string();
                }
            } else if !rest.is_empty() {
                return rest.trim_matches('\'').to_string();
            }
        }
    }
    lines
        .first()
        .map_or(String::new(), |l| l.trim().to_string())
}

/// What a failed or blocked run says, in one line.
pub fn summary(run: &CheckRun) -> Option<String> {
    let bad: Vec<&Case> = run
        .cases
        .iter()
        .filter(|c| matches!(c.state, CaseState::Fail | CaseState::Blocked))
        .collect();
    let first = bad.first()?;
    let why = first
        .failure
        .as_deref()
        .map(headline)
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "no detail reported".into());
    let more = if bad.len() > 1 {
        format!(" (+{} more)", bad.len() - 1)
    } else {
        String::new()
    };
    Some(format!("{}: {}{more}", first.label, why.trim()))
}

/// "Failed before / passes now" for the tests this run passed that an earlier
/// run of the same check in this run failed, from the stored history. `None`
/// when no such test exists or the history cannot be read.
pub fn fixed_since(store: &Store, run_id: &str, run: &CheckRun) -> Option<String> {
    let registry = checks::load_registry(store.data_dir()?, run_id).ok()?;
    let earlier = registry
        .history
        .iter()
        .rev()
        .filter(|h| h.ticket == run.ticket && h.check == run.check && h.evidence != run.evidence)
        .find(|h| !h.failed.is_empty())?;
    let fixed: Vec<&str> = earlier
        .failed
        .iter()
        .filter(|name| {
            run.cases
                .iter()
                .any(|c| &c.name == *name && c.state == CaseState::Pass)
        })
        .map(String::as_str)
        .collect();
    let first = fixed.first()?;
    Some(format!(
        "failed before / passes now: {first}{} (it failed in {})",
        if fixed.len() > 1 {
            format!(" (+{} more)", fixed.len() - 1)
        } else {
            String::new()
        },
        earlier.evidence.display()
    ))
}

/// Hands a finished run to the engine as the ticket's result for that check.
/// Blocking store I/O.
/// Remembers that the user stopped the ticket's checks, or asked for them.
pub fn stopped(
    store: &Store,
    run: &str,
    ticket: &str,
    stopped: bool,
    at: u64,
) -> Result<(), String> {
    // No setting takes part in it.
    Engine::open(store, Config::default(), run)?.stop_checks(ticket, stopped, at)
}

pub fn record(store: &Store, plan: &Plan, run: &CheckRun, at: u64) -> Recorded {
    if run.state == CaseState::Cancelled {
        return Recorded::NotAResult;
    }
    let Some(outcome) = run.outcome() else {
        return Recorded::NotAResult;
    };
    let result = (|| {
        let Some(stamp) = &plan.stamp else {
            return Ok(Recorded::NotSubmitted);
        };
        let resolved = flow::resolved(store, &plan.project)?;
        let mut engine = Engine::open(store, Config::from_resolved(&resolved), &plan.run)?;
        let evidence = run.evidence.to_string_lossy().to_string();
        let (mut outcome, mut summary) = (outcome, summary(run));
        // A PASS nobody can read the proof of is not a pass.
        if outcome == Outcome::Pass && !run.evidence.is_file() {
            outcome = Outcome::Blocked;
            summary = Some(format!("The evidence log {evidence} cannot be read."));
        }
        // The project remembers which tests exist and which failed; a pass of
        // a test that failed before is kept in the result as the pair.
        facts::learn_run(store, &plan.project, run);
        if outcome == Outcome::Pass && summary.is_none() {
            // The baseline of a fix is the starting point; any earlier failed
            // run of the check is the fallback.
            let passing: Vec<&str> = run
                .cases
                .iter()
                .filter(|c| c.state == CaseState::Pass)
                .map(|c| c.name.as_str())
                .collect();
            summary = engine
                .state()
                .ticket(&plan.ticket)
                .and_then(|t| t.baseline.get(&run.check))
                .and_then(|b| super::reproduce::pair(b, &passing))
                .or_else(|| fixed_since(store, &plan.run, run));
        }
        let applied = engine.record_check(
            stamp,
            &run.check,
            outcome,
            None,
            Some(&evidence),
            summary.as_deref(),
            at,
        )?;
        Ok(match applied {
            Applied::History(why) => Recorded::OtherVersion(why),
            Applied::Reopened(_) => Recorded::Reopened(outcome),
            Applied::Recorded | Applied::Duplicate => Recorded::Yes(outcome),
        })
    })();
    result.unwrap_or_else(Recorded::Failed)
}

// ----- evidence ---------------------------------------------------------------

/// A few lines of the evidence log about `case`: its failure block when the
/// log has one, else the first lines that mention it, else the end of the log.
/// Reads at most the first and the last 512 KiB. Blocking file I/O.
pub fn excerpt(path: &Path, case: &str, max_lines: usize) -> Option<String> {
    const PART: u64 = 512 * 1024;
    let mut file = std::fs::File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    let mut read = |from: u64| -> Option<String> {
        let mut bytes = Vec::new();
        file.seek(SeekFrom::Start(from)).ok()?;
        (&mut file).take(PART).read_to_end(&mut bytes).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    };
    let leaf = case.rsplit(" \u{203a} ").next().unwrap_or(case);
    let find = |lines: &[&str]| {
        lines
            .iter()
            .position(|l| l.contains(&format!("---- {case} stdout ----")))
            .or_else(|| {
                lines
                    .iter()
                    .position(|l| l.trim_start().starts_with("not ok") && l.contains(leaf))
            })
            .or_else(|| {
                lines
                    .iter()
                    .position(|l| !l.starts_with('#') && l.contains(leaf))
            })
    };
    let mut text = read(0)?;
    let mut at = find(&text.lines().collect::<Vec<_>>());
    // A large log: the end of the file, not of its first part.
    if at.is_none() && size > PART {
        text = read(size - PART)?;
        at = find(&text.lines().collect::<Vec<_>>());
    }
    let lines: Vec<&str> = text.lines().collect();
    let slice: Vec<&str> = match at {
        Some(i) => lines[i..].iter().take(max_lines).copied().collect(),
        None => lines.iter().rev().take(max_lines).rev().copied().collect(),
    };
    if slice.is_empty() {
        return None;
    }
    Some(
        slice
            .iter()
            .map(|l| {
                let mut line: String = l.chars().take(200).collect();
                if l.chars().count() > 200 {
                    line.push('\u{2026}');
                }
                line
            })
            .collect::<Vec<_>>()
            .join("\n"),
    )
}
