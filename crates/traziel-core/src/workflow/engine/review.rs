//! Steps 12 to 14: what the run still owes before it can be accepted. Which
//! requirement is covered by which passing check, the Librarian's
//! reconciliation of the documents, the re-lint and link check recorded as
//! checks, the findings that block, and the mandatory checks of a handed-in
//! ticket (step 9) that must pass before a verifier is asked. Everything is
//! derived from events, so a restart shows the same answers.
use super::{Engine, Event, EventLog, Intent, IntentRecord, IntentState, State};
use crate::workflow::contract::Contract;
use crate::workflow::proof::{self, Proof};
use crate::workflow::ticket::{CheckRecord, CheckSpec, Outcome, Status, Ticket, TicketSpec};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// The check id of the spec lint on the reconciled documents.
pub const DOC_LINT: &str = "docs-lint";
/// Chats the final review of one version gets before the user is asked.
const AUDIT_ATTEMPTS: u32 = 2;

/// The check id of the link check on the reconciled documents.
pub const DOC_LINKS: &str = "docs-links";

/// One traceability row of the approved contract: requirement, the criteria
/// that describe it and the checks that prove it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Coverage {
    pub requirement: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub acceptance: Vec<String>,
    #[serde(default)]
    pub checks: Vec<String>,
}
impl Coverage {
    /// The traceability of `contract`, in table order, with each requirement's text.
    pub fn from_contract(contract: &Contract) -> Vec<Self> {
        let body = contract.body();
        let spec = &body.spec;
        let text = |id: &str| -> String {
            body.requirements
                .iter()
                .chain(&spec.security)
                .chain(&spec.maintainability)
                .chain(&spec.invariants)
                .find(|r| r.id == id)
                .map(|r| r.text.clone())
                .or_else(|| {
                    spec.budgets
                        .iter()
                        .find(|b| b.id == id)
                        .map(|b| b.text.clone())
                })
                .unwrap_or_default()
        };
        spec.traceability
            .iter()
            .map(|t| Coverage {
                requirement: t.requirement.clone(),
                text: text(&t.requirement),
                acceptance: t.acceptance.clone(),
                checks: t.checks.clone(),
            })
            .collect()
    }

    /// Security and performance requirements need recorded evidence.
    pub fn needs_evidence(&self) -> bool {
        self.requirement.starts_with(['S', 'P'])
    }
}

/// The Librarian's report: `Docs reconciled: yes (<identity>)`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Docs {
    pub identity: String,
    pub files: Vec<String>,
    /// What the documents were when reconciled; the re-lint must see the same.
    pub fingerprint: String,
    pub at: u64,
}

/// The user chose to deliver without reconciling documents.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiver {
    pub identity: String,
    pub reason: String,
    pub at: u64,
}

/// A finding raised against the work. A blocking one stops acceptance until
/// someone resolves it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub id: String,
    pub ticket: Option<String>,
    pub text: String,
    pub blocking: bool,
    pub by: String,
    pub at: u64,
    pub resolved: Option<(String, u64)>,
}
impl Finding {
    pub fn is_open_blocking(&self) -> bool {
        self.blocking && self.resolved.is_none()
    }
}

/// One check result that counts for a requirement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckLine {
    pub check: String,
    pub ticket: String,
    /// `None`: the check has not produced a result for the current version.
    pub outcome: Option<Outcome>,
    pub evidence: Option<String>,
    pub summary: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverState {
    /// Everything that has to prove it passed on the current version.
    Passed,
    /// Something that has to prove it ran and did not pass.
    Failed,
    /// Something that has to prove it has no result yet.
    Pending,
}
impl CoverState {
    /// Several results as one: a failure stands out, then what is missing.
    fn all(states: impl IntoIterator<Item = Self>) -> Self {
        let mut out = None;
        for state in states {
            out = Some(match (out, state) {
                (Some(Self::Failed), _) | (_, Self::Failed) => Self::Failed,
                (Some(Self::Pending), _) | (_, Self::Pending) => Self::Pending,
                _ => Self::Passed,
            });
        }
        out.unwrap_or(Self::Pending)
    }
}

/// What someone who did not write the work concluded about a criterion.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CriterionReview {
    pub by: String,
    pub outcome: Outcome,
    /// What was looked at and what it showed.
    pub note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
    /// The version of the covering tickets that was reviewed.
    pub fingerprint: String,
    pub at: u64,
}

/// One check text of the contract and where it stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProofLine {
    pub text: String,
    pub proof: Proof,
    pub state: CoverState,
}

/// One acceptance criterion of a requirement and where it stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CriterionLine {
    pub id: String,
    pub state: CoverState,
    /// Checks do not prove it on their own: it needs a review.
    pub manual: bool,
    /// The review of the current version.
    pub review: Option<CriterionReview>,
}
impl CriterionLine {
    /// Settled by the user's own decision: never shown as a check that passed.
    pub fn accepted_by_user(&self) -> bool {
        self.state == CoverState::Passed
            && self
                .review
                .as_ref()
                .is_some_and(|r| r.by == super::super::flow::USER)
    }
}

