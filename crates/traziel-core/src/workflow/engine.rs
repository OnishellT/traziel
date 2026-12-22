//! The workflow engine. Every change is an event appended to the log; the
//! state is only ever derived by replaying those events, so a restart resumes
//! exactly where the run stopped. Actions that reach the outside (creating a
//! chat, stopping one) are intents with a stable key: a key is requested once
//! and completed once, so a restart never repeats one.
use super::contract::{ApprovalLog, Contract};
use super::log::{Bus, EventLog, Stored};
use super::phase::Phase;
use super::proof::Proof;
use super::settings::{Resolved, Role, RoleAssignment};
use super::spec::{self, Classification, Planner};
use super::ticket::{
    session_of, Baseline, CheckRecord, CheckSpec, Decision, Fingerprints, Handover, JiraRef,
    OtherVersion, Outcome, Stamp, Status, Ticket, TicketBudget, TicketSpec, Verdict,
};
use crate::orchestration::{overlaps_in, validate_dependencies, validate_scope};
use crate::provider::Kind;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

mod control;
pub use control::escalation_key;
mod discovery;
mod review;
pub use discovery::{Question, Resolution};
pub use review::{
    CheckLine, ChecksGate, CoverState, Coverage, Covered, CriterionLine, CriterionReview, Docs,
    Finding, ProofLine, Waiver, DOC_LINKS, DOC_LINT,
};

/// Limits and roles in force for a run, taken from the effective settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub max_agents: u32,
    pub ticket_minutes: u32,
    pub max_retries: u32,
    pub implement: RoleAssignment,
    pub review: RoleAssignment,
    /// Who drafts the contract and, for MEDIUM and LARGE, plans the tickets.
    pub design: RoleAssignment,
    /// A spec is complete only with `Docs reconciled: yes (<id>)` and a clean
    /// re-lint of those documents (protocol steps 12 and 13). The user can
    /// still waive it for one run, with a reason that the report shows.
    pub docs_required: bool,
    /// Ids of the checks the project runs by command. A mandatory automatic
    /// check passes only with an evidence reference; a check outside this set
    /// is attested by a person. `None`: every check counts as automatic.
    pub automatic: Option<BTreeSet<String>>,
}
impl Config {
    /// Whether a PASS of `check` must carry a reference to its evidence.
    pub fn needs_evidence(&self, check: &str) -> bool {
        self.automatic
            .as_ref()
            .is_none_or(|set| set.contains(check))
    }
}
impl Default for Config {
    fn default() -> Self {
        Self {
            max_agents: super::settings::MAX_AGENTS,
            ticket_minutes: 60,
            max_retries: super::settings::DEFAULT_RETRIES,
            implement: RoleAssignment::default(),
            review: RoleAssignment::default(),
            design: RoleAssignment::default(),
            docs_required: true,
            automatic: None,
        }
    }
}
impl Config {
    pub fn from_resolved(resolved: &Resolved) -> Self {
        let role = |r: Role| {
            resolved
                .roles
                .iter()
                .find(|(role, _)| *role == r)
                .and_then(|(_, e)| e.value.clone())
                .unwrap_or_default()
        };
        let limits = resolved.limits.value.clone().unwrap_or_default();
        Self {
            max_agents: limits.max_agents.clamp(1, super::settings::MAX_AGENTS),
            ticket_minutes: limits.ticket_minutes,
            // Retries turned off means none, not the default.
            max_retries: if resolved.retries.disabled {
                0
            } else {
                resolved
                    .retries
                    .value
                    .unwrap_or(super::settings::DEFAULT_RETRIES)
            },
            implement: role(Role::Implement),
            review: role(Role::Review),
            design: role(Role::Design),
            docs_required: true,
            automatic: Some(
                resolved
                    .test_commands
                    .iter()
                    .map(|c| c.id.clone())
                    .collect(),
            ),
        }
    }
}

