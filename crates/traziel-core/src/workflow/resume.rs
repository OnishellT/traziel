//! Coming back to a project: what changed since the user last looked, which
//! decisions wait for them and the most useful next step, all read from the
//! stored events and the replayed state. No model is asked. The only thing
//! kept is one number per project, the last event sequence shown
//! (`store::seen`).
use super::engine::{Event, State};
use super::log::{EventLog, Stored};
use super::store;
use super::ticket::{Outcome, Status};
use crate::store::Store;
use std::path::Path;

/// The most items listed under each heading.
const TOP: usize = 4;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resume {
    /// What the user was last shown (0: never).
    pub since: u64,
    /// The newest event of the project's runs.
    pub last: u64,
    /// What changed, as counts: `(what, how many)`, most urgent first.
    pub changed: Vec<(&'static str, usize)>,
    /// The first few concrete changes, most urgent first.
    pub top: Vec<String>,
    /// Decisions that wait for the user.
    pub decisions: Vec<String>,
    /// The most useful next step.
    pub next: Option<String>,
}

impl Resume {
    pub fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.decisions.is_empty() && self.next.is_none()
    }

    /// One line for a strip: the counts, then the decision or the next step.
    pub fn brief(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !self.changed.is_empty() {
            parts.push(format!(
                "Since you were last here: {}",
                self.changed
                    .iter()
                    .map(|(what, n)| match (*what, *n) {
                        ("findings", 1) => "1 finding".to_string(),
                        _ => format!("{n} {what}"),
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if let Some(first) = self.decisions.first() {
            let more = self.decisions.len() - 1;
            parts.push(format!(
                "Decision: {first}{}",
                if more > 0 {
                    format!(" (+{more})")
                } else {
                    String::new()
                }
            ));
        }
        if let Some(next) = &self.next {
            parts.push(format!("Next: {next}"));
        }
        parts.join(" · ")
    }
}

impl Resume {
    /// The lines behind [`Resume::brief`]: the first concrete changes, every
    /// decision that waits and the next step, one per line.
    pub fn details(&self) -> Vec<String> {
        let mut out: Vec<String> = self.top.clone();
        out.extend(self.decisions.iter().map(|d| format!("Decision: {d}")));
        if let Some(next) = &self.next {
            out.push(format!("Next: {next}"));
        }
        out
    }
}

/// Urgency order of what can change; also the order of the counts.
const KINDS: [&str; 6] = [
    "need you",
    "failed",
    "findings",
    "verified",
    "handed in",
    "new",
];

/// What one event is, with the ticket it is about.
fn classify(event: &Event) -> Option<(&'static str, String)> {
    Some(match event {
        Event::Escalated { id, reason, .. } => ("need you", format!("{id} needs you: {reason}")),
        Event::AttemptFailed { id, .. } => ("failed", format!("{id} failed an attempt")),
        Event::CheckRecorded {
            id, check, record, ..
        } if record.outcome == Outcome::Fail => ("failed", format!("{id}: check {check} failed")),
        Event::FindingRaised {
            ticket,
            text,
            blocking,
            ..
        } if *blocking => (
            "findings",
            format!(
                "{}{text}",
                ticket
                    .as_ref()
                    .map(|t| format!("{t}: "))
                    .unwrap_or_default()
            ),
        ),
        Event::TicketClosed { id, .. } => ("verified", format!("{id} verified")),
        Event::Submitted { id, .. } => ("handed in", format!("{id} handed in")),
        Event::TicketCreated { spec, .. } => ("new", format!("{} added", spec.id)),
        _ => return None,
    })
}

/// `runs` are the project's runs with their stored events. Pure.
pub fn summarize(runs: &[(State, Vec<Stored>)], since: u64) -> Resume {
    summarize_for(runs, since, None)
}

/// [`summarize`] with the next step taken from `run` only: the one of the chat
/// that shows it.
pub fn summarize_for(runs: &[(State, Vec<Stored>)], since: u64, run: Option<&str>) -> Resume {
    let mut out = Resume {
        since,
        last: runs
            .iter()
            .flat_map(|(_, events)| events.iter().map(|e| e.seq))
            .max()
            .unwrap_or(0),
        ..Resume::default()
    };
    let mut changes: Vec<(usize, &'static str, String)> = Vec::new();
    for (_, events) in runs {
        for stored in events.iter().filter(|e| e.seq > since) {
            if let Some((kind, what)) = classify(&stored.event) {
                let rank = KINDS.iter().position(|k| *k == kind).unwrap_or(KINDS.len());
                changes.push((rank, kind, what));
            }
        }
    }
    for kind in KINDS {
        let n = changes.iter().filter(|(_, k, _)| *k == kind).count();
        if n > 0 {
            out.changed.push((kind, n));
        }
    }
    changes.sort_by_key(|(rank, _, _)| *rank);
    changes.dedup_by(|a, b| a.2 == b.2);
    out.top = changes
        .into_iter()
        .map(|(_, _, what)| what)
        .take(TOP)
        .collect();

    // What waits for the user and what to do next come from the open runs
    // only: a closed run has no next step.
    let open: Vec<&State> = runs
        .iter()
        .map(|(s, _)| s)
        .filter(|s| s.cancelled.is_none() && s.accepted_at.is_none())
        .collect();
    for state in &open {
        let mut needs = state.needs_user();
        needs.sort_by_key(|(id, _)| std::cmp::Reverse(state.held_back(id)));
        for (id, why) in needs {
            let held = state.held_back(id);
            out.decisions.push(format!(
                "{id}, {why}{}",
                if held > 0 {
                    format!(" (holds back {held})")
                } else {
                    String::new()
                }
            ));
        }
        for f in state.open_blocking_findings() {
            out.decisions.push(format!(
                "{}{}",
                f.ticket
                    .as_ref()
                    .map(|t| format!("{t}: "))
                    .unwrap_or_default(),
                f.text
            ));
        }
        for q in state.open_questions() {
            out.decisions.push(format!("question: {}", q.text));
        }
    }
    out.next = open
        .iter()
        .filter(|s| run.is_none_or(|run| s.run == run))
        .find_map(|s| next_step(s));
    out
}

/// The highest-impact unblock, else the next ticket that can start.
fn next_step(state: &State) -> Option<String> {
    if let Some(top) = state.blockers().first() {
        let t = state.ticket(&top.ticket)?;
        let stuck = top.needs_user || matches!(t.status, Status::Blocked);
        if stuck {
            return Some(format!(
                "unblock {} (holds back {})",
                top.ticket, top.held_back
            ));
        }
    }
    let ready = state
        .tickets
        .iter()
        .find(|t| t.status == Status::Pending && state.waiting_on(t.id()).is_empty())?;
    Some(format!("start {}", ready.id()))
}

/// The summary for `project` since the user last saw it, and the marker moved
/// to now. `None` when nothing is worth saying (no run is open, or nothing
/// changed and nothing waits). Blocking store I/O.
pub fn since_last_seen(store: &Store, project: &Path) -> Result<Option<Resume>, String> {
    since_last_seen_for(store, project, None)
}

/// [`since_last_seen`] for the chat of `run` (see [`summarize_for`]).
pub fn since_last_seen_for(
    store: &Store,
    project: &Path,
    run: Option<&str>,
) -> Result<Option<Resume>, String> {
    let wanted = std::fs::canonicalize(project).unwrap_or_else(|_| project.to_path_buf());
    let mut runs = Vec::new();
    for run in store.workflow_runs()? {
        let events = EventLog::load(store, &run)?;
        let state = State::replay(&run, &events);
        let here = std::fs::canonicalize(&state.project)
            .unwrap_or_else(|_| std::path::PathBuf::from(&state.project));
        if here == wanted {
            runs.push((state, events));
        }
    }
    let since = store::seen(store, project)?.unwrap_or(0);
    let resume = summarize_for(&runs, since, run);
    store::save_seen(store, project, resume.last)?;
    let open = runs
        .iter()
        .any(|(s, _)| s.cancelled.is_none() && s.accepted_at.is_none());
    Ok((open && !resume.is_empty()).then_some(resume))
}
