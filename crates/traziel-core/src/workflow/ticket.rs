//! Local tickets and Jira references.
use super::settings::Role;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Pending,
    InProgress,
    InReview,
    Blocked,
    Done,
    Cancelled,
}
impl Status {
    /// Board column. Cancelled tickets leave the board but stay in the report.
    pub fn column(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::InProgress => "In progress",
            Self::InReview => "In review",
            Self::Blocked => "Blocked",
            Self::Done => "Done",
            Self::Cancelled => "Cancelled",
        }
    }
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Cancelled)
    }
}

/// A Jira issue referenced by key and site. Jira stays the authority: the
/// engine never copies its fields nor writes its status.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct JiraRef {
    /// Jira site (base URL) the key belongs to.
    pub origin: String,
    pub key: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckSpec {
    pub id: String,
    pub mandatory: bool,
}

/// What a user or planner can create and edit.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TicketSpec {
    pub id: String,
    pub title: String,
    pub body: String,
    /// Project-relative scopes, validated like orchestration scopes.
    pub scope: Vec<String>,
    pub depends_on: Vec<String>,
    /// Contract requirement or rule IDs this ticket covers.
    pub requirements: Vec<String>,
    pub checks: Vec<CheckSpec>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Outcome {
    Pass,
    Fail,
    Blocked,
    Skipped,
    NotApplicable,
}
impl Outcome {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Fail => "FAIL",
            Self::Blocked => "BLOCKED",
            Self::Skipped => "SKIPPED",
            Self::NotApplicable => "NOT_APPLICABLE",
        }
    }
}

/// Inputs a verdict or check result is tied to. A change to any of them makes
/// earlier results stale.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fingerprints {
    pub scope: String,
    pub code: String,
    pub dependencies: String,
    pub test_config: String,
    /// The Markdown files the checks read (path and content hash), apart from
    /// the rest of their inputs: the Librarian edits them after verification.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub documents: BTreeMap<String, String>,
}
impl Fingerprints {
    pub fn combined(&self) -> String {
        super::canonical_hash(self).unwrap_or_default()
    }
    /// Names of the components that differ from `other`.
    pub fn changed(&self, other: &Self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.scope != other.scope {
            out.push("scope");
        }
        if self.code != other.code {
            out.push("code");
        }
        if self.dependencies != other.dependencies {
            out.push("dependencies");
        }
        if self.test_config != other.test_config {
            out.push("test configuration");
        }
        if self.documents != other.documents {
            out.push("documents");
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckRecord {
    pub outcome: Outcome,
    pub justification: Option<String>,
    /// Combined fingerprint of the version that was checked.
    pub fingerprint: String,
    pub evidence: Option<String>,
    pub summary: Option<String>,
    /// When the run that produced this result was launched. Of two results
    /// for the same version and check the later launch stands, whichever
    /// arrived first.
    #[serde(default)]
    pub launched: u64,
}
impl CheckRecord {
    /// Blank or missing evidence references do not count.
    pub fn has_evidence(&self) -> bool {
        self.evidence
            .as_deref()
            .is_some_and(|e| !e.trim().is_empty())
    }
    /// Which of two results for the same version and check wins, independent
    /// of the order they arrived in: the later launch, then the worse outcome.
    pub(super) fn rank(&self) -> (u64, u8, &str, &str, &str) {
        let severity = match self.outcome {
            Outcome::Pass => 0,
            Outcome::NotApplicable => 1,
            Outcome::Skipped => 2,
            Outcome::Blocked => 3,
            Outcome::Fail => 4,
        };
        (
            self.launched,
            severity,
            self.evidence.as_deref().unwrap_or(""),
            self.summary.as_deref().unwrap_or(""),
            self.justification.as_deref().unwrap_or(""),
        )
    }
}

/// What a check run was launched against. It travels with the run and comes
/// back with its result, so the engine knows which version, of which attempt,
/// was really tested instead of assuming it is the one the ticket has now.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub ticket: String,
    /// Dispatches of the ticket when the run was launched.
    pub attempt: u32,
    /// Scope, code, dependencies and test configuration.
    pub fingerprints: Fingerprints,
    pub launched: u64,
}
impl Stamp {
    pub fn fingerprint(&self) -> String {
        self.fingerprints.combined()
    }
}

/// A result kept for the history only: it was checked on another version or
/// attempt, or a later run of the same check had already reported.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OtherVersion {
    pub check: String,
    pub record: CheckRecord,
    pub attempt: u32,
    pub why: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verdict {
    pub verifier: String,
    pub pass: bool,
    pub fingerprint: String,
    pub notes: String,
    pub at: u64,
}

/// What the orchestrator budgets for one ticket (context-and-cost.md); a
/// missing value falls back to the run's configuration. Going over is
/// recorded in the ticket's errors, never ignored.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TicketBudget {
    pub retries: Option<u32>,
    pub minutes: Option<u32>,
    /// Implementation subagents the feature chat may start.
    pub subagents: Option<u32>,
}

/// A ticket that needs the user's decision: its retries ran out or an
/// environment blocker (quota, plan limit, missing tool, auth) stopped it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Escalation {
    pub reason: String,
    pub at: u64,
}