/// A requirement against what proves it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Covered {
    pub requirement: String,
    pub text: String,
    pub acceptance: Vec<String>,
    /// The checks the contract's traceability names.
    pub traced: Vec<String>,
    /// Tickets that say they cover it.
    pub tickets: Vec<String>,
    /// The results its checks have, by ticket.
    pub lines: Vec<CheckLine>,
    pub proofs: Vec<ProofLine>,
    pub criteria: Vec<CriterionLine>,
    pub state: CoverState,
    /// A security or performance requirement needs evidence.
    pub needs_evidence: bool,
    pub has_evidence: bool,
}
impl Covered {
    /// It is covered, and part of that is the user's own decision.
    pub fn accepted_by_user(&self) -> bool {
        self.state == CoverState::Passed && self.criteria.iter().any(|c| c.accepted_by_user())
    }

    /// Why the requirement is not satisfied; `None` when it is.
    pub fn problem(&self) -> Option<String> {
        match self.state {
            CoverState::Passed if self.needs_evidence && !self.has_evidence => Some(format!(
                "{}: a security or performance requirement needs recorded evidence",
                self.requirement
            )),
            CoverState::Passed => None,
            CoverState::Failed => {
                let mut bad: Vec<String> = self
                    .lines
                    .iter()
                    .filter_map(|l| {
                        l.outcome
                            .filter(|o| !matches!(o, Outcome::Pass | Outcome::NotApplicable))
                            .map(|o| format!("{} {} on {}", l.check, o.label(), l.ticket))
                    })
                    .collect();
                bad.extend(
                    self.criteria
                        .iter()
                        .filter(|c| c.review.is_some() && c.state == CoverState::Failed)
                        .map(|c| format!("{} did not pass its review", c.id)),
                );
                Some(format!("{}: {}", self.requirement, bad.join(", ")))
            }
            CoverState::Pending => {
                let (checks, reviews, rules) = self.waiting();
                let mut parts = Vec::new();
                for (label, ids) in [
                    ("no result yet from", checks),
                    ("needs an independent review of", reviews),
                    ("waits for the formal rule", rules),
                ] {
                    if !ids.is_empty() {
                        parts.push(format!("{label} {}", ids.join(", ")));
                    }
                }
                Some(format!(
                    "{}: {}",
                    self.requirement,
                    if parts.is_empty() {
                        "no check has run for it".into()
                    } else {
                        parts.join("; ")
                    }
                ))
            }
        }
    }

    /// What has no result yet: `(checks, criteria to review, formal rules)`.
    pub fn waiting(&self) -> (Vec<String>, Vec<String>, Vec<String>) {
        let (mut checks, mut rules) = (Vec::new(), Vec::new());
        for line in self
            .proofs
            .iter()
            .filter(|p| p.state == CoverState::Pending)
        {
            let (list, id) = match &line.proof {
                Proof::Run { check, .. } => (&mut checks, check),
                Proof::Formal { rule } => (&mut rules, rule),
                Proof::Manual => continue,
            };
            if !list.contains(id) {
                list.push(id.clone());
            }
        }
        let reviews = self
            .criteria
            .iter()
            .filter(|c| c.manual && c.state == CoverState::Pending)
            .map(|c| c.id.clone())
            .collect();
        (checks, reviews, rules)
    }

    /// Only its formal rules are missing. The engine does not run them: the
    /// delivery reads their results and answers for them.
    pub fn waits_for_rules_only(&self) -> bool {
        let (checks, reviews, rules) = self.waiting();
        self.state == CoverState::Pending
            && checks.is_empty()
            && reviews.is_empty()
            && !rules.is_empty()
    }

    /// Reads the formal rules' results into it.
    pub fn with_rules(mut self, satisfied: impl Fn(&str) -> bool) -> Self {
        for line in &mut self.proofs {
            if let Proof::Formal { rule } = &line.proof {
                if satisfied(rule) {
                    line.state = CoverState::Passed;
                }
            }
        }
        let checked = CoverState::all(
            self.proofs
                .iter()
                .filter(|p| p.proof != Proof::Manual)
                .map(|p| p.state),
        );
        for c in self.criteria.iter_mut().filter(|c| !c.manual) {
            if c.review.is_none() {
                c.state = checked;
            }
        }
        self.state = self.overall();
        self
    }

    fn overall(&self) -> CoverState {
        CoverState::all(
            self.proofs
                .iter()
                .map(|p| p.state)
                .chain(self.criteria.iter().map(|c| c.state)),
        )
    }
}

/// Where a handed-in ticket stands on its mandatory checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChecksGate {
    /// Every mandatory check passed (or is justified not applicable) on the current version.
    Passed,
    /// Mandatory checks without a current result.
    Pending(Vec<String>),
    /// Mandatory checks that failed, were blocked or skipped: `(check, outcome, why)`.
    Failed(Vec<(String, Outcome, String)>),
}