/// An action outside the engine. Its key is stable across restarts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Intent {
    /// Create the implementer chat for one attempt of a ticket.
    Dispatch {
        ticket: String,
        attempt: u32,
        harness: String,
        model: Option<String>,
    },
    /// Create the independent verifier chat for one version of a ticket.
    /// `round` counts the earlier requests for the same version: a change in
    /// what the ticket depends on asks again without changing its version.
    Verify {
        ticket: String,
        attempt: u32,
        fingerprint: String,
        #[serde(default)]
        round: u32,
        harness: String,
        model: Option<String>,
    },
    /// Stop a running chat (cancellation or timeout).
    Stop { ticket: String, session: String },
    /// The user paused the running chat: stop its work, keep the session and
    /// the scope. `round` counts the ticket's pauses.
    Pause {
        ticket: String,
        session: String,
        round: u32,
    },
    /// Continue the paused chat in the same session; no new chat, no new attempt.
    Resume {
        ticket: String,
        session: String,
        round: u32,
    },
    /// Create the independent reviewer chat for one contract version (its hash).
    Review {
        hash: String,
        harness: String,
        model: Option<String>,
    },
    /// Create the Librarian chat that reconciles the documents (step 12) once
    /// the tickets are done. `attempt` counts the chats made for this version.
    Reconcile {
        hash: String,
        attempt: u32,
        harness: String,
        model: Option<String>,
    },
    /// Create the independent chat that reviews the finished work as a whole:
    /// integration, and the criteria no check proves. Tied to the version of
    /// every ticket; `attempt` counts the chats made for it.
    Audit {
        fingerprint: String,
        attempt: u32,
        harness: String,
        model: Option<String>,
    },
    /// Ask for the ticket plan of the approved contract. SMALL is planned in
    /// the lead chat; MEDIUM and LARGE in a chat of their own (`separate`).
    Plan {
        hash: String,
        separate: bool,
        harness: String,
        model: Option<String>,
    },
}
impl Intent {
    pub fn key(&self) -> String {
        match self {
            Self::Dispatch {
                ticket, attempt, ..
            } => format!("dispatch:{ticket}:{attempt}"),
            Self::Verify {
                ticket,
                attempt,
                fingerprint,
                round,
                ..
            } => {
                let key = format!("verify:{ticket}:{attempt}:{fingerprint}");
                match round {
                    0 => key,
                    n => format!("{key}:{n}"),
                }
            }
            Self::Stop { ticket, session } => format!("stop:{ticket}:{session}"),
            Self::Pause {
                ticket,
                session,
                round,
            } => format!("pause:{ticket}:{session}:{round}"),
            Self::Resume {
                ticket,
                session,
                round,
            } => format!("resume:{ticket}:{session}:{round}"),
            Self::Review { hash, .. } => format!("review:{hash}"),
            Self::Reconcile { hash, attempt, .. } => format!("reconcile:{hash}:{attempt}"),
            Self::Audit {
                fingerprint,
                attempt,
                ..
            } => format!("audit:{fingerprint}:{attempt}"),
            Self::Plan { hash, .. } => format!("plan:{hash}"),
        }
    }
    /// The ticket an intent acts on; contract-level intents have none.
    pub fn ticket(&self) -> &str {
        match self {
            Self::Review { .. }
            | Self::Plan { .. }
            | Self::Reconcile { .. }
            | Self::Audit { .. } => "",
            Self::Dispatch { ticket, .. }
            | Self::Verify { ticket, .. }
            | Self::Stop { ticket, .. }
            | Self::Pause { ticket, .. }
            | Self::Resume { ticket, .. } => ticket,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum IntentState {
    Requested,
    Done { session: Option<String> },
    Failed { error: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntentRecord {
    pub intent: Intent,
    pub state: IntentState,
    pub requested_at: u64,
    /// A verification asked for before a change reached the ticket: its
    /// answer no longer counts, even for the same version.
    #[serde(default)]
    pub superseded: bool,
}

/// Why a ticket lost its verification, in protocol order.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Reason {
    /// The impact of a change cannot be determined: everything is invalid.
    Undeterminable { why: String },
    /// The ticket's own scope, code, dependencies or test configuration changed.
    Affected { what: String },
    /// A ticket it depends on was invalidated.
    DependentOf { ticket: String },
    /// A mandatory check of the version it has now reported a failure after
    /// the ticket was closed.
    CheckFailed { check: String },
    /// A review of the whole result found this ticket's part wrong.
    SentBack { why: String },
}
impl Reason {
    pub fn describe(&self) -> String {
        match self {
            Self::Undeterminable { why } => format!("undeterminable impact: {why}"),
            Self::Affected { what } => format!("affected: {what} changed"),
            Self::DependentOf { ticket } => format!("dependent of {ticket}"),
            Self::CheckFailed { check } => {
                format!("check {check} failed on the current version after it was closed")
            }
            Self::SentBack { why } => format!("sent back: {why}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invalidation {
    pub ticket: String,
    pub reason: Reason,
    /// New fingerprints when known; otherwise the ticket must be resubmitted.
    pub fingerprints: Option<Fingerprints>,
}

/// What changed, as reported by the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Impact {
    /// Fresh fingerprints of one ticket; differing components invalidate it.
    Ticket {
        id: String,
        fingerprints: Fingerprints,
    },
    /// Project files changed; tickets whose scope overlaps are affected.
    Paths(Vec<String>),
    /// Test commands or their inputs changed.
    Checks(Vec<String>),
    /// A valid result of the current version contradicts what closed `id`.
    CheckFailed { id: String, check: String },
    /// A review of the whole found `id` wrong.
    SentBack { id: String, why: String },
    /// Nobody can tell what the change touches.
    Undeterminable(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Publication {
    pub action: String,
    pub identity: String,
    pub at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    RunStarted {
        request_id: String,
        project: String,
        at: u64,
    },
    PhaseChanged {
        to: Phase,
        at: u64,
    },
    ContractApproved {
        hash: String,
        /// The approved classification, which sets profile consequences.
        #[serde(default)]
        classification: Option<Classification>,
        /// The approved traceability: what each requirement needs to pass.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        coverage: Vec<Coverage>,
        at: u64,
    },
    /// A reviewer failed this version; the run goes back to the spec.
    ContractRejected {
        hash: String,
        at: u64,
    },
    QuestionAsked {
        id: String,
        text: String,
        recommended: String,
        by: String,
        at: u64,
    },
    /// `answer` is the user's text, verbatim.
    QuestionAnswered {
        id: String,
        answer: String,
        by: String,
        at: u64,
    },
    QuestionAssumed {
        id: String,
        assumption: String,
        by: String,
        at: u64,
    },
    TicketBudgeted {
        id: String,
        budget: TicketBudget,
        at: u64,
    },
    TicketPaused {
        id: String,
        /// Why, when it was not the user (an exhausted usage limit).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        at: u64,
    },
    TicketResumed {
        id: String,
        at: u64,
    },
    /// Quota, plan limit, missing tool or auth: reported at once, never retried.
    EnvironmentBlocked {
        id: String,
        reason: String,
        at: u64,
    },
    /// The ticket needs the user's decision.
    Escalated {
        id: String,
        reason: String,
        at: u64,
    },
    /// The user's decision on an escalated ticket. `key` names the escalation
    /// it answers (`<ticket>@<when it was escalated>`), so the same decision
    /// is never recorded twice, not even after a restart. `grant` is the new
    /// retry limit of a retry.
    EscalationResolved {
        id: String,
        key: String,
        decision: Decision,
        grant: Option<u32>,
        at: u64,
    },
    TicketCreated {
        spec: TicketSpec,
        harness: String,
        at: u64,
    },
    TicketEdited {
        spec: TicketSpec,
        at: u64,
    },
    TicketAssigned {
        id: String,
        role: Role,
        harness: String,
        at: u64,
    },
    JiraLinked {
        id: String,
        jira: JiraRef,
        at: u64,
    },
    IntentRequested {
        key: String,
        intent: Intent,
        at: u64,
    },
    IntentCompleted {
        key: String,
        session: Option<String>,
        at: u64,
    },
    IntentFailed {
        key: String,
        error: String,
        at: u64,
    },
    Submitted {
        id: String,
        fingerprints: Fingerprints,
        /// The report and file listing of this version, when the app had them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        handover: Option<Handover>,
        at: u64,
    },
    CheckRecorded {
        id: String,
        check: String,
        record: CheckRecord,
        /// What the run was launched against; results recorded before this
        /// existed carry the version in `record` only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stamp: Option<Stamp>,
        at: u64,
    },
    /// The check run on the project as it was before any change of this
    /// ticket (tagged baseline): what a fix starts from. Never a result of
    /// the ticket's version.
    BaselineRecorded {
        id: String,
        check: String,
        baseline: Baseline,
        at: u64,
    },
    VerdictRecorded {
        id: String,
        verdict: Verdict,
    },
    /// `retry_at` is set when another attempt is allowed; otherwise blocked.
    AttemptFailed {
        id: String,
        error: String,
        retry_at: Option<u64>,
        /// The failure repeated the one before it exactly (same error, same
        /// inputs, same code), so no other attempt was allowed.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        repeated: bool,
        at: u64,
    },
    TicketWaiting {
        id: String,
        until: u64,
        reason: String,
        at: u64,
    },
    TicketBlocked {
        id: String,
        reason: String,
        at: u64,
    },
    /// The user stopped the ticket's checks, or asked for them again.
    ChecksStopped {
        id: String,
        stopped: bool,
        at: u64,
    },
    TicketUnblocked {
        id: String,
        at: u64,
    },
    TicketClosed {
        id: String,
        verifier: String,
        at: u64,
    },
    TicketCancelled {
        id: String,
        reason: String,
        at: u64,
    },
    Invalidated {
        tickets: Vec<Invalidation>,
        at: u64,
    },
    IntegrationRequired {
        reason: String,
        at: u64,
    },
    IntegrationRecorded {
        verdict: Verdict,
        /// Verified at system level (LARGE or high risk need it).
        #[serde(default)]
        system: bool,
    },
    Accepted {
        at: u64,
    },
    PublicationAuthorized {
        action: String,
        identity: String,
        at: u64,
    },
    RunCancelled {
        reason: String,
        at: u64,
    },
    /// Step 12: `Docs reconciled: yes (<identity>)`.
    DocsReconciled {
        identity: String,
        #[serde(default)]
        files: Vec<String>,
        #[serde(default)]
        fingerprint: String,
        at: u64,
    },
    /// The user delivers without that step, with a reason.
    DocsWaived {
        identity: String,
        reason: String,
        at: u64,
    },
    /// Step 13: the re-lint or the link check of the reconciled documents.
    DocCheckRecorded {
        check: String,
        record: CheckRecord,
        at: u64,
    },
    FindingRaised {
        id: String,
        #[serde(default)]
        ticket: Option<String>,
        text: String,
        blocking: bool,
        by: String,
        at: u64,
    },
    FindingResolved {
        id: String,
        by: String,
        at: u64,
    },
    /// What each check text of the approved contract is, read with the
    /// project's commands.
    ProofsPlanned {
        proofs: BTreeMap<String, Proof>,
        at: u64,
    },
    /// The checks that decide a ticket changed (the project got a command the
    /// contract asks for).
    ChecksPlanned {
        id: String,
        checks: Vec<CheckSpec>,
        at: u64,
    },
    /// Someone independent looked at a criterion no check proves.
    CriterionReviewed {
        criterion: String,
        review: CriterionReview,
    },
}

/// Everything known about a run, derived from its events only.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub run: String,
    pub request_id: String,
    pub project: String,
    pub started_at: u64,
    pub phase: Option<Phase>,
    pub phases: Vec<(Phase, u64)>,
    pub approved_hash: Option<String>,
    pub classification: Option<Classification>,
    /// Versions a reviewer failed.
    pub rejected: Vec<String>,
    pub questions: Vec<Question>,
    pub tickets: Vec<Ticket>,
    pub intents: BTreeMap<String, IntentRecord>,
    pub integration_required: Option<String>,
    pub integration: Option<Verdict>,
    pub integration_system: bool,
    pub accepted_at: Option<u64>,
    /// The approved contract's traceability, empty for runs approved before it was recorded.
    pub coverage: Vec<Coverage>,
    /// What each check text of the coverage is, when it was planned.
    pub proofs: BTreeMap<String, Proof>,
    /// The last review of each criterion.
    pub reviews: BTreeMap<String, CriterionReview>,
    pub docs: Option<Docs>,
    pub docs_waiver: Option<Waiver>,
    /// Re-lint and link check of the reconciled documents, by check id.
    pub doc_checks: BTreeMap<String, CheckRecord>,
    pub findings: Vec<Finding>,
    pub publications: Vec<Publication>,
    pub invalidations: Vec<(u64, Vec<Invalidation>)>,
    pub cancelled: Option<String>,
    /// The user's decisions on escalated tickets: `key -> (decision, when)`.
    pub decisions: BTreeMap<String, (Decision, u64)>,
    pub last_seq: u64,
}

/// Results kept per ticket for the history of other versions.
const OTHER_VERSIONS: usize = 50;
const REPLACED: &str = "a later run of this check replaced it";
const OTHER_VERSION: &str = "another version was checked";

/// Where a result of a check run goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Placement {
    /// It is for the version and attempt the ticket has now.
    Current,
    /// The same result was already recorded.
    Duplicate,
    /// It stays in the history only, with the reason.
    History(String),
}

/// What the engine did with a check result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Applied {
    /// Stored for the ticket's current version.
    Recorded,
    /// Stored for the current version after the ticket was closed, and it
    /// contradicts what closed it: the ticket and what depended on it are
    /// open again.
    Reopened(Vec<Invalidation>),
    /// For another version or attempt (or already replaced by a later run):
    /// kept in the history, not applied. The text says why.
    History(String),
    /// The same result was already recorded.
    Duplicate,
}

impl State {
    /// Decides where a result goes from the identity it carries and the
    /// ticket's state alone, so the same events give the same answer in any
    /// order and after a restart.
    pub fn place_check(
        &self,
        id: &str,
        check: &str,
        record: &CheckRecord,
        stamp: Option<&Stamp>,
    ) -> Placement {
        let Some(t) = self.ticket(id) else {
            return Placement::History(format!("ticket {id} does not exist"));
        };
        let Some(current) = t.fingerprint() else {
            return Placement::History("the ticket has no version handed in".into());
        };
        if record.fingerprint != current {
            return Placement::History(OTHER_VERSION.into());
        }
        if stamp.is_some_and(|s| s.attempt != t.attempts) {
            return Placement::History("another attempt was checked".into());
        }
        if !matches!(t.status, Status::InReview | Status::Done) {
            return Placement::History(format!(
                "the ticket is {}, not under review",
                t.status.column()
            ));
        }
        match t.checks.get(check).filter(|r| r.fingerprint == current) {
            Some(existing) if existing == record => Placement::Duplicate,
            // Results written before runs carried their launch keep the
            // order they were recorded in: the last one stands.
            Some(_) if stamp.is_none() => Placement::Current,
            Some(existing) if existing.rank() >= record.rank() => {
                Placement::History(REPLACED.into())
            }
            _ => Placement::Current,
        }
    }

    pub fn replay(run: &str, events: &[Stored]) -> Self {
        let mut state = Self {
            run: run.into(),
            ..Self::default()
        };
        for stored in events {
            state.apply(&stored.event);
            state.last_seq = stored.seq;
        }
        state
    }

    /// Every verification asked for what the ticket has handed in now.
    fn verifications<'a>(&'a self, t: &'a Ticket) -> impl Iterator<Item = &'a IntentRecord> + 'a {
        let version = t.fingerprint();
        self.intents.values().filter(move |r| {
            matches!(&r.intent, Intent::Verify { ticket, attempt, fingerprint, .. }
                if ticket == t.id() && *attempt == t.attempts && Some(fingerprint) == version.as_ref())
        })
    }
    /// Whether a verification that still counts was asked for the ticket.
    pub(super) fn verification_asked(&self, t: &Ticket) -> bool {
        self.verifications(t).any(|r| !r.superseded)
    }

    pub fn ticket(&self, id: &str) -> Option<&Ticket> {
        self.tickets.iter().find(|t| t.id() == id)
    }
    fn ticket_mut(&mut self, id: &str) -> Option<&mut Ticket> {
        self.tickets.iter_mut().find(|t| t.id() == id)
    }

    /// Intents requested but neither completed nor failed.
    pub fn pending_intents(&self) -> Vec<Intent> {
        self.intents
            .values()
            .filter(|r| r.state == IntentState::Requested)
            .map(|r| r.intent.clone())
            .collect()
    }

    /// Fingerprint of everything integration covers: every done ticket.
    pub fn integration_fingerprint(&self) -> String {
        let parts: BTreeMap<&str, Option<String>> = self
            .tickets
            .iter()
            .filter(|t| t.status == Status::Done)
            .map(|t| (t.id(), t.fingerprint()))
            .collect();
        super::canonical_hash(&parts).unwrap_or_default()
    }

    /// Tickets the run answers for: the ones dropped on their own do not count,
    /// the ones a stop left unfinished do.
    pub fn counted_tickets(&self) -> impl Iterator<Item = &Ticket> {
        self.tickets.iter().filter(|t| {
            t.status != Status::Cancelled
                || self.cancelled.is_some() && t.cancelled == self.cancelled
        })
    }

    /// Step 11 applies with more than one ticket, a MEDIUM or LARGE profile,
    /// high risk, or when it was asked for.
    pub fn integration_applies(&self) -> bool {
        let tickets = self
            .tickets
            .iter()
            .filter(|t| t.status != Status::Cancelled)
            .count();
        self.integration_required.is_some()
            || tickets > 1
            || self
                .classification
                .as_ref()
                .is_some_and(|c| c.integration_required(tickets))
    }

    /// Who plans and hands over tickets under the approved classification.
    pub fn planner(&self) -> Option<Planner> {
        self.classification
            .as_ref()
            .map(|c| c.consequences().planner)
    }

    pub fn is_publication_authorized(&self, action: &str) -> bool {
        self.publications.iter().any(|p| p.action == action)
    }

    pub fn apply(&mut self, event: &Event) {
        match event {
            Event::RunStarted {
                request_id,
                project,
                at,
            } => {
                self.request_id = request_id.clone();
                self.project = project.clone();
                self.started_at = *at;
                self.phase = Some(Phase::Request);
                self.phases.push((Phase::Request, *at));
            }
            Event::PhaseChanged { to, at } => {
                self.phase = Some(*to);
                self.phases.push((*to, *at));
                // Reaching acceptance is the acceptance: a stop before the
                // event that says so must not leave the run half closed.
                if *to == Phase::Acceptance {
                    self.accepted_at = Some(*at);
                }
            }
            Event::ContractApproved {
                hash,
                classification,
                coverage,
                ..
            } => {
                self.approved_hash = Some(hash.clone());
                self.classification = classification.clone();
                self.coverage = coverage.clone();
            }
            Event::ContractRejected { .. }
            | Event::QuestionAsked { .. }
            | Event::QuestionAnswered { .. }
            | Event::QuestionAssumed { .. }
            | Event::TicketBudgeted { .. }
            | Event::TicketPaused { .. }
            | Event::TicketResumed { .. }
            | Event::EnvironmentBlocked { .. }
            | Event::Escalated { .. }
            | Event::EscalationResolved { .. } => self.apply_control(event),
            Event::TicketCreated { spec, harness, .. } => self
                .tickets
                .push(Ticket::new(spec.clone(), harness.clone())),
            Event::TicketEdited { spec, .. } => {
                if let Some(t) = self.ticket_mut(&spec.id) {
                    t.spec = spec.clone();
                }
            }
            Event::TicketAssigned {
                id, role, harness, ..
            } => {
                if let Some(t) = self.ticket_mut(id) {
                    t.role = *role;
                    t.harness = harness.clone();
                }
            }
            Event::JiraLinked { id, jira, .. } => {
                if let Some(t) = self.ticket_mut(id) {
                    t.jira = Some(jira.clone());
                }
            }
            Event::IntentRequested { key, intent, at } => {
                self.intents.insert(
                    key.clone(),
                    IntentRecord {
                        intent: intent.clone(),
                        state: IntentState::Requested,
                        requested_at: *at,
                        superseded: false,
                    },
                );
                if let Intent::Dispatch {
                    ticket, attempt, ..
                } = intent
                {
                    if let Some(t) = self.ticket_mut(ticket) {
                        t.status = Status::InProgress;
                        t.attempts = *attempt;
                        t.started_at = Some(*at);
                        t.session = None;
                        t.delegated_at = None;
                        t.wait = None;
                        t.paused = None;
                        t.paused_why = None;
                    }
                }
            }
            Event::IntentCompleted { key, session, at } => {
                if let Some(record) = self.intents.get_mut(key) {
                    record.state = IntentState::Done {
                        session: session.clone(),
                    };
                    if let (Intent::Dispatch { ticket, model, .. }, Some(session)) =
                        (record.intent.clone(), session)
                    {
                        if let Some(t) = self.ticket_mut(&ticket) {
                            t.session = Some(session.clone());
                            t.last_session = Some(session.clone());
                            t.model = model;
                            t.delegated_at = Some(*at);
                            t.authors.insert(format!("implement:{session}"));
                        }
                    }
                }
            }
            Event::IntentFailed { key, error, .. } => {
                if let Some(record) = self.intents.get_mut(key) {
                    record.state = IntentState::Failed {
                        error: error.clone(),
                    };
                }
            }
            Event::Submitted {
                id,
                fingerprints,
                handover,
                ..
            } => {
                if let Some(t) = self.ticket_mut(id) {
                    t.fingerprints = Some(fingerprints.clone());
                    t.status = Status::InReview;
                    t.checks_stopped = false;
                    if let Some(h) = handover {
                        let before = t.handover.as_ref().map(|b| &b.files);
                        t.scope_diff = match before {
                            Some(b) if !b.is_empty() && !h.files.is_empty() => {
                                Some(super::retry::diff(b, &h.files))
                            }
                            _ => None,
                        };
                        t.handover = Some(h.clone());
                    }
                }
            }
            Event::BaselineRecorded {
                id,
                check,
                baseline,
                ..
            } => {
                if let Some(t) = self.ticket_mut(id) {
                    t.baseline.insert(check.clone(), baseline.clone());
                }
            }
            Event::CheckRecorded {
                id,
                check,
                record,
                stamp,
                ..
            } => {
                let placement = self.place_check(id, check, record, stamp.as_ref());
                if let Some(t) = self.ticket_mut(id) {
                    let mut history = Vec::new();
                    match placement {
                        Placement::Current => {
                            // What it replaces is not lost: it is in the
                            // history, whichever of the two arrived first.
                            let current = t.fingerprint();
                            if let Some(old) = t.checks.insert(check.clone(), record.clone()) {
                                if old != *record {
                                    let why = if Some(&old.fingerprint) == current.as_ref() {
                                        REPLACED
                                    } else {
                                        OTHER_VERSION
                                    };
                                    history.push(OtherVersion {
                                        check: check.clone(),
                                        record: old,
                                        attempt: t.attempts,
                                        why: why.into(),
                                    });
                                }
                            }
                        }
                        Placement::Duplicate => {}
                        Placement::History(why) => history.push(OtherVersion {
                            check: check.clone(),
                            record: record.clone(),
                            attempt: stamp.as_ref().map_or(t.attempts, |s| s.attempt),
                            why,
                        }),
                    }
                    for entry in history {
                        if !t.other_versions.contains(&entry) {
                            t.other_versions.push(entry);
                            let extra = t.other_versions.len().saturating_sub(OTHER_VERSIONS);
                            t.other_versions.drain(..extra);
                        }
                    }
                }
            }
            Event::VerdictRecorded { id, verdict } => {
                if let Some(t) = self.ticket_mut(id) {
                    t.verdict = Some(verdict.clone());
                }
            }
            Event::AttemptFailed {
                id,
                error,
                retry_at,
                repeated,
                ..
            } => {
                if let Some(t) = self.ticket_mut(id) {
                    t.last_failure = super::retry::signature(t, error);
                    t.errors.push(format!("attempt {}: {error}", t.attempts));
                    t.session = None;
                    t.delegated_at = None;
                    t.started_at = None;
                    t.paused = None;
                    t.verdict = None;
                    t.checks.clear();
                    match retry_at {
                        Some(until) => {
                            t.status = Status::Pending;
                            t.wait = (*until > 0).then(|| (*until, "retry".to_string()));
                        }
                        None => {
                            t.status = Status::Blocked;
                            t.blocked = Some(if *repeated {
                                format!(
                                    "stopped after attempt {}: it failed exactly like the one before: {}",
                                    t.attempts,
                                    super::retry::first_error_line(error)
                                )
                            } else {
                                format!("retries exhausted after {} attempts: {error}", t.attempts)
                            });
                        }
                    }
                }
            }
            Event::TicketWaiting {
                id, until, reason, ..
            } => {
                if let Some(t) = self.ticket_mut(id) {
                    t.wait = Some((*until, reason.clone()));
                }
            }
            Event::TicketBlocked { id, reason, .. } => {
                if let Some(t) = self.ticket_mut(id) {
                    t.status = Status::Blocked;
                    t.blocked = Some(reason.clone());
                }
            }
            Event::ChecksStopped { id, stopped, .. } => {
                if let Some(t) = self.ticket_mut(id) {
                    t.checks_stopped = *stopped;
                }
            }
            Event::TicketUnblocked { id, .. } => {
                if let Some(t) = self.ticket_mut(id) {
                    t.status = Status::Pending;
                    t.blocked = None;
                    t.escalation = None;
                }
            }
            Event::TicketClosed { id, verifier, .. } => {
                if let Some(t) = self.ticket_mut(id) {
                    t.status = Status::Done;
                    t.closed_by = Some(verifier.clone());
                }
            }
            Event::TicketCancelled { id, reason, .. } => {
                if let Some(t) = self.ticket_mut(id) {
                    t.status = Status::Cancelled;
                    t.cancelled = Some(reason.clone());
                    t.wait = None;
                    t.paused = None;
                    t.escalation = None;
                }
            }
            Event::Invalidated { tickets, at } => {
                for inv in tickets {
                    if let Some(t) = self.ticket_mut(&inv.ticket) {
                        t.verdict = None;
                        // A late failure reopens the ticket and is the reason
                        // why: the result that did it stays.
                        if !matches!(inv.reason, Reason::CheckFailed { .. }) {
                            t.checks.clear();
                        }
                        t.closed_by = None;
                        t.fingerprints = inv.fingerprints.clone();
                        if t.status == Status::Done {
                            t.status = Status::InReview;
                        }
                        t.changes.push(inv.reason.describe());
                    }
                    for r in self.intents.values_mut() {
                        r.superseded |= matches!(&r.intent, Intent::Verify { ticket, .. } if *ticket == inv.ticket);
                    }
                }
                self.integration = None;
                self.integration_system = false;
                self.accepted_at = None;
                // The documents described what was built before the change.
                self.docs = None;
                self.doc_checks.clear();
                self.invalidations.push((*at, tickets.clone()));
            }
            Event::IntegrationRequired { reason, .. } => {
                self.integration_required = Some(reason.clone())
            }
            Event::IntegrationRecorded { verdict, system } => {
                self.integration = Some(verdict.clone());
                self.integration_system = *system;
            }
            Event::Accepted { at } => self.accepted_at = Some(*at),
            Event::PublicationAuthorized {
                action,
                identity,
                at,
            } => self.publications.push(Publication {
                action: action.clone(),
                identity: identity.clone(),
                at: *at,
            }),
            Event::RunCancelled { reason, .. } => self.cancelled = Some(reason.clone()),
            Event::DocsReconciled { .. }
            | Event::DocsWaived { .. }
            | Event::DocCheckRecorded { .. }
            | Event::FindingRaised { .. }
            | Event::FindingResolved { .. }
            | Event::ProofsPlanned { .. }
            | Event::ChecksPlanned { .. }
            | Event::CriterionReviewed { .. } => self.apply_review(event),
        }
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub struct Engine<L: EventLog> {
    log: L,
    config: Config,
    state: State,
    bus: Bus,
}

impl<L: EventLog> Engine<L> {
    /// Starts a new run; a run id that already has events is reopened instead.
    pub fn start(
        log: L,
        config: Config,
        run: &str,
        request_id: &str,
        project: &str,
        at: u64,
    ) -> Result<Self, String> {
        let mut engine = Self::open(log, config, run)?;
        if engine.state.phase.is_none() {
            engine.emit(Event::RunStarted {
                request_id: request_id.into(),
                project: project.into(),
                at,
            })?;
        }
        Ok(engine)
    }

    /// Rebuilds the state from the stored events.
    pub fn open(log: L, config: Config, run: &str) -> Result<Self, String> {
        let events = log.load(run)?;
        Ok(Self {
            state: State::replay(run, &events),
            log,
            config,
            bus: Bus::default(),
        })
    }

    pub fn state(&self) -> &State {
        &self.state
    }
    pub fn config(&self) -> &Config {
        &self.config
    }
    /// Shared bus: clone it to the UI and `subscribe()` there.
    pub fn bus(&self) -> &Bus {
        &self.bus
    }
    /// Events after `seq` for a subscriber catching up.
    pub fn events_since(&self, seq: u64) -> Result<Vec<Stored>, String> {
        Ok(self
            .log
            .load(&self.state.run)?
            .into_iter()
            .filter(|e| e.seq > seq)
            .collect())
    }

    /// Appends and applies; `false` when the log ignored a repeated intent.
    fn emit(&mut self, event: Event) -> Result<bool, String> {
        let Some(seq) = self.log.append(&self.state.run, &event)? else {
            return Ok(false);
        };
        self.state.apply(&event);
        self.state.last_seq = seq;
        self.bus.publish(&Stored {
            seq,
            run: self.state.run.clone(),
            event,
        });
        Ok(true)
    }

    fn live(&self) -> Result<Phase, String> {
        if let Some(reason) = &self.state.cancelled {
            return Err(format!("The run was cancelled: {reason}"));
        }
        self.state
            .phase
            .ok_or_else(|| "The run has not started.".to_string())
    }

    fn ticket(&self, id: &str) -> Result<&Ticket, String> {
        self.state
            .ticket(id)
            .ok_or_else(|| format!("Unknown ticket {id}."))
    }

    // ----- phases -------------------------------------------------------

    pub fn advance(&mut self, to: Phase, at: u64) -> Result<(), String> {
        let from = self.live()?;
        if !from.can_transition(to) {
            return Err(format!(
                "Cannot go from {} (step {}) to {} (step {}).",
                from.label(),
                from.step(),
                to.label(),
                to.step()
            ));
        }
        match to {
            Phase::Spec if matches!(from, Phase::Request | Phase::Discovery) => {
                self.questions_gate()?
            }
            Phase::Approval => self.questions_gate()?,
            Phase::Planning if self.state.approved_hash.is_none() => {
                return Err(
                    "Planning needs a contract approved by the reviewer and the user.".into(),
                );
            }
            Phase::Tickets if self.state.tickets.is_empty() => {
                return Err("Create at least one ticket first.".into());
            }
            Phase::Relint if self.config.docs_required && !self.state.docs_settled() => {
                return Err(
                    "Re-lint follows the Librarian's reconciliation of the documents.".into(),
                );
            }
            Phase::Acceptance => self.acceptance_gate()?,
            Phase::Report if self.state.accepted_at.is_none() => {
                return Err("The report comes after acceptance.".into());
            }
            _ => {}
        }
        self.emit(Event::PhaseChanged { to, at })?;
        if to == Phase::Acceptance {
            self.emit(Event::Accepted { at })?;
        }
        Ok(())
    }

    /// Records that the stored approvals cover `contract`'s current hash.
    pub fn approve_contract(
        &mut self,
        contract: &Contract,
        approvals: &ApprovalLog,
        at: u64,
    ) -> Result<(), String> {
        self.live()?;
        if contract.request_id() != self.state.request_id {
            return Err("The contract belongs to another request.".into());
        }
        if self.state.rejected.iter().any(|h| h == contract.hash()) {
            return Err(format!(
                "Contract {} failed its spec review; approve a corrected version.",
                contract.hash()
            ));
        }
        let status = approvals.status(contract);
        if !status.approved {
            return Err(format!(
                "Contract {} is not approved by both an independent reviewer and the user.",
                contract.hash()
            ));
        }
        if self.state.approved_hash.as_deref() == Some(contract.hash()) {
            return Ok(());
        }
        // Step 4: formal statements were back-translated by the reviewer.
        let back = status
            .reviewer
            .as_ref()
            .map_or(&[][..], |a| a.back_translations.as_slice());
        contract.back_translation_problems(back)?;
        let problems = spec::lint(contract, spec::Stage::Approval);
        if !problems.is_empty() {
            return Err(format!("The spec fails lint: {}.", problems.join("; ")));
        }
        self.emit(Event::ContractApproved {
            hash: contract.hash().into(),
            classification: contract.body().spec.classification.clone(),
            coverage: Coverage::from_contract(contract),
            at,
        })?;
        Ok(())
    }

    // ----- tickets ------------------------------------------------------

    fn validate_spec(&self, spec: &TicketSpec, editing: bool) -> Result<(), String> {
        if !valid_id(&spec.id) {
            return Err("Ticket IDs contain only letters, numbers, '-' and '_'.".into());
        }
        if !editing && self.state.ticket(&spec.id).is_some() {
            return Err(format!("Ticket {} already exists.", spec.id));
        }
        if spec.title.trim().is_empty() || spec.title.len() > 160 {
            return Err(format!("Ticket {} needs a title.", spec.id));
        }
        if spec.scope.is_empty() {
            return Err(format!("Ticket {} needs at least one file scope.", spec.id));
        }
        for scope in &spec.scope {
            validate_scope(scope)?;
        }
        let mut checks = BTreeSet::new();
        for check in &spec.checks {
            if !valid_id(&check.id) || !checks.insert(check.id.as_str()) {
                return Err(format!(
                    "Ticket {} has an invalid or repeated check id.",
                    spec.id
                ));
            }
        }
        if spec.depends_on.iter().any(|d| d == &spec.id) {
            return Err(format!("Ticket {} cannot depend on itself.", spec.id));
        }
        let others = self
            .state
            .tickets
            .iter()
            .filter(|t| t.id() != spec.id)
            .map(|t| (t.id(), t.spec.depends_on.as_slice()));
        validate_dependencies(others.chain(std::iter::once((
            spec.id.as_str(),
            spec.depends_on.as_slice(),
        ))))
    }

    pub fn create_ticket(&mut self, spec: TicketSpec, at: u64) -> Result<(), String> {
        self.live()?;
        if self.state.accepted_at.is_some() {
            return Err("The run is accepted; new work needs a new request.".into());
        }
        self.validate_spec(&spec, false)?;
        let harness = self.config.implement.harness.clone();
        self.emit(Event::TicketCreated { spec, harness, at })?;
        Ok(())
    }

    pub fn edit_ticket(&mut self, spec: TicketSpec, at: u64) -> Result<(), String> {
        self.live()?;
        let ticket = self.ticket(&spec.id)?;
        if !matches!(ticket.status, Status::Pending | Status::Blocked) {
            return Err(format!(
                "Ticket {} is {}; only pending or blocked tickets can be edited.",
                spec.id,
                ticket.status.column()
            ));
        }
        self.validate_spec(&spec, true)?;
        self.emit(Event::TicketEdited { spec, at })?;
        Ok(())
    }

    pub fn assign(&mut self, id: &str, role: Role, harness: &str, at: u64) -> Result<(), String> {
        self.live()?;
        if Kind::parse(harness).is_none() {
            return Err(format!("Unknown harness {harness}."));
        }
        let ticket = self.ticket(id)?;
        if ticket.status == Status::InProgress || ticket.status.is_terminal() {
            return Err(format!(
                "Ticket {id} is {}; reassign it when it is not running.",
                ticket.status.column()
            ));
        }
        self.emit(Event::TicketAssigned {
            id: id.into(),
            role,
            harness: harness.into(),
            at,
        })?;
        Ok(())
    }

    /// Links a Jira issue by key and origin. One local ticket per issue; its
    /// Jira status is never read into nor written from the engine.
    pub fn link_jira(&mut self, id: &str, jira: JiraRef, at: u64) -> Result<(), String> {
        self.live()?;
        if jira.key.trim().is_empty() || jira.origin.trim().is_empty() {
            return Err("A Jira reference needs a key and its site.".into());
        }
        self.ticket(id)?;
        if let Some(other) = self
            .state
            .tickets
            .iter()
            .find(|t| t.jira.as_ref() == Some(&jira))
        {
            if other.id() == id {
                return Ok(());
            }
            return Err(format!(
                "{} is already linked to ticket {}.",
                jira.key,
                other.id()
            ));
        }
        self.emit(Event::JiraLinked {
            id: id.into(),
            jira,
            at,
        })?;
        Ok(())
    }

    // ----- scheduling and intents ---------------------------------------

    /// Requests dispatch intents for ready tickets within the concurrency
    /// limit, never running overlapping scopes together. Returns the new
    /// intents; already requested ones are never returned twice.
    pub fn schedule(&mut self, now: u64) -> Result<Vec<Intent>, String> {
        let phase = self.live()?;
        if !matches!(
            phase,
            Phase::Tickets | Phase::Implementation | Phase::Checks | Phase::Verification
        ) {
            return Ok(Vec::new());
        }
        let mut busy = self.busy_scopes();
        let project = std::path::PathBuf::from(&self.state.project);
        let limit = self
            .state
            .classification
            .as_ref()
            .map_or(self.config.max_agents, |c| {
                c.parallel_limit(self.config.max_agents)
            });
        let mut out = Vec::new();
        let ready: Vec<Ticket> = self
            .state
            .tickets
            .iter()
            .filter(|t| t.status == Status::Pending)
            .filter(|t| t.wait.as_ref().is_none_or(|(until, _)| *until <= now))
            .filter(|t| {
                t.spec.depends_on.iter().all(|d| {
                    self.state
                        .ticket(d)
                        .is_some_and(|d| d.status == Status::Done)
                })
            })
            .cloned()
            .collect();
        for ticket in ready {
            if busy.len() as u32 >= limit {
                break;
            }
            if busy
                .iter()
                .any(|scope| overlaps_in(&project, scope, &ticket.spec.scope))
            {
                continue;
            }
            let model = if ticket.harness == self.config.implement.harness {
                self.config.implement.model.clone()
            } else {
                None
            };
            let intent = Intent::Dispatch {
                ticket: ticket.id().into(),
                attempt: ticket.attempts + 1,
                harness: ticket.harness.clone(),
                model,
            };
            if self.request(intent.clone(), now)? {
                busy.push(ticket.spec.scope.clone());
                out.push(intent);
            }
        }
        Ok(out)
    }

    /// Scopes in use: running chats, plus chats being stopped, which may still
    /// be writing until the stop completes (same checkout).
    fn busy_scopes(&self) -> Vec<Vec<String>> {
        let stopping = self
            .state
            .pending_intents()
            .into_iter()
            .filter_map(|i| match i {
                Intent::Stop { ticket, .. } => Some(ticket),
                _ => None,
            });
        let mut ids: BTreeSet<String> = self
            .state
            .tickets
            .iter()
            .filter(|t| t.status == Status::InProgress)
            .map(|t| t.id().to_string())
            .collect();
        ids.extend(stopping);
        ids.iter()
            .filter_map(|id| self.state.ticket(id))
            .map(|t| t.spec.scope.clone())
            .collect()
    }

    fn request(&mut self, intent: Intent, at: u64) -> Result<bool, String> {
        let key = intent.key();
        if self.state.intents.contains_key(&key) {
            return Ok(false);
        }
        self.emit(Event::IntentRequested { key, intent, at })
    }

    /// The outside action finished; `session` is the chat it created.
    ///
    /// A chat that finished starting after its ticket or the run was
    /// cancelled is stopped at once: the returned intents must be executed.
    pub fn complete_intent(
        &mut self,
        key: &str,
        session: Option<&str>,
        at: u64,
    ) -> Result<Vec<Intent>, String> {
        let record = self
            .state
            .intents
            .get(key)
            .ok_or_else(|| format!("Unknown intent {key}."))?
            .clone();
        match &record.state {
            IntentState::Done { session: done } if done.as_deref() == session => {
                return Ok(Vec::new());
            }
            IntentState::Requested => {}
            _ => return Err(format!("Intent {key} already finished.")),
        }
        self.emit(Event::IntentCompleted {
            key: key.into(),
            session: session.map(Into::into),
            at,
        })?;
        let (Some(session), true) = (session, self.is_abandoned(&record.intent)) else {
            return Ok(Vec::new());
        };
        let stop = Intent::Stop {
            ticket: record.intent.ticket().into(),
            session: session.into(),
        };
        Ok(self
            .request(stop.clone(), at)?
            .then_some(stop)
            .into_iter()
            .collect())
    }

    /// A chat-creating intent whose ticket was cancelled (or the run).
    pub(super) fn is_abandoned(&self, intent: &Intent) -> bool {
        matches!(
            intent,
            Intent::Review { .. }
                | Intent::Plan { .. }
                | Intent::Dispatch { .. }
                | Intent::Verify { .. }
                | Intent::Reconcile { .. }
                | Intent::Audit { .. }
        ) && (self.state.cancelled.is_some()
            || self
                .state
                .ticket(intent.ticket())
                .is_some_and(|t| t.status == Status::Cancelled))
    }

    pub fn fail_intent(&mut self, key: &str, error: &str, at: u64) -> Result<(), String> {
        let record = self
            .state
            .intents
            .get(key)
            .ok_or_else(|| format!("Unknown intent {key}."))?
            .clone();
        if record.state != IntentState::Requested {
            return Err(format!("Intent {key} already finished."));
        }
        self.emit(Event::IntentFailed {
            key: key.into(),
            error: error.into(),
            at,
        })?;
        if let Intent::Dispatch { ticket, .. } = &record.intent {
            if !self.is_abandoned(&record.intent) {
                self.fail_attempt(ticket, &format!("could not start: {error}"), at)?;
            }
        }
        Ok(())
    }

    /// After a restart: intents whose chat already exists (found by `find`,
    /// e.g. a session tagged with the intent key) are completed; the rest are
    /// returned to be executed again under the same key.
    pub fn recover(
        &mut self,
        find: impl Fn(&str, &Intent) -> Option<String>,
        at: u64,
    ) -> Result<Vec<Intent>, String> {
        let mut redo = Vec::new();
        for intent in self.state.pending_intents() {
            let key = intent.key();
            match find(&key, &intent) {
                Some(session) => redo.extend(self.complete_intent(&key, Some(&session), at)?),
                None if self.is_abandoned(&intent) => {
                    self.emit(Event::IntentFailed {
                        key,
                        error: "cancelled before the chat started".into(),
                        at,
                    })?;
                }
                None => redo.push(intent),
            }
        }
        Ok(redo)
    }

    /// One attempt failed. Retries up to the limit, then blocks the ticket.
    pub fn fail_attempt(&mut self, id: &str, error: &str, at: u64) -> Result<(), String> {
        let ticket = self.ticket(id)?;
        if ticket.status.is_terminal() {
            return Err(format!("Ticket {id} is {}.", ticket.status.column()));
        }
        let limit = ticket.budget.retries.unwrap_or(self.config.max_retries);
        // The same failure of the same inputs and code as the last attempt:
        // another try would repeat it, so the user is told the blocker now.
        let repeated = super::retry::signature(ticket, error)
            .is_some_and(|s| ticket.last_failure.as_deref() == Some(s.as_str()));
        let retry_at = (!repeated && ticket.attempts <= limit).then_some(0);
        self.emit(Event::AttemptFailed {
            id: id.into(),
            error: error.into(),
            retry_at,
            repeated,
            at,
        })?;
        if retry_at.is_none() {
            let attempts = self.ticket(id)?.attempts;
            let reason = if repeated {
                format!(
                    "attempt {attempts} failed exactly like the one before (same error, same inputs, same code): {error}"
                )
            } else {
                format!("retries exhausted after {attempts} attempts: {error}")
            };
            self.escalate(id, &reason, at)?;
        }
        Ok(())
    }

    /// The attempts at work and when each reaches the per-ticket limit, as
    /// `(ticket, chat, minutes, deadline)`. A clock starts no earlier than
    /// `since`, when the app took up the run: closed, it did no work. Paused
    /// tickets and those still without a chat have no deadline.
    fn deadlines(&self, since: u64) -> impl Iterator<Item = (&str, &str, u32, u64)> {
        self.state
            .tickets
            .iter()
            .filter(|t| t.status == Status::InProgress && t.paused.is_none())
            .filter_map(move |t| {
                let minutes = t.budget.minutes.unwrap_or(self.config.ticket_minutes);
                let start = t.started_at?.max(since);
                (minutes > 0).then_some((
                    t.id(),
                    t.session.as_deref()?,
                    minutes,
                    start + u64::from(minutes) * 60_000,
                ))
            })
    }

    /// When [`Engine::expire`] next has something to stop.
    pub fn next_deadline(&self, since: u64) -> Option<u64> {
        self.deadlines(since).map(|(.., at)| at).min()
    }

    /// Stops and fails attempts running longer than the per-ticket limit.
    /// Times are milliseconds, like every time the app records.
    pub fn expire(&mut self, since: u64, now: u64) -> Result<Vec<Intent>, String> {
        let late: Vec<(String, String, u32)> = self
            .deadlines(since)
            .filter(|(.., at)| *at <= now)
            .map(|(id, session, minutes, _)| (id.into(), session.into(), minutes))
            .collect();
        let mut stops = Vec::new();
        for (id, session, minutes) in late {
            let stop = Intent::Stop {
                ticket: id.clone(),
                session,
            };
            if self.request(stop.clone(), now)? {
                stops.push(stop);
            }
            self.fail_attempt(&id, &format!("timed out after {minutes} minutes"), now)?;
        }
        Ok(stops)
    }

    pub fn wait(&mut self, id: &str, until: u64, reason: &str, at: u64) -> Result<(), String> {
        let ticket = self.ticket(id)?;
        if ticket.status != Status::Pending {
            return Err(format!(
                "Only pending tickets can wait; {id} is {}.",
                ticket.status.column()
            ));
        }
        self.emit(Event::TicketWaiting {
            id: id.into(),
            until,
            reason: reason.into(),
            at,
        })?;
        Ok(())
    }

    pub fn block(&mut self, id: &str, reason: &str, at: u64) -> Result<(), String> {
        let ticket = self.ticket(id)?;
        if ticket.status.is_terminal() || ticket.status == Status::InProgress {
            return Err(format!("Ticket {id} is {}.", ticket.status.column()));
        }
        self.emit(Event::TicketBlocked {
            id: id.into(),
            reason: reason.into(),
            at,
        })?;
        Ok(())
    }

    /// The user stopped the checks of a handed-in ticket, or asks for them
    /// again. Nothing to write when it is already so.
    pub fn stop_checks(&mut self, id: &str, stopped: bool, at: u64) -> Result<(), String> {
        let ticket = self.ticket(id)?;
        if ticket.checks_stopped == stopped || (stopped && ticket.status != Status::InReview) {
            return Ok(());
        }
        self.live()?;
        self.emit(Event::ChecksStopped {
            id: id.into(),
            stopped,
            at,
        })?;
        Ok(())
    }

    pub fn unblock(&mut self, id: &str, at: u64) -> Result<(), String> {
        self.live()?;
        if self.ticket(id)?.status != Status::Blocked {
            return Err(format!("Ticket {id} is not blocked."));
        }
        self.emit(Event::TicketUnblocked { id: id.into(), at })?;
        Ok(())
    }

    /// Cancels a ticket, stops its chat and blocks what depends on it.
    pub fn cancel(&mut self, id: &str, reason: &str, at: u64) -> Result<Vec<Intent>, String> {
        let ticket = self.ticket(id)?.clone();
        if ticket.status.is_terminal() {
            return Err(format!(
                "Ticket {id} is already {}.",
                ticket.status.column()
            ));
        }
        let mut stops = Vec::new();
        if let (Status::InProgress, Some(session)) = (ticket.status, ticket.session.clone()) {
            let stop = Intent::Stop {
                ticket: id.into(),
                session,
            };
            if self.request(stop.clone(), at)? {
                stops.push(stop);
            }
        }
        self.emit(Event::TicketCancelled {
            id: id.into(),
            reason: reason.into(),
            at,
        })?;
        let dependents: Vec<String> = self
            .state
            .tickets
            .iter()
            .filter(|t| !t.status.is_terminal() && t.status != Status::InProgress)
            .filter(|t| t.spec.depends_on.iter().any(|d| d == id))
            .map(|t| t.id().to_string())
            .collect();
        for dep in dependents {
            self.emit(Event::TicketBlocked {
                id: dep,
                reason: format!("dependency {id} was cancelled"),
                at,
            })?;
        }
        Ok(stops)
    }

    pub fn cancel_run(&mut self, reason: &str, at: u64) -> Result<Vec<Intent>, String> {
        self.live()?;
        let open: Vec<String> = self
            .state
            .tickets
            .iter()
            .filter(|t| !t.status.is_terminal())
            .map(|t| t.id().to_string())
            .collect();
        let mut stops = Vec::new();
        for id in open {
            if !self.ticket(&id)?.status.is_terminal() {
                stops.extend(self.cancel(&id, reason, at)?);
            }
        }
        self.emit(Event::RunCancelled {
            reason: reason.into(),
            at,
        })?;
        Ok(stops)
    }

    // ----- review and gates ---------------------------------------------

    /// The implementer hands in a version identified by its fingerprints.
    pub fn submit(&mut self, id: &str, fingerprints: Fingerprints, at: u64) -> Result<(), String> {
        self.submit_with(id, fingerprints, None, at)
    }

    /// [`Engine::submit`], with what the version leaves for the tickets that
    /// depend on it and for the next attempt.
    pub fn submit_with(
        &mut self,
        id: &str,
        fingerprints: Fingerprints,
        handover: Option<Handover>,
        at: u64,
    ) -> Result<(), String> {
        self.live()?;
        let ticket = self.ticket(id)?;
        if !matches!(ticket.status, Status::InProgress | Status::InReview) {
            return Err(format!(
                "Ticket {id} is {}; nothing to submit.",
                ticket.status.column()
            ));
        }
        if ticket.status == Status::InProgress && ticket.session.is_none() {
            return Err(format!("Ticket {id} has no implementer chat yet."));
        }
        if ticket.paused.is_some() {
            return Err(format!("Ticket {id} is paused; resume it first."));
        }
        self.emit(Event::Submitted {
            id: id.into(),
            fingerprints,
            handover,
            at,
        })?;
        Ok(())
    }

    /// Keeps the run of `check` on the project before this ticket's change.
    /// Only before a version is handed in: afterwards the project is no
    /// longer what the ticket started from. The same record twice is kept once.
    pub fn record_baseline(
        &mut self,
        id: &str,
        check: &str,
        baseline: Baseline,
        at: u64,
    ) -> Result<(), String> {
        self.live()?;
        let ticket = self.ticket(id)?;
        if ticket.fingerprints.is_some() || ticket.status.is_terminal() {
            return Err(format!(
                "Ticket {id} already has a version handed in; a baseline is taken before the change."
            ));
        }
        if !ticket.spec.checks.iter().any(|c| c.id == check) {
            return Err(format!("Ticket {id} has no check {check}."));
        }
        if ticket.baseline.get(check) == Some(&baseline) {
            return Ok(());
        }
        self.emit(Event::BaselineRecorded {
            id: id.into(),
            check: check.into(),
            baseline,
            at,
        })?;
        Ok(())
    }

    /// The identity a check launched now carries: ticket, attempt, scope,
    /// code, dependencies and test configuration of what the ticket has now.
    pub fn stamp(&self, id: &str, launched: u64) -> Result<Stamp, String> {
        self.ticket(id)?
            .stamp(launched)
            .ok_or_else(|| format!("Ticket {id} has not been submitted for checking."))
    }

    /// Records the result of a check run, tied to what the run was launched
    /// against (`stamp`), never to what the ticket has by the time the result
    /// arrives. A result for another version or attempt, or one a later run of
    /// the same check has already replaced, goes to the ticket's history only
    /// ([`Applied::History`]); the same result twice changes nothing. A valid
    /// failure of the current version that arrives after the ticket was
    /// closed reopens it and what depended on it.
    #[allow(clippy::too_many_arguments)]
    pub fn record_check(
        &mut self,
        stamp: &Stamp,
        check: &str,
        outcome: Outcome,
        justification: Option<&str>,
        evidence: Option<&str>,
        summary: Option<&str>,
        at: u64,
    ) -> Result<Applied, String> {
        self.live()?;
        let id = stamp.ticket.as_str();
        let ticket = self.ticket(id)?;
        if !ticket.spec.checks.iter().any(|c| c.id == check) {
            return Err(format!("Ticket {id} has no check {check}."));
        }
        let justification = justification.map(str::trim).filter(|j| !j.is_empty());
        if outcome == Outcome::NotApplicable && justification.is_none() {
            return Err(format!("{check}: NOT_APPLICABLE needs a justification."));
        }
        let record = CheckRecord {
            outcome,
            justification: justification.map(Into::into),
            fingerprint: stamp.fingerprint(),
            evidence: evidence.map(Into::into),
            summary: summary.map(Into::into),
            launched: stamp.launched,
        };
        let was_done = ticket.status == Status::Done;
        match self.state.place_check(id, check, &record, Some(stamp)) {
            Placement::Duplicate => return Ok(Applied::Duplicate),
            Placement::History(why) => {
                // The same result told twice is in the history once.
                let known = OtherVersion {
                    check: check.into(),
                    record: record.clone(),
                    attempt: stamp.attempt,
                    why: why.clone(),
                };
                if self.ticket(id)?.other_versions.contains(&known) {
                    return Ok(Applied::Duplicate);
                }
                self.emit(Event::CheckRecorded {
                    id: id.into(),
                    check: check.into(),
                    record,
                    stamp: Some(stamp.clone()),
                    at,
                })?;
                return Ok(Applied::History(why));
            }
            Placement::Current => {}
        }
        self.emit(Event::CheckRecorded {
            id: id.into(),
            check: check.into(),
            record,
            stamp: Some(stamp.clone()),
            at,
        })?;
        if was_done && self.mandatory_evidence(id).is_err() {
            let reopened = self.invalidate(
                Impact::CheckFailed {
                    id: id.into(),
                    check: check.into(),
                },
                at,
            )?;
            return Ok(Applied::Reopened(reopened));
        }
        Ok(Applied::Recorded)
    }

    /// Requests the independent verifier chat for the submitted version.
    pub fn request_verification(&mut self, id: &str, at: u64) -> Result<Option<Intent>, String> {
        self.live()?;
        let ticket = self.ticket(id)?;
        if ticket.status != Status::InReview {
            return Err(format!("Ticket {id} is not in review."));
        }
        let fingerprint = ticket
            .fingerprint()
            .ok_or_else(|| format!("Ticket {id} has no submitted version."))?;
        if self.state.verification_asked(ticket) {
            return Ok(None);
        }
        let intent = Intent::Verify {
            ticket: id.into(),
            attempt: ticket.attempts,
            fingerprint,
            round: self.state.verifications(ticket).count() as u32,
            harness: self.config.review.harness.clone(),
            model: self.config.review.model.clone(),
        };
        Ok(self.request(intent.clone(), at)?.then_some(intent))
    }

    fn is_author(ticket: &Ticket, identity: &str) -> bool {
        let session = session_of(identity);
        ticket
            .authors
            .iter()
            .any(|a| a == identity || session_of(a) == session)
    }

    pub fn record_verdict(
        &mut self,
        id: &str,
        verifier: &str,
        pass: bool,
        fingerprint: &str,
        notes: &str,
        at: u64,
    ) -> Result<(), String> {
        self.live()?;
        let ticket = self.ticket(id)?;
        if verifier.trim().is_empty() {
            return Err("A verdict needs the verifier's identity.".into());
        }
        if Self::is_author(ticket, verifier) {
            return Err(format!(
                "{verifier} implemented ticket {id}; the author cannot verify or approve their own work."
            ));
        }
        if ticket.status != Status::InReview {
            return Err(format!("Ticket {id} is not in review."));
        }
        self.emit(Event::VerdictRecorded {
            id: id.into(),
            verdict: Verdict {
                verifier: verifier.into(),
                pass,
                fingerprint: fingerprint.into(),
                notes: notes.into(),
                at,
            },
        })?;
        // The verdict answers the request for one.
        let asked: Vec<String> = self
            .state
            .intents
            .iter()
            .filter(|(_, r)| {
                r.state == IntentState::Requested
                    && matches!(&r.intent, Intent::Verify { ticket, .. } if ticket == id)
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in asked {
            self.complete_intent(&key, None, at)?;
        }
        if !pass {
            self.fail_attempt(id, &format!("verifier {verifier} rejected it: {notes}"), at)?;
        }
        Ok(())
    }

    /// The one check of the mandatory evidence a ticket needs, used to close
    /// it and to accept the run: every mandatory check has a result for the
    /// version the ticket has now, its final outcome is PASS (or NOT
    /// APPLICABLE with a justification), and an automatic check's PASS names
    /// where its evidence can be read.
    pub fn mandatory_evidence(&self, id: &str) -> Result<(), String> {
        let ticket = self.ticket(id)?;
        let current = ticket.fingerprint().ok_or_else(|| {
            format!("Ticket {id} has no submitted version; resubmit it after the change.")
        })?;
        for check in ticket.spec.checks.iter().filter(|c| c.mandatory) {
            let Some(record) = ticket.checks.get(&check.id) else {
                return Err(format!(
                    "Ticket {id}: mandatory check {} is still pending.",
                    check.id
                ));
            };
            if record.fingerprint != current {
                return Err(format!(
                    "Ticket {id}: mandatory check {} ran on an older version and is pending again.",
                    check.id
                ));
            }
            match record.outcome {
                Outcome::Pass
                    if !record.has_evidence() && self.config.needs_evidence(&check.id) =>
                {
                    return Err(format!(
                        "Ticket {id}: mandatory check {} passed without a reference to its evidence.",
                        check.id
                    ));
                }
                Outcome::Pass => {}
                Outcome::NotApplicable if record.justification.is_some() => {}
                Outcome::NotApplicable => {
                    return Err(format!(
                        "Ticket {id}: {} is NOT_APPLICABLE without a justification.",
                        check.id
                    ));
                }
                other => {
                    return Err(format!(
                        "Ticket {id}: mandatory check {} is {}.",
                        check.id,
                        other.label()
                    ));
                }
            }
        }
        Ok(())
    }

    /// Why ticket `id` cannot be closed now, or Ok.
    pub fn close_gate(&self, id: &str) -> Result<(), String> {
        let ticket = self.ticket(id)?;
        if ticket.status != Status::InReview {
            return Err(format!(
                "Ticket {id} is {}; only a ticket in review can be closed.",
                ticket.status.column()
            ));
        }
        let current = ticket.fingerprint().ok_or_else(|| {
            format!("Ticket {id} has no submitted version; resubmit it after the change.")
        })?;
        for dep in &ticket.spec.depends_on {
            if self.state.ticket(dep).map(|t| t.status) != Some(Status::Done) {
                return Err(format!("Ticket {id} depends on {dep}, which is not done."));
            }
        }
        let verdict = ticket
            .verdict
            .as_ref()
            .ok_or_else(|| format!("Ticket {id} has no verdict from an independent verifier."))?;
        if Self::is_author(ticket, &verdict.verifier) {
            return Err(format!(
                "Ticket {id}: the verdict comes from its author ({}).",
                verdict.verifier
            ));
        }
        if !verdict.pass {
            return Err(format!("Ticket {id}: the verifier rejected it."));
        }
        if verdict.fingerprint != current {
            return Err(format!(
                "Ticket {id}: the approval by {} is for an older version; verify the current one.",
                verdict.verifier
            ));
        }
        self.mandatory_evidence(id)?;
        Ok(())
    }

    pub fn close_ticket(&mut self, id: &str, at: u64) -> Result<(), String> {
        self.live()?;
        self.close_gate(id)?;
        let verifier = self.ticket(id)?.verdict.as_ref().unwrap().verifier.clone();
        self.emit(Event::TicketClosed {
            id: id.into(),
            verifier,
            at,
        })?;
        Ok(())
    }

    pub fn record_integration(
        &mut self,
        verifier: &str,
        pass: bool,
        fingerprint: &str,
        notes: &str,
        at: u64,
    ) -> Result<(), String> {
        self.record_integration_at(verifier, pass, fingerprint, notes, false, at)
    }

    /// Integration verified at system level, which LARGE and high risk require.
    pub fn record_system_integration(
        &mut self,
        verifier: &str,
        pass: bool,
        fingerprint: &str,
        notes: &str,
        at: u64,
    ) -> Result<(), String> {
        self.record_integration_at(verifier, pass, fingerprint, notes, true, at)
    }

    fn record_integration_at(
        &mut self,
        verifier: &str,
        pass: bool,
        fingerprint: &str,
        notes: &str,
        system: bool,
        at: u64,
    ) -> Result<(), String> {
        self.live()?;
        if let Some(t) = self
            .state
            .tickets
            .iter()
            .find(|t| Self::is_author(t, verifier))
        {
            return Err(format!(
                "{verifier} implemented ticket {}; integration needs an independent verifier.",
                t.id()
            ));
        }
        self.emit(Event::IntegrationRecorded {
            verdict: Verdict {
                verifier: verifier.into(),
                pass,
                fingerprint: fingerprint.into(),
                notes: notes.into(),
                at,
            },
            system,
        })?;
        Ok(())
    }

    /// Why the run cannot be accepted now, or Ok. Every reason is listed, so
    /// the user can fix them in one pass.
    pub fn acceptance_gate(&self) -> Result<(), String> {
        let problems = self.acceptance_problems();
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems.join(" "))
        }
    }

    /// Records the user's explicit authorization for one publishing action
    /// (commit, push, pull request…). Closing or accepting never does this.
    pub fn authorize_publication(
        &mut self,
        action: &str,
        identity: &str,
        at: u64,
    ) -> Result<(), String> {
        self.live()?;
        if !identity.starts_with("user:") {
            return Err("Only the user can authorize publishing.".into());
        }
        if action.trim().is_empty() {
            return Err("Name the action being authorized.".into());
        }
        if self.state.accepted_at.is_none() {
            return Err("Publishing is authorized after acceptance.".into());
        }
        self.emit(Event::PublicationAuthorized {
            action: action.into(),
            identity: identity.into(),
            at,
        })?;
        Ok(())
    }

    // ----- invalidation -------------------------------------------------

    /// Invalidates whatever `impact` touches, plus everything depending on
    /// it; an undeterminable impact invalidates every ticket.
    pub fn invalidate(&mut self, impact: Impact, at: u64) -> Result<Vec<Invalidation>, String> {
        self.live()?;
        let project = std::path::PathBuf::from(&self.state.project);
        let mut direct: BTreeMap<String, (Reason, Option<Fingerprints>)> = BTreeMap::new();
        let open = |t: &&Ticket| t.status != Status::Cancelled;
        match &impact {
            Impact::Undeterminable(why) => {
                for t in self.state.tickets.iter().filter(open) {
                    direct.insert(
                        t.id().into(),
                        (Reason::Undeterminable { why: why.clone() }, None),
                    );
                }
            }
            Impact::Ticket { id, fingerprints } => {
                let t = self.ticket(id)?;
                if let Some(old) = &t.fingerprints {
                    let changed = old.changed(fingerprints);
                    if !changed.is_empty() {
                        direct.insert(
                            id.clone(),
                            (
                                Reason::Affected {
                                    what: changed.join(", "),
                                },
                                Some(fingerprints.clone()),
                            ),
                        );
                    }
                }
            }
            Impact::Paths(paths) => {
                for t in self.state.tickets.iter().filter(open) {
                    if overlaps_in(&project, &t.spec.scope, paths) {
                        direct.insert(
                            t.id().into(),
                            (
                                Reason::Affected {
                                    what: "code".into(),
                                },
                                None,
                            ),
                        );
                    }
                }
            }
            Impact::CheckFailed { id, check } => {
                let t = self.ticket(id)?;
                direct.insert(
                    id.clone(),
                    (
                        Reason::CheckFailed {
                            check: check.clone(),
                        },
                        t.fingerprints.clone(),
                    ),
                );
            }
            Impact::SentBack { id, why } => {
                let t = self.ticket(id)?;
                direct.insert(
                    id.clone(),
                    (
                        Reason::SentBack { why: why.clone() },
                        t.fingerprints.clone(),
                    ),
                );
            }
            Impact::Checks(ids) => {
                for t in self.state.tickets.iter().filter(open) {
                    if t.spec.checks.iter().any(|c| ids.contains(&c.id)) {
                        direct.insert(
                            t.id().into(),
                            (
                                Reason::Affected {
                                    what: "test configuration".into(),
                                },
                                t.fingerprints.clone(),
                            ),
                        );
                    }
                }
            }
        }
        // Dependents, transitively, keep their fingerprints but lose verdicts.
        let mut all = direct.clone();
        loop {
            let before = all.len();
            for t in self.state.tickets.iter().filter(open) {
                if all.contains_key(t.id()) {
                    continue;
                }
                if let Some(dep) = t.spec.depends_on.iter().find(|d| all.contains_key(*d)) {
                    all.insert(
                        t.id().into(),
                        (
                            Reason::DependentOf {
                                ticket: dep.clone(),
                            },
                            t.fingerprints.clone(),
                        ),
                    );
                }
            }
            if all.len() == before {
                break;
            }
        }
        let mut tickets: Vec<Invalidation> = all
            .into_iter()
            .map(|(ticket, (reason, fingerprints))| Invalidation {
                ticket,
                reason,
                fingerprints,
            })
            .collect();
        tickets.sort_by(|a, b| a.reason.cmp(&b.reason).then(a.ticket.cmp(&b.ticket)));
        if tickets.is_empty() {
            return Ok(tickets);
        }
        self.emit(Event::Invalidated {
            tickets: tickets.clone(),
            at,
        })?;
        if self.state.phase.is_some_and(|p| p > Phase::Verification) {
            self.emit(Event::PhaseChanged {
                to: Phase::Verification,
                at,
            })?;
        }
        Ok(tickets)
    }
}