/// What the user decides about an escalated ticket. Each is recorded once,
/// keyed by the escalation it answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// Another attempt budget, and the ticket goes back to its implementer.
    Retry,
    /// The cause was outside the work (environment) and is fixed: the
    /// version on disk is handed in again, its mandatory checks run and the
    /// independent verifier follows.
    Verify,
    /// The ticket is given up.
    Cancel,
}
impl Decision {
    pub fn label(self) -> &'static str {
        match self {
            Self::Retry => "granted a new attempt budget",
            Self::Verify => "marked it resolved and had it checked again",
            Self::Cancel => "cancelled it",
        }
    }
}

/// What a handed-in version leaves for whoever works next: a bounded summary
/// of the implementer's report, where the whole report is kept, and the files
/// of the scope with a short hash of each (so the next attempt can be told
/// what changed since the last one without keeping copies of the code).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Handover {
    pub summary: String,
    pub report: Option<String>,
    /// Empty when the scope is too large to list.
    pub files: BTreeMap<String, String>,
}

/// A check run on the project before the ticket's change (a fix's starting
/// point). Kept apart from the ticket's own results: it says nothing about
/// the version handed in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Baseline {
    /// `Fail`: the defect is detected. `Pass`: the check does not detect it.
    /// `Blocked`: the run could not be completed.
    pub outcome: Outcome,
    /// Tests that failed in that run.
    #[serde(default)]
    pub failed: Vec<String>,
    /// The log of that run.
    pub evidence: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    pub spec: TicketSpec,
    pub status: Status,
    pub role: Role,
    pub harness: String,
    /// Model the running chat was created with (None: the harness default).
    pub model: Option<String>,
    pub session: Option<String>,
    /// The chat that last received the ticket; kept when an attempt fails, so
    /// the link to what happened there stays.
    pub last_session: Option<String>,
    /// When the chat of the current attempt was created.
    pub delegated_at: Option<u64>,
    pub jira: Option<JiraRef>,
    /// Dispatches so far (first try included).
    pub attempts: u32,
    pub started_at: Option<u64>,
    pub wait: Option<(u64, String)>,
    pub blocked: Option<String>,
    pub cancelled: Option<String>,
    pub budget: TicketBudget,
    /// Since when the running chat is paused; still holds its scope.
    pub paused: Option<u64>,
    /// Why, when it was not the user who paused it.
    pub paused_why: Option<String>,
    pub pauses: u32,
    pub escalation: Option<Escalation>,
    /// Every identity that implemented an attempt; none of them may verify.
    pub authors: BTreeSet<String>,
    pub fingerprints: Option<Fingerprints>,
    pub checks: BTreeMap<String, CheckRecord>,
    /// The user stopped its checks: nothing runs them again by itself.
    pub checks_stopped: bool,
    /// Results that belong to another version (or attempt) of this ticket:
    /// shown as "another version was checked", never applied to this one.
    pub other_versions: Vec<OtherVersion>,
    pub verdict: Option<Verdict>,
    pub closed_by: Option<String>,
    /// Failures and invalidations, oldest first, for context and report.
    pub errors: Vec<String>,
    pub changes: Vec<String>,
    /// The latest handed-in version's report, for the tickets that depend on it.
    pub handover: Option<Handover>,
    /// Files added, changed or removed by the latest handed-in version against
    /// the one before it; `None` when either was not listed.
    pub scope_diff: Option<Vec<String>>,
    /// Signature of the last failed attempt's version and error
    /// ([`super::retry::signature`]); a failure with the same one stops retrying.
    pub last_failure: Option<String>,
    /// Runs of the ticket's checks before any change (fixes only), by check.
    #[serde(default)]
    pub baseline: BTreeMap<String, Baseline>,
}
impl Ticket {
    pub fn new(spec: TicketSpec, harness: String) -> Self {
        Self {
            spec,
            status: Status::Pending,
            role: Role::Implement,
            harness,
            model: None,
            session: None,
            last_session: None,
            delegated_at: None,
            jira: None,
            attempts: 0,
            started_at: None,
            wait: None,
            blocked: None,
            cancelled: None,
            budget: TicketBudget::default(),
            paused: None,
            paused_why: None,
            pauses: 0,
            escalation: None,
            authors: BTreeSet::new(),
            fingerprints: None,
            checks: BTreeMap::new(),
            checks_stopped: false,
            other_versions: Vec::new(),
            verdict: None,
            closed_by: None,
            errors: Vec::new(),
            changes: Vec::new(),
            handover: None,
            scope_diff: None,
            last_failure: None,
            baseline: BTreeMap::new(),
        }
    }
    pub fn id(&self) -> &str {
        &self.spec.id
    }
    pub fn fingerprint(&self) -> Option<String> {
        self.fingerprints.as_ref().map(Fingerprints::combined)
    }
    /// The identity a check launched now carries; `None` before a version
    /// was handed in.
    pub fn stamp(&self, launched: u64) -> Option<Stamp> {
        Some(Stamp {
            ticket: self.id().into(),
            attempt: self.attempts,
            fingerprints: self.fingerprints.clone()?,
            launched,
        })
    }
}

/// The session part of a `role:session` identity.
pub fn session_of(identity: &str) -> &str {
    identity.split_once(':').map_or(identity, |(_, s)| s)
}