fn current_record<'a>(ticket: &'a Ticket, check: &str) -> Option<&'a CheckRecord> {
    let current = ticket.fingerprint()?;
    ticket
        .checks
        .get(check)
        .filter(|r| r.fingerprint == current)
}

/// What the runs of one check say together: every ticket it decides has to
/// have passed it, and at least one really did.
fn run_state(lines: &[CheckLine]) -> CoverState {
    if lines
        .iter()
        .all(|l| l.outcome == Some(Outcome::NotApplicable))
    {
        return CoverState::Pending;
    }
    CoverState::all(lines.iter().map(|l| match l.outcome {
        Some(Outcome::Pass | Outcome::NotApplicable) => CoverState::Passed,
        Some(_) => CoverState::Failed,
        None => CoverState::Pending,
    }))
}

impl State {
    /// A ticket was invalidated after this was asked for: its answer is about
    /// an earlier result.
    pub fn changed_since(&self, asked: &IntentRecord) -> bool {
        self.invalidations
            .last()
            .is_some_and(|(changed, _)| *changed >= asked.requested_at)
    }

    /// What `text`, a check of the contract, is. Planned with the project's
    /// commands when the tickets were made; a run from before that reads the
    /// text on its own.
    pub fn proof_of(&self, text: &str) -> Proof {
        if let Some(planned) = self.proofs.get(text) {
            return planned.clone();
        }
        let named = self
            .tickets
            .iter()
            .any(|t| t.spec.checks.iter().any(|c| c.id == text));
        if named {
            return Proof::Run {
                check: text.into(),
                shallow: false,
            };
        }
        proof::classify(text, &[], &[])
    }

    /// The version of the work `criterion` (or a requirement without
    /// criteria) is reviewed on: that of every live ticket covering it.
    /// `None` while one of them has nothing handed in.
    pub fn criterion_fingerprint(&self, criterion: &str) -> Option<String> {
        let covering = self.covering(criterion);
        let mut parts = Vec::new();
        for t in &covering {
            parts.push(format!("{}\0{}", t.id(), t.fingerprint()?));
        }
        (!parts.is_empty()).then(|| crate::workflow::sha256(parts.join("\n").as_bytes()))
    }

    /// The live tickets that cover the requirements `criterion` belongs to;
    /// all of them when none says it does.
    pub fn covering(&self, criterion: &str) -> Vec<&Ticket> {
        let rows: BTreeSet<&str> = self
            .coverage
            .iter()
            .filter(|c| c.requirement == criterion || c.acceptance.iter().any(|a| a == criterion))
            .map(|c| c.requirement.as_str())
            .collect();
        let live = || {
            self.tickets
                .iter()
                .filter(|t| t.status != Status::Cancelled)
        };
        let covering: Vec<&Ticket> = live()
            .filter(|t| {
                t.spec
                    .requirements
                    .iter()
                    .any(|r| rows.contains(r.as_str()))
            })
            .collect();
        if covering.is_empty() {
            live().collect()
        } else {
            covering
        }
    }

    /// The review of `criterion` that is about the work as it is now.
    pub fn current_review(&self, criterion: &str) -> Option<&CriterionReview> {
        let review = self.reviews.get(criterion)?;
        (self.criterion_fingerprint(criterion).as_deref() == Some(&review.fingerprint))
            .then_some(review)
    }

