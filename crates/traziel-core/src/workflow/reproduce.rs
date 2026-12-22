//! The bug-fix flow: reproduce first, then fix. A ticket that fixes something
//! is told to start from a test that fails because of the defect. When the
//! project already had a test close to it, the runner ran it before the
//! change (a baseline, kept with its log) and the instruction says what that
//! run showed; the run after the change is the ticket's ordinary check, and
//! `grid::record` keeps the two as one pair. No second checkout is made: a
//! test that does not exist yet cannot be run on the code before the change,
//! so for it the implementer's own report is the evidence.
use super::ticket::{Outcome, Ticket};

/// The most failing tests named in an instruction.
const NAMED: usize = 3;

/// What the implementer of a fix is told. Never empty.
pub fn instructions(t: &Ticket) -> Vec<String> {
    let mut out = vec![
        "Reproduce first: before changing code, write or find a test that fails because of this defect, run it, and name it in your report."
            .to_string(),
    ];
    if t.baseline.is_empty() {
        out.push("No check was run on the code before your change.".into());
    }
    for (check, b) in &t.baseline {
        let log = b
            .evidence
            .as_ref()
            .map(|e| format!(" (log: {e})"))
            .unwrap_or_default();
        out.push(match b.outcome {
            Outcome::Fail => format!(
                "Baseline, before any change: check {check} FAILED{}{log}. Make that pass; do not weaken it.",
                named(&b.failed)
            ),
            Outcome::Pass => format!(
                "Baseline, before any change: check {check} already PASSED{log}, so it does not detect this defect. Add a test that fails without your fix, or document in your report why the defect cannot be reproduced."
            ),
            _ => format!(
                "Baseline, before any change: check {check} could not be completed{log}. Reproduce the defect yourself and say how."
            ),
        });
    }
    out
}

fn named(failed: &[String]) -> String {
    if failed.is_empty() {
        return String::new();
    }
    let more = failed.len().saturating_sub(NAMED);
    format!(
        ": {}{}",
        failed[..failed.len().min(NAMED)].join(", "),
        if more > 0 {
            format!(" (+{more} more)")
        } else {
            String::new()
        }
    )
}

/// The pair a fix leaves, from the baseline of `check` and the run after the
/// change: a test that failed before and passes now. `None` when the baseline
/// did not fail or none of its failures passes now.
pub fn pair(baseline: &super::ticket::Baseline, passing_now: &[&str]) -> Option<String> {
    if baseline.outcome != Outcome::Fail {
        return None;
    }
    let fixed: Vec<&str> = baseline
        .failed
        .iter()
        .map(String::as_str)
        .filter(|name| passing_now.contains(name))
        .collect();
    let first = fixed.first()?;
    Some(format!(
        "failed before / passes now: {first}{} (baseline log: {})",
        if fixed.len() > 1 {
            format!(" (+{} more)", fixed.len() - 1)
        } else {
            String::new()
        },
        baseline.evidence.as_deref().unwrap_or("not kept")
    ))
}

// ----- the baseline run ---------------------------------------------------------

use super::checks::{self, CaseState, Request, Selection};
use super::engine::{Config, State};
use super::facts;
use super::flow;
use super::log::EventLog;
use super::settings::{Resolved, TestCommand};
use super::ticket::Baseline;
use crate::store::Store;
use std::path::PathBuf;
use std::time::Duration;

/// Longest a baseline run may take: it delays the first dispatch of the
/// ticket, so it is a quick look, not a full verification.
pub const BASELINE_SECS: u64 = 120;

/// One check to run on the project before a fix is dispatched. Holds no store
/// handle: [`Job::execute`] may take as long as the command does.
#[derive(Clone, Debug)]
pub struct Job {
    pub run: String,
    pub ticket: String,
    pub project: PathBuf,
    pub data_dir: PathBuf,
    pub check: TestCommand,
    /// The existing test closest to the defect.
    pub case: String,
}

/// The finished baseline, ready to be kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Taken {
    pub check: String,
    pub baseline: Baseline,
    /// The tests the run saw failing (also learned as facts of the project).
    pub run: checks::CheckRun,
}

/// Whether `ticket` gets a baseline before its first dispatch: a fix, no
/// version handed in, none taken, and an existing test close to it that
/// belongs to one of its checks with a command. Blocking store reads.
pub fn plan(store: &Store, resolved: &Resolved, run: &str, ticket: &str) -> Option<Job> {
    let state = State::replay(run, &EventLog::load(store, run).ok()?);
    let t = state.ticket(ticket)?;
    if !facts::is_bug_fix(t) || t.fingerprints.is_some() || !t.baseline.is_empty() {
        return None;
    }
    let project = PathBuf::from(&state.project);
    let known = facts::load(store, &project, &resolved.test_commands);
    let close = known.closest_tests(t).into_iter().find(|k| {
        t.spec.checks.iter().any(|c| c.id == k.check)
            && resolved.test_commands.iter().any(|c| c.id == k.check)
    })?;
    let check = resolved
        .test_commands
        .iter()
        .find(|c| c.id == close.check)?
        .clone();
    Some(Job {
        run: run.into(),
        ticket: ticket.into(),
        project,
        data_dir: store.data_dir()?.to_path_buf(),
        check,
        case: close.name.clone(),
    })
}

impl Job {
    /// Runs the test. Blocking: call it off the UI thread and without holding
    /// the store.
    pub fn execute(&self) -> Option<Taken> {
        let request = Request {
            run: self.run.clone(),
            ticket: self.ticket.clone(),
            fingerprint: checks::input_fingerprint(&self.project, &self.check),
            check: self.check.clone(),
            cwd: self.project.clone(),
            selection: Selection::Case(self.case.clone()),
            timeout: Some(Duration::from_secs(BASELINE_SECS)),
            force: true,
        };
        let finished = checks::run(&self.data_dir, request, |_| {});
        let outcome = finished.outcome()?;
        let failed = finished
            .cases
            .iter()
            .filter(|c| !c.group && matches!(c.state, CaseState::Fail | CaseState::Blocked))
            .map(|c| c.name.clone())
            .collect();
        Some(Taken {
            check: self.check.id.clone(),
            baseline: Baseline {
                outcome,
                failed,
                evidence: Some(finished.evidence.to_string_lossy().into_owned()),
            },
            run: finished,
        })
    }
}

/// Keeps a finished baseline as an event of the ticket. Blocking store I/O.
pub fn record(store: &Store, job: &Job, taken: &Taken, now: u64) -> Result<(), String> {
    let resolved = flow::resolved(store, &job.project)?;
    let mut engine =
        super::engine::Engine::open(store, Config::from_resolved(&resolved), &job.run)?;
    facts::learn_run(store, &job.project, &taken.run);
    engine.record_baseline(&job.ticket, &taken.check, taken.baseline.clone(), now)
}
