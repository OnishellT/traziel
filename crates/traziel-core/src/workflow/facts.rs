//! What earlier runs of a project already found out, kept so later runs get a
//! pointer instead of rediscovering it: which tests exist and which have
//! failed (with the log that shows it), and which tickets were decided. No
//! index and no model: names are matched by words they share with the ticket.
use super::checks::{CaseState, CheckRun};
use super::settings::{Role, TestCommand};
use super::ticket::Ticket;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Test names kept per project; the oldest passing ones go first.
pub const MAX_TESTS: usize = 1_500;
/// Decisions kept per project.
pub const MAX_DECISIONS: usize = 30;
/// Pointers of each kind a context pack gets.
const PER_KIND: usize = 3;
/// A test or decision needs this many words in common with the ticket to be
/// pointed at.
const MIN_SHARED: usize = 2;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct KnownTest {
    pub name: String,
    pub check: String,
    /// The last run of it failed.
    pub failing: bool,
    /// It failed at least once.
    pub failed_before: bool,
    /// Log of the last failure.
    pub evidence: Option<String>,
}

/// A ticket that was verified and closed, kept by pointer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prior {
    pub run: String,
    pub ticket: String,
    pub title: String,
    /// Where its full report is kept.
    pub report: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Facts {
    pub tests: Vec<KnownTest>,
    pub decisions: Vec<Prior>,
    /// The project's test commands, read from its settings when facts load.
    #[serde(skip)]
    pub commands: Vec<TestCommand>,
}

const STOP: &[&str] = &[
    "the", "and", "for", "with", "that", "this", "from", "into", "when", "src", "crates", "lib",
    "mod", "test", "tests", "fix", "bug", "rs", "ts", "md",
];

fn words(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|w| w.chars().count() >= 3 && !STOP.contains(&w.as_str()))
        .collect()
}

/// The words that describe what a ticket is about: its title and its scopes.
fn about(t: &Ticket) -> BTreeSet<String> {
    let mut out = words(&t.spec.title);
    for scope in &t.spec.scope {
        out.extend(words(scope));
    }
    out
}

/// A ticket that fixes something: the existing tests are worth reading first.
pub fn is_bug_fix(t: &Ticket) -> bool {
    const SIGNS: &[&str] = &[
        "fix",
        "bug",
        "regression",
        "crash",
        "panic",
        "broken",
        "fails",
        "failing",
        "wrong",
    ];
    let text = format!("{} {}", t.spec.title, t.spec.body).to_lowercase();
    text.split(|c: char| !c.is_alphanumeric())
        .any(|w| SIGNS.contains(&w))
}

impl Facts {
    /// Records what a finished run saw. Returns whether anything changed.
    pub fn learn(&mut self, run: &CheckRun) -> bool {
        let before = self.tests.clone();
        for case in run.cases.iter().filter(|c| !c.group) {
            let failed = matches!(case.state, CaseState::Fail);
            let evidence = case
                .evidence
                .as_ref()
                .unwrap_or(&run.evidence)
                .to_string_lossy()
                .to_string();
            match self
                .tests
                .iter_mut()
                .find(|k| k.check == run.check && k.name == case.name)
            {
                Some(known) => {
                    known.failing = failed;
                    if failed {
                        known.failed_before = true;
                        known.evidence = Some(evidence);
                    }
                }
                None => self.tests.push(KnownTest {
                    name: case.name.clone(),
                    check: run.check.clone(),
                    failing: failed,
                    failed_before: failed,
                    evidence: failed.then_some(evidence),
                }),
            }
        }
        while self.tests.len() > MAX_TESTS {
            let at = self
                .tests
                .iter()
                .position(|k| !k.failed_before)
                .unwrap_or(0);
            self.tests.remove(at);
        }
        self.tests != before
    }

    /// Records a closed ticket; the same ticket of the same run once.
    pub fn decided(&mut self, prior: Prior) {
        self.decisions
            .retain(|d| !(d.run == prior.run && d.ticket == prior.ticket));
        self.decisions.push(prior);
        let extra = self.decisions.len().saturating_sub(MAX_DECISIONS);
        self.decisions.drain(..extra);
    }

    /// The tests that share the most words with the ticket, best first.
    pub fn closest_tests(&self, t: &Ticket) -> Vec<&KnownTest> {
        let about = about(t);
        let mut scored: Vec<(usize, &KnownTest)> = self
            .tests
            .iter()
            .map(|k| (words(&k.name).intersection(&about).count(), k))
            .filter(|(score, _)| *score >= MIN_SHARED)
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.name.cmp(&b.1.name)));
        scored.into_iter().map(|(_, k)| k).take(PER_KIND).collect()
    }

    /// Pointers, not copies: the commands of the ticket's checks, the tests
    /// that failed before in those checks, for a fix the existing tests
    /// closest to it, and earlier decisions about the same subject.
    pub fn references(&self, t: &Ticket, role: Role) -> Vec<String> {
        let mut out = Vec::new();
        for check in &t.spec.checks {
            if let Some(c) = self.commands.iter().find(|c| c.id == check.id) {
                out.push(format!("test command {}: {}", c.id, c.command));
            }
        }
        if role != Role::Implement {
            return out;
        }
        let ids: Vec<&str> = t.spec.checks.iter().map(|c| c.id.as_str()).collect();
        let mut named: Vec<String> = Vec::new();
        let mut point = |label: &str, k: &KnownTest, out: &mut Vec<String>| {
            if named.contains(&k.name) {
                return;
            }
            named.push(k.name.clone());
            out.push(format!(
                "{label} {} [{}]{}",
                k.name,
                k.check,
                k.evidence
                    .as_ref()
                    .map(|e| format!(" (log: {e})"))
                    .unwrap_or_default()
            ));
        };
        for k in self
            .tests
            .iter()
            .rev()
            .filter(|k| k.failed_before && ids.contains(&k.check.as_str()))
            .take(PER_KIND)
        {
            point("test that failed before:", k, &mut out);
        }
        if is_bug_fix(t) {
            for k in self.closest_tests(t) {
                point("closest existing test:", k, &mut out);
            }
        }
        let about = about(t);
        for d in self
            .decisions
            .iter()
            .rev()
            .filter(|d| words(&d.title).intersection(&about).count() >= MIN_SHARED)
            .take(PER_KIND)
        {
            out.push(format!(
                "earlier decision {} (run {}, ticket {}){}",
                d.title,
                d.run,
                d.ticket,
                d.report
                    .as_ref()
                    .map(|r| format!(": {r}"))
                    .unwrap_or_default()
            ));
        }
        out
    }
}

/// The project's facts with its test commands, for a context pack.
pub fn load(
    store: &crate::store::Store,
    project: &std::path::Path,
    commands: &[TestCommand],
) -> Facts {
    let mut facts = super::store::facts(store, project).unwrap_or_default();
    facts.commands = commands.to_vec();
    facts
}

/// Learns from a finished run and keeps it. Blocking store I/O; a failure to
/// keep is ignored: facts only save later lookups.
pub fn learn_run(store: &crate::store::Store, project: &std::path::Path, run: &CheckRun) {
    let mut facts = super::store::facts(store, project).unwrap_or_default();
    if facts.learn(run) {
        let _ = super::store::save_facts(store, project, &facts);
    }
}

/// Keeps a closed ticket as a prior decision of the project.
pub fn learn_decision(store: &crate::store::Store, project: &std::path::Path, prior: Prior) {
    let mut facts = super::store::facts(store, project).unwrap_or_default();
    facts.decided(prior);
    let _ = super::store::save_facts(store, project, &facts);
}