    /// Each requirement of the approved contract against everything that has
    /// to prove it: every check it names, on every live ticket that check
    /// decides, and a review of each criterion the checks do not prove. Only
    /// results for the version a ticket now has count.
    pub fn requirement_coverage(&self) -> Vec<Covered> {
        let live: Vec<&Ticket> = self
            .tickets
            .iter()
            .filter(|t| t.status != Status::Cancelled)
            .collect();
        let results = |check: &str| -> Vec<CheckLine> {
            live.iter()
                .filter(|t| t.spec.checks.iter().any(|c| c.id == check))
                .map(|t| {
                    let record = current_record(t, check);
                    CheckLine {
                        check: check.into(),
                        ticket: t.id().into(),
                        outcome: record.map(|r| r.outcome),
                        evidence: record.and_then(|r| r.evidence.clone()),
                        summary: record.and_then(|r| r.summary.clone()),
                    }
                })
                .collect()
        };
        self.coverage
            .iter()
            .map(|c| {
                let mut lines: Vec<CheckLine> = Vec::new();
                let mut proofs: Vec<ProofLine> = Vec::new();
                for text in c.checks.iter().filter(|t| !t.trim().is_empty()) {
                    let proof = self.proof_of(text);
                    let state = match &proof {
                        Proof::Run { check, .. } => {
                            let found = results(check);
                            let state = run_state(&found);
                            for line in found {
                                if !lines.contains(&line) {
                                    lines.push(line);
                                }
                            }
                            state
                        }
                        Proof::Manual | Proof::Formal { .. } => CoverState::Pending,
                    };
                    proofs.push(ProofLine {
                        text: text.clone(),
                        proof,
                        state,
                    });
                }
                // A build or a lint says nothing about behaviour, and a
                // reading has to be done by someone: both need a review.
                let manual = proofs.iter().any(|p| p.proof == Proof::Manual)
                    || !proofs.iter().any(|p| {
                        matches!(
                            p.proof,
                            Proof::Run { shallow: false, .. } | Proof::Formal { .. }
                        )
                    });
                let checked = CoverState::all(
                    proofs
                        .iter()
                        .filter(|p| p.proof != Proof::Manual)
                        .map(|p| p.state),
                );
                let subjects = if c.acceptance.is_empty() && manual {
                    vec![c.requirement.clone()]
                } else {
                    c.acceptance.clone()
                };
                let criteria: Vec<CriterionLine> = subjects
                    .into_iter()
                    .map(|id| {
                        let review = self.current_review(&id).cloned();
                        let state = match &review {
                            Some(r) if r.outcome == Outcome::Fail => CoverState::Failed,
                            // Reviewed, and it could not be told: the user decides.
                            Some(r) if r.outcome != Outcome::Pass => CoverState::Pending,
                            Some(_) if manual => CoverState::Passed,
                            None if manual => CoverState::Pending,
                            _ => checked,
                        };
                        CriterionLine {
                            id,
                            state,
                            manual,
                            review,
                        }
                    })
                    .collect();
                let reviewed = CoverState::all(criteria.iter().map(|c| c.state));
                for p in proofs.iter_mut().filter(|p| p.proof == Proof::Manual) {
                    p.state = reviewed;
                }
                let has_evidence = lines
                    .iter()
                    .any(|l| l.outcome == Some(Outcome::Pass) && l.evidence.is_some())
                    || criteria.iter().any(|c| {
                        c.review
                            .as_ref()
                            .is_some_and(|r| r.outcome == Outcome::Pass && r.evidence.is_some())
                    });
                let mut covered = Covered {
                    requirement: c.requirement.clone(),
                    text: c.text.clone(),
                    acceptance: c.acceptance.clone(),
                    traced: c.checks.clone(),
                    tickets: live
                        .iter()
                        .filter(|t| t.spec.requirements.contains(&c.requirement))
                        .map(|t| t.id().to_string())
                        .collect(),
                    state: CoverState::Pending,
                    needs_evidence: c.needs_evidence(),
                    has_evidence,
                    lines,
                    proofs,
                    criteria,
                };
                covered.state = covered.overall();
                covered
            })
            .collect()
    }

    /// The criteria no reviewer has looked at on the work as it is.
    pub fn criteria_to_review(&self) -> Vec<String> {
        let mut out = self.criteria_unproven();
        out.retain(|id| self.current_review(id).is_none());
        out
    }

    /// The criteria that need a review and have no passing one: those not
    /// looked at, and those a reviewer could not settle.
    pub fn criteria_unproven(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for c in self.requirement_coverage() {
            for id in c.waiting().1 {
                if !out.contains(&id) {
                    out.push(id);
                }
            }
        }
        out
    }

    /// Integration applies and nobody has judged these exact changes.
    pub fn integration_missing(&self) -> bool {
        self.integration_applies()
            && self
                .integration
                .as_ref()
                .is_none_or(|v| v.fingerprint != self.integration_fingerprint())
    }

    pub fn open_blocking_findings(&self) -> Vec<&Finding> {
        self.findings
            .iter()
            .filter(|f| f.is_open_blocking())
            .collect()
    }

    /// Where `id`'s mandatory checks stand for the version it has now.
    /// `needs_evidence` says which checks must name their evidence to pass.
    pub fn checks_gate(
        &self,
        id: &str,
        needs_evidence: impl Fn(&str) -> bool,
    ) -> Option<ChecksGate> {
        let ticket = self.ticket(id)?;
        let mut pending = Vec::new();
        let mut failed = Vec::new();
        for check in ticket.spec.checks.iter().filter(|c| c.mandatory) {
            match current_record(ticket, &check.id) {
                None => pending.push(check.id.clone()),
                Some(r) => match r.outcome {
                    Outcome::Pass if !r.has_evidence() && needs_evidence(&check.id) => {
                        failed.push((
                            check.id.clone(),
                            r.outcome,
                            "passed without a reference to its evidence".into(),
                        ))
                    }
                    Outcome::Pass => {}
                    Outcome::NotApplicable if r.justification.is_some() => {}
                    Outcome::NotApplicable => failed.push((
                        check.id.clone(),
                        r.outcome,
                        "not applicable without a justification".into(),
                    )),
                    other => failed.push((
                        check.id.clone(),
                        other,
                        r.summary
                            .clone()
                            .unwrap_or_else(|| "no detail reported".into()),
                    )),
                },
            }
        }
        Some(if !failed.is_empty() {
            ChecksGate::Failed(failed)
        } else if !pending.is_empty() {
            ChecksGate::Pending(pending)
        } else {
            ChecksGate::Passed
        })
    }

    /// What an open run whose tickets are all done waits for, in words.
    pub fn closing(&self) -> Option<&'static str> {
        let mut live = self
            .tickets
            .iter()
            .filter(|t| t.status != Status::Cancelled)
            .peekable();
        if self.cancelled.is_some()
            || self.accepted_at.is_some()
            || live.peek().is_none()
            || live.any(|t| t.status != Status::Done)
        {
            return None;
        }
        let integrated = !self.integration_applies()
            || self
                .integration
                .as_ref()
                .is_some_and(|v| v.pass && v.fingerprint == self.integration_fingerprint());
        let auditing = self
            .pending_intents()
            .iter()
            .any(|i| matches!(i, Intent::Audit { .. }));
        Some(if auditing {
            "An independent reviewer checks the whole result"
        } else if !integrated {
            "Needs the integration check, in Review"
        } else if !self.docs_settled() {
            "The Librarian updates the documents"
        } else {
            "Ready to close, in Review"
        })
    }

    /// The documents are reconciled, or the user waived it.
    pub fn docs_settled(&self) -> bool {
        self.docs.is_some() || self.docs_waiver.is_some()
    }

    /// Why the re-lint and link check do not vouch for the reconciled
    /// documents; empty when both passed on exactly what was reconciled.
    pub fn relint_problems(&self) -> Vec<String> {
        let Some(docs) = &self.docs else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (id, label) in [(DOC_LINT, "Spec lint"), (DOC_LINKS, "Link check")] {
            match self.doc_checks.get(id) {
                None => out.push(format!("{label} has not run on the reconciled documents.")),
                Some(r) if r.fingerprint != docs.fingerprint => out.push(format!(
                    "{label} ran on other documents than the ones reconciled; run it again."
                )),
                Some(r) if r.outcome != Outcome::Pass => out.push(format!(
                    "{label} {}: {}",
                    r.outcome.label(),
                    r.summary.as_deref().unwrap_or("no detail reported")
                )),
                Some(_) => {}
            }
        }
        out
    }

    pub(super) fn apply_review(&mut self, event: &Event) {
        match event {
            Event::DocsReconciled {
                identity,
                files,
                fingerprint,
                at,
            } => {
                self.docs = Some(Docs {
                    identity: identity.clone(),
                    files: files.clone(),
                    fingerprint: fingerprint.clone(),
                    at: *at,
                });
                // Earlier results were for earlier documents.
                self.doc_checks.clear();
            }
            Event::DocsWaived {
                identity,
                reason,
                at,
            } => {
                self.docs_waiver = Some(Waiver {
                    identity: identity.clone(),
                    reason: reason.clone(),
                    at: *at,
                })
            }
            Event::DocCheckRecorded { check, record, .. } => {
                self.doc_checks.insert(check.clone(), record.clone());
            }
            Event::FindingRaised {
                id,
                ticket,
                text,
                blocking,
                by,
                at,
            } => self.findings.push(Finding {
                id: id.clone(),
                ticket: ticket.clone(),
                text: text.clone(),
                blocking: *blocking,
                by: by.clone(),
                at: *at,
                resolved: None,
            }),
            Event::FindingResolved { id, by, at } => {
                if let Some(f) = self.findings.iter_mut().find(|f| &f.id == id) {
                    f.resolved = Some((by.clone(), *at));
                }
            }
            Event::ProofsPlanned { proofs, .. } => self.proofs = proofs.clone(),
            Event::ChecksPlanned { id, checks, .. } => {
                if let Some(t) = self.tickets.iter_mut().find(|t| t.id() == id) {
                    t.spec.checks = checks.clone();
                }
            }
            Event::CriterionReviewed { criterion, review } => {
                self.reviews.insert(criterion.clone(), review.clone());
            }
            _ => {}
        }
    }
}

impl<L: EventLog> Engine<L> {
    /// Records what each check text of the contract is, once per change.
    pub fn plan_proofs(
        &mut self,
        proofs: std::collections::BTreeMap<String, Proof>,
        at: u64,
    ) -> Result<(), String> {
        self.live()?;
        if self.state.proofs != proofs {
            self.emit(Event::ProofsPlanned { proofs, at })?;
        }
        Ok(())
    }

    /// Changes which checks decide a ticket. Its results stay as they are;
    /// the caller hands in the new version, whose test configuration differs.
    pub fn plan_checks(&mut self, id: &str, checks: Vec<CheckSpec>, at: u64) -> Result<(), String> {
        self.live()?;
        let ticket = self.ticket(id)?;
        if ticket.status == Status::Cancelled || ticket.spec.checks == checks {
            return Ok(());
        }
        let spec = TicketSpec {
            checks: checks.clone(),
            ..ticket.spec.clone()
        };
        self.validate_spec(&spec, true)?;
        self.emit(Event::ChecksPlanned {
            id: id.into(),
            checks,
            at,
        })?;
        Ok(())
    }

    /// Records the review of one criterion, on the work as it is now. Whoever
    /// implemented what it is about cannot give it.
    pub fn review_criterion(
        &mut self,
        criterion: &str,
        by: &str,
        outcome: Outcome,
        note: &str,
        evidence: Option<&str>,
        at: u64,
    ) -> Result<(), String> {
        self.live()?;
        if self.state.accepted_at.is_some() {
            return Err("The run is already closed.".into());
        }
        let known = self
            .state
            .coverage
            .iter()
            .any(|c| c.requirement == criterion || c.acceptance.iter().any(|a| a == criterion));
        if !known {
            return Err(format!("The contract has no criterion {criterion}."));
        }
        if by.trim().is_empty() || note.trim().is_empty() {
            return Err(format!(
                "The review of {criterion} needs who did it and what it showed."
            ));
        }
        if let Some(t) = self
            .state
            .covering(criterion)
            .into_iter()
            .find(|t| Self::is_author(t, by))
        {
            return Err(format!(
                "{by} implemented ticket {}; {criterion} needs an independent review.",
                t.id()
            ));
        }
        let fingerprint = self
            .state
            .criterion_fingerprint(criterion)
            .ok_or_else(|| format!("The work {criterion} is about has not been handed in yet."))?;
        self.emit(Event::CriterionReviewed {
            criterion: criterion.into(),
            review: CriterionReview {
                by: by.into(),
                outcome,
                note: note.trim().into(),
                evidence: evidence.map(Into::into),
                fingerprint,
                at,
            },
        })?;
        Ok(())
    }

    /// The final review is due: every ticket is done, every check of the
    /// contract passed, and integration or a criterion still waits for
    /// someone to look at the result as a whole. One chat per version unless
    /// `again` asks for another; `None` when it is not due.
    pub fn request_audit(&mut self, again: bool, at: u64) -> Result<Option<Intent>, String> {
        self.live()?;
        let state = &self.state;
        let mut live = state
            .tickets
            .iter()
            .filter(|t| t.status != Status::Cancelled)
            .peekable();
        if state.accepted_at.is_some()
            || live.peek().is_none()
            || live.any(|t| t.status != Status::Done)
        {
            return Ok(None);
        }
        let missing = state.integration_missing();
        if !again && !missing && state.criteria_to_review().is_empty() {
            return Ok(None);
        }
        // Its verdict would be about a result that is not proven yet.
        let unproven = state.requirement_coverage().iter().any(|c| {
            c.proofs
                .iter()
                .any(|p| matches!(p.proof, Proof::Run { .. }) && p.state != CoverState::Passed)
        });
        if unproven {
            return Ok(None);
        }
        let current = state.integration_fingerprint();
        let mut attempt = 0;
        for record in state.intents.values() {
            if let Intent::Audit {
                fingerprint,
                attempt: n,
                ..
            } = &record.intent
            {
                if *fingerprint == current {
                    let failed = matches!(record.state, IntentState::Failed { .. });
                    if record.state == IntentState::Requested
                        || (!again && (!failed || *n >= AUDIT_ATTEMPTS))
                    {
                        return Ok(None);
                    }
                    attempt = attempt.max(*n);
                }
            }
        }
        let intent = Intent::Audit {
            fingerprint: current,
            attempt: attempt + 1,
            harness: self.config.review.harness.clone(),
            model: self.config.review.model.clone(),
        };
        Ok(self.request(intent.clone(), at)?.then_some(intent))
    }

    /// A review of the whole found something wrong with a finished ticket: it
    /// and what depends on it are open again, and the ticket is redone within
    /// its retry limits.
    pub fn send_back(&mut self, id: &str, why: &str, at: u64) -> Result<(), String> {
        self.invalidate(
            super::Impact::SentBack {
                id: id.into(),
                why: why.into(),
            },
            at,
        )?;
        self.fail_attempt(id, why, at)
    }

    /// Where the mandatory checks of `id` stand for its current version.
    pub fn checks_gate(&self, id: &str) -> Option<ChecksGate> {
        self.state
            .checks_gate(id, |check| self.config.needs_evidence(check))
    }

    /// Everything that keeps the run from being accepted now, in the order a
    /// person would fix it; empty when it can be accepted.
    pub fn acceptance_problems(&self) -> Vec<String> {
        let state = &self.state;
        let mut out = Vec::new();
        if state.approved_hash.is_none() {
            return vec!["No approved contract.".into()];
        }
        let live: Vec<&Ticket> = state
            .tickets
            .iter()
            .filter(|t| t.status != Status::Cancelled)
            .collect();
        if live.is_empty() {
            return vec!["There are no tickets to accept.".into()];
        }
        let open: Vec<String> = live
            .iter()
            .filter(|t| t.status != Status::Done)
            .map(|t| format!("{} ({})", t.id(), t.status.column()))
            .collect();
        if !open.is_empty() {
            out.push(format!("Tickets not done: {}.", open.join(", ")));
            // Why each ticket in review cannot close: a mandatory check still
            // pending, an approval for an older version, a rejected verdict.
            out.extend(
                live.iter()
                    .filter(|t| t.status == Status::InReview)
                    .filter_map(|t| self.close_gate(t.id()).err()),
            );
        }
        // A ticket closed earlier must still stand on current evidence: a
        // contradicting result recorded since, or one missing its reference,
        // is a reason of its own.
        for t in live.iter().filter(|t| t.status == Status::Done) {
            if let Err(why) = self.mandatory_evidence(t.id()) {
                out.push(why);
            }
        }
        let pending: Vec<String> = state
            .pending_intents()
            .iter()
            .map(|intent| match intent {
                Intent::Dispatch { ticket, .. } => format!("implementing {ticket}"),
                Intent::Verify { ticket, .. } => format!("verifying {ticket}"),
                Intent::Reconcile { .. } => "the Librarian on the documents".into(),
                Intent::Audit { .. } => "the final review".into(),
                other => other.key(),
            })
            .collect();
        if !pending.is_empty() {
            out.push(format!("Actions still running: {}.", pending.join(", ")));
        }
        if state.integration_applies() {
            match &state.integration {
                None => out.push("Integration applies and has no verdict yet.".into()),
                Some(v) if !v.pass => out.push("Integration failed.".into()),
                Some(v) if v.fingerprint != state.integration_fingerprint() => out.push(
                    "The integration verdict is for an older set of changes; verify again.".into(),
                ),
                Some(_) => {
                    let system = state
                        .classification
                        .as_ref()
                        .is_some_and(|c| c.consequences().system_integration);
                    if system && !state.integration_system {
                        out.push(
                            "LARGE or high risk needs a system-level integration verification."
                                .into(),
                        );
                    }
                }
            }
        }
        let covered = state.requirement_coverage();
        let missing: Vec<String> = covered
            .iter()
            .filter(|c| c.state != CoverState::Passed && !c.waits_for_rules_only())
            .filter_map(Covered::problem)
            .collect();
        if !missing.is_empty() {
            out.push(format!(
                "Requirements not covered yet: {}.",
                missing.join("; ")
            ));
        }
        let unevidenced: Vec<&str> = covered
            .iter()
            .filter(|c| c.state == CoverState::Passed && c.needs_evidence && !c.has_evidence)
            .map(|c| c.requirement.as_str())
            .collect();
        if !unevidenced.is_empty() {
            out.push(format!(
                "Security and performance evidence is missing for {}.",
                unevidenced.join(", ")
            ));
        }
        let findings = state.open_blocking_findings();
        if !findings.is_empty() {
            out.push(format!(
                "Blocking findings are still open: {}.",
                findings
                    .iter()
                    .map(|f| format!("{} ({})", f.id, f.text))
                    .collect::<Vec<_>>()
                    .join("; ")
            ));
        }
        if self.config.docs_required && state.docs_waiver.is_none() {
            if state.docs.is_none() {
                out.push(
                    "Docs are not reconciled: the Librarian does it once every ticket is done, or someone who implemented none of them."
                        .into(),
                );
            } else {
                out.extend(state.relint_problems());
            }
        }
        out
    }

    /// Records the Librarian's reconciliation. `identity` is whoever
    /// reconciled the documents; it may not have implemented any ticket.
    pub fn record_docs_reconciled(
        &mut self,
        identity: &str,
        files: &[String],
        fingerprint: &str,
        at: u64,
    ) -> Result<(), String> {
        self.live()?;
        let identity = identity.trim();
        if identity.is_empty() || !identity.contains(':') {
            return Err("Docs reconciled needs the Librarian's identity, like review:12.".into());
        }
        if let Some(t) = self
            .state
            .tickets
            .iter()
            .find(|t| Self::is_author(t, identity))
        {
            return Err(format!(
                "{identity} implemented ticket {}; the documents must be reconciled by someone else.",
                t.id()
            ));
        }
        let open: Vec<&str> = self
            .state
            .tickets
            .iter()
            .filter(|t| !t.status.is_terminal())
            .map(Ticket::id)
            .collect();
        if !open.is_empty() {
            return Err(format!(
                "Reconcile the documents once the tickets are done; still open: {}.",
                open.join(", ")
            ));
        }
        self.emit(Event::DocsReconciled {
            identity: identity.into(),
            files: files.to_vec(),
            fingerprint: fingerprint.into(),
            at,
        })?;
        Ok(())
    }

    /// Step 12 is due: documents are required, not yet reconciled or waived,
    /// every ticket is done and integration (when it applies) passed on
    /// exactly these changes. Asks for the Librarian's chat once per version:
    /// `None` when it is not due, or a chat for it exists or is being made.
    pub fn request_reconciliation(&mut self, at: u64) -> Result<Option<Intent>, String> {
        self.live()?;
        let state = &self.state;
        let Some(hash) = state.approved_hash.clone() else {
            return Ok(None);
        };
        if !self.config.docs_required || state.docs_settled() {
            return Ok(None);
        }
        let live: Vec<&Ticket> = state
            .tickets
            .iter()
            .filter(|t| t.status != Status::Cancelled)
            .collect();
        if live.is_empty() || live.iter().any(|t| t.status != Status::Done) {
            return Ok(None);
        }
        if state.integration_applies()
            && !state
                .integration
                .as_ref()
                .is_some_and(|v| v.pass && v.fingerprint == state.integration_fingerprint())
        {
            return Ok(None);
        }
        let mut attempt = 0;
        for record in state.intents.values() {
            if let Intent::Reconcile {
                hash: h,
                attempt: n,
                ..
            } = &record.intent
            {
                if *h == hash {
                    // A change since then dropped what it reconciled: again.
                    let outdated = state.changed_since(record);
                    if !matches!(record.state, IntentState::Failed { .. }) && !outdated {
                        return Ok(None);
                    }
                    attempt = attempt.max(*n);
                }
            }
        }
        let intent = Intent::Reconcile {
            hash,
            attempt: attempt + 1,
            harness: self.config.review.harness.clone(),
            model: self.config.review.model.clone(),
        };
        Ok(self.request(intent.clone(), at)?.then_some(intent))
    }

    /// The user delivers without reconciliation, and says why.
    pub fn waive_docs(&mut self, identity: &str, reason: &str, at: u64) -> Result<(), String> {
        self.live()?;
        if !identity.starts_with("user:") {
            return Err("Only the user can skip the documentation step.".into());
        }
        if reason.trim().is_empty() {
            return Err("Say why the documents are not reconciled.".into());
        }
        self.emit(Event::DocsWaived {
            identity: identity.into(),
            reason: reason.trim().into(),
            at,
        })?;
        Ok(())
    }

    /// Records the re-lint (`docs-lint`) or the link check (`docs-links`) of
    /// the reconciled documents, tied to what was reconciled.
    pub fn record_doc_check(
        &mut self,
        check: &str,
        outcome: Outcome,
        evidence: Option<&str>,
        summary: &str,
        at: u64,
    ) -> Result<(), String> {
        self.live()?;
        if ![DOC_LINT, DOC_LINKS].contains(&check) {
            return Err(format!("{check} is not a document check."));
        }
        let Some(docs) = &self.state.docs else {
            return Err("The documents have not been reconciled yet.".into());
        };
        let fingerprint = docs.fingerprint.clone();
        self.emit(Event::DocCheckRecorded {
            check: check.into(),
            record: CheckRecord {
                outcome,
                justification: None,
                fingerprint,
                evidence: evidence.map(Into::into),
                summary: Some(summary.into()),
                launched: at,
            },
            at,
        })?;
        Ok(())
    }

    /// Records a finding; a blocking one keeps the run from being accepted.
    pub fn raise_finding(
        &mut self,
        ticket: Option<&str>,
        text: &str,
        blocking: bool,
        by: &str,
        at: u64,
    ) -> Result<String, String> {
        self.live()?;
        if text.trim().is_empty() {
            return Err("A finding needs its text.".into());
        }
        if by.trim().is_empty() {
            return Err("A finding needs who raised it.".into());
        }
        if let Some(id) = ticket {
            self.ticket(id)?;
        }
        let id = format!("F{}", self.state.findings.len() + 1);
        self.emit(Event::FindingRaised {
            id: id.clone(),
            ticket: ticket.map(Into::into),
            text: text.trim().into(),
            blocking,
            by: by.into(),
            at,
        })?;
        Ok(id)
    }

    /// Resolves a finding. Whoever raised it does not close it: another
    /// identity has to say it is dealt with.
    pub fn resolve_finding(&mut self, id: &str, by: &str, at: u64) -> Result<(), String> {
        self.live()?;
        let finding = self
            .state
            .findings
            .iter()
            .find(|f| f.id == id)
            .ok_or_else(|| format!("Unknown finding {id}."))?;
        if finding.resolved.is_some() {
            return Err(format!("{id} is already resolved."));
        }
        if by.trim().is_empty() {
            return Err("Resolving a finding needs an identity.".into());
        }
        if let Some(t) = finding.ticket.as_deref().and_then(|t| self.state.ticket(t)) {
            if Self::is_author(t, by) {
                return Err(format!(
                    "{by} implemented ticket {}; they cannot resolve findings about it.",
                    t.id()
                ));
            }
        }
        self.emit(Event::FindingResolved {
            id: id.into(),
            by: by.into(),
            at,
        })?;
        Ok(())
    }
}
