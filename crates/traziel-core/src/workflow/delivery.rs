//! Review and delivery (protocol steps 12 to 16) as plain data, from what is
//! stored: which requirement is covered by which check, who verified each
//! change, what each formal rule claims and what its verifier said, the
//! documents, the findings and everything that still blocks the close.
//! [`close`] is the one way to close a run, and it asks the same gates the
//! view shows. Closing never authorizes publishing: that is
//! [`authorize_publication`], one action at a time, from the user.
//!
//! All functions do blocking store and file I/O; call them off the UI thread.
use super::checks;
use super::contract::{BackTranslation, Contract};
use super::engine::{
    CoverState, Covered, Docs, Engine, Finding, Publication, State, Waiver, DOC_LINKS, DOC_LINT,
};
use super::flow;
use super::formal::{self, Level, Method, Record, Rule as FormalRule, Verdict as FormalVerdict};
use super::log::EventLog;
use super::phase::Phase;
use super::proof::Missing;
use super::settings::Resolved;
use super::standing::Standing;
use super::store;
use super::ticket::{Outcome, Status};
use super::{docs, report};
use crate::store::Store;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// A criterion of the contract, shown under its requirement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Criterion {
    pub id: String,
    pub kind: String,
    pub text: String,
}

/// requirement -> criteria -> checks -> status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Requirement {
    pub covered: Covered,
    pub criteria: Vec<Criterion>,
}
impl Requirement {
    pub fn id(&self) -> &str {
        &self.covered.requirement
    }
    pub fn satisfied(&self) -> bool {
        self.covered.problem().is_none()
    }
}

/// Who implemented and who verified one ticket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub ticket: String,
    pub title: String,
    pub column: &'static str,
    pub authors: Vec<String>,
    pub verifier: Option<String>,
    pub verdict_pass: Option<bool>,
    /// The verdict is for the version the ticket has now.
    pub current: bool,
    /// The verifier did not implement any version of the ticket.
    pub independent: bool,
    pub closed_by: Option<String>,
    /// Why the ticket cannot be closed now (only for a ticket in review).
    pub close_blocker: Option<String>,
}
impl Change {
    /// Verified: an independent identity passed this exact version.
    pub fn verified(&self) -> bool {
        self.verdict_pass == Some(true) && self.current && self.independent
    }
}

/// One formal rule in plain words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormalRow {
    pub rule: String,
    pub requirement: String,
    /// What was attempted, in plain language.
    pub claim: String,
    pub assumptions: Vec<String>,
    pub level: Level,
    pub method: Method,
    pub tool: String,
    /// `Some(false)`: looked up and not installed.
    pub tool_available: Option<bool>,
    pub tool_version: Option<String>,
    /// The latest result; `None`: never run for this run.
    pub verdict: Option<FormalVerdict>,
    pub explanation: String,
    /// What the result covers, so examples are never read as a proof.
    pub covers: String,
    pub examples: (usize, usize),
    pub evidence: Option<PathBuf>,
    /// The sources, inputs or command changed after the result.
    pub stale: bool,
    /// What checking it runs: `tool version_args` and `command`.
    pub version_args: Vec<String>,
    pub command: String,
    /// [`formal::approval`] of the three, and whether the user allowed it.
    pub approval: String,
    pub allowed: bool,
}
impl FormalRow {
    /// "Proof" or "Examples": what kind of evidence this rule produces.
    pub fn kind(&self) -> &'static str {
        match self.method {
            Method::Proof => "Proof",
            Method::Examples => "Examples",
        }
    }
    /// The result in words, never blank.
    pub fn result(&self) -> String {
        match (&self.verdict, self.tool_available) {
            (Some(v), _) => v.label().to_string(),
            (None, Some(false)) => FormalVerdict::ToolUnavailable.label().to_string(),
            (None, _) => "Not run yet".into(),
        }
    }
    /// The rule is satisfied: a proof for a `proof` row; a proof or holding
    /// examples for the others.
    pub fn satisfied(&self) -> bool {
        if self.stale {
            return false;
        }
        match self.verdict {
            Some(FormalVerdict::Proved) => true,
            Some(FormalVerdict::ExamplesHold) => self.level != Level::Proof,
            _ => false,
        }
    }
    /// Why it blocks the close; `None` when satisfied.
    pub fn problem(&self) -> Option<String> {
        if self.satisfied() {
            return None;
        }
        let why = if self.stale {
            "the sources, inputs or command changed after the check; run it again".to_string()
        } else {
            match (&self.verdict, self.tool_available) {
                (Some(FormalVerdict::ExamplesHold), _) => {
                    "the examples hold, but a proof was required and examples are not a proof"
                        .to_string()
                }
                (Some(_), _) => self.explanation.clone(),
                (None, Some(false)) => format!(
                    "Tool not available: {} is not installed here, so nothing was proved",
                    self.tool
                ),
                (None, _) => "it has not been checked yet".into(),
            }
        };
        Some(format!(
            "Formal rule {} ({}): {why}",
            self.rule, self.requirement
        ))
    }
}

/// The reviewer's back-translation of one formal statement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Back {
    pub requirement: String,
    pub level: Level,
    pub statement: String,
    pub reading: Option<BackTranslation>,
    pub reviewer: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocCheck {
    pub id: &'static str,
    pub outcome: Option<Outcome>,
    pub summary: String,
    /// The result is for the documents as they were reconciled.
    pub current: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocsRow {
    pub required: bool,
    pub reconciled: Option<Docs>,
    pub waiver: Option<Waiver>,
    pub checks: Vec<DocCheck>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub requirements: usize,
    pub satisfied: usize,
    pub failing: usize,
    pub missing: usize,
    pub tickets: usize,
    pub verified: usize,
    pub formal: usize,
    pub formal_ok: usize,
    pub blockers: usize,
}

/// Everything the review and delivery view and the report show.
#[derive(Clone, Debug, PartialEq)]
pub struct Review {
    pub run: String,
    pub project: String,
    pub phase: Phase,
    pub cancelled: Option<String>,
    pub accepted: bool,
    pub delivered: bool,
    pub contract: Option<(String, u32)>,
    pub requirements: Vec<Requirement>,
    /// The approved contract recorded no traceability (a run from before it did).
    pub untraced: bool,
    pub changes: Vec<Change>,
    pub formal: Vec<FormalRow>,
    pub back: Vec<Back>,
    pub docs: DocsRow,
    pub findings: Vec<Finding>,
    pub integration: Option<String>,
    /// Integration applies and has no passing verdict for the changes as they are.
    pub integration_open: bool,
    /// Everything that keeps the run from closing, in the order to fix it.
    pub blockers: Vec<String>,
    pub publications: Vec<Publication>,
    pub counts: Counts,
    /// What needs the user's eyes: decisions, environment blocks, edits outside
    /// a ticket's scope, evidence of another version, checks that could not
    /// complete; the item that holds back the most first.
    pub attention: Vec<super::attention::Item>,
    /// Local measures of the run; `None` when they could not be read.
    pub metrics: Option<super::metrics::RunMetrics>,
    /// Checks the contract asks for that the project has no command for.
    pub missing: Vec<Missing>,
    pub standing: Standing,
    /// What changed outside the tickets' scopes; `None` when no state was
    /// kept before the work started, so nothing can be said about it.
    pub outside: Option<super::outside::Outside>,
}
impl Review {
    pub fn can_close(&self) -> bool {
        self.blockers.is_empty() && !self.accepted && self.cancelled.is_none()
    }
    /// What is missing, one line each, for the compact view.
    pub fn uncovered(&self) -> Vec<String> {
        self.requirements
            .iter()
            .filter_map(|r| r.covered.problem())
            .collect()
    }
    pub fn authorized(&self, action: &str) -> bool {
        self.publications.iter().any(|p| p.action == action)
    }
}

/// The actions that publish; each one needs the user's own authorization.
pub const PUBLISH_ACTIONS: [&str; 3] = ["commit", "push", "pull request"];

pub fn load(store: &Store, data_dir: &Path, run: &str) -> Result<Review, String> {
    load_with(store, data_dir, run, std::env::var_os("PATH").as_deref())
}

/// `path_var` is where formal tools are looked for (tests pass their own).
pub fn load_with(
    store: &Store,
    data_dir: &Path,
    run: &str,
    path_var: Option<&OsStr>,
) -> Result<Review, String> {
    let events = EventLog::load(store, run)?;
    if events.is_empty() {
        return Err(format!("Run {run} has no events."));
    }
    let state = State::replay(run, &events);
    let contracts = store::contracts(store, &state.request_id)?;
    let contract = contracts
        .iter()
        .rfind(|c| state.approved_hash.as_deref() == Some(c.hash()))
        .or(contracts.last());
    let approvals = store::approvals(store, &state.request_id)?;
    let resolved = flow::resolved(store, Path::new(&state.project))?;
    let engine = Engine::open(store, super::engine::Config::from_resolved(&resolved), run)?;
    let mut review = build(&engine, contract, &approvals, data_dir, path_var);
    review.metrics = super::metrics::load(store, data_dir, run, crate::time::now_ms()).ok();
    review.missing = super::commands::missing(&state, &resolved.test_commands);
    let allowed = store::project(store, Path::new(&state.project))?.formal_allowed;
    for row in &mut review.formal {
        row.allowed = allowed.contains(&row.approval);
    }
    let formal = if state.accepted_at.is_some() {
        Vec::new()
    } else {
        // `review.requirements` has the rules' results in it already.
        review
            .blockers
            .iter()
            .filter(|b| !engine.acceptance_problems().contains(b))
            .cloned()
            .collect()
    };
    review.standing = super::standing::of(
        &state,
        &review.missing,
        &formal,
        engine.config().docs_required,
    );
    review.outside = super::outside::compare(data_dir, &state);
    Ok(review)
}

fn build<L: EventLog>(
    engine: &Engine<L>,
    contract: Option<&Contract>,
    approvals: &super::contract::ApprovalLog,
    data_dir: &Path,
    path_var: Option<&OsStr>,
) -> Review {
    let state = engine.state();
    let project = Path::new(&state.project);
    let criteria = |ids: &[String]| -> Vec<Criterion> {
        let Some(contract) = contract else {
            return Vec::new();
        };
        ids.iter()
            .map(
                |id| match contract.body().spec.acceptance.iter().find(|a| &a.id == id) {
                    Some(a) => Criterion {
                        id: a.id.clone(),
                        kind: format!("{:?}", a.kind).to_lowercase(),
                        text: format!("Given {}, when {}, then {}", a.given, a.when, a.then),
                    },
                    None => Criterion {
                        id: id.clone(),
                        kind: String::new(),
                        text: "not in the contract".into(),
                    },
                },
            )
            .collect()
    };
    let requirements: Vec<Requirement> = state
        .requirement_coverage()
        .into_iter()
        .map(|covered| Requirement {
            criteria: criteria(&covered.acceptance),
            covered,
        })
        .collect();
    let changes: Vec<Change> = state
        .tickets
        .iter()
        .filter(|t| t.status != Status::Cancelled)
        .map(|t| {
            let verdict = t.verdict.as_ref();
            Change {
                ticket: t.id().into(),
                title: t.spec.title.clone(),
                column: t.status.column(),
                authors: t.authors.iter().cloned().collect(),
                verifier: verdict.map(|v| v.verifier.clone()),
                verdict_pass: verdict.map(|v| v.pass),
                current: verdict.is_some_and(|v| Some(&v.fingerprint) == t.fingerprint().as_ref()),
                independent: verdict.is_some_and(|v| {
                    !t.authors.iter().any(|a| {
                        a == &v.verifier
                            || super::ticket::session_of(a)
                                == super::ticket::session_of(&v.verifier)
                    })
                }),
                closed_by: t.closed_by.clone(),
                close_blocker: (t.status == Status::InReview)
                    .then(|| engine.close_gate(t.id()).err())
                    .flatten(),
            }
        })
        .collect();
    let formal = formal_rows(
        project,
        data_dir,
        &state.run,
        requirements.as_slice(),
        contract,
        &state.integration_fingerprint(),
        path_var,
    );
    let reviewer = approvals
        .records()
        .iter()
        .rfind(|a| {
            a.role == super::contract::ApprovalRole::Reviewer
                && contract.is_some_and(|c| a.contract_hash == c.hash())
                && a.decision == super::contract::Decision::Pass
        })
        .cloned();
    let back: Vec<Back> = contract
        .map(|c| {
            c.formal_rows()
                .into_iter()
                .map(|row| Back {
                    requirement: row.requirement.clone(),
                    level: row.level,
                    statement: row.statement.clone(),
                    reading: reviewer.as_ref().and_then(|a| {
                        a.back_translations
                            .iter()
                            .find(|b| b.requirement == row.requirement)
                            .cloned()
                    }),
                    reviewer: reviewer.as_ref().map(|a| a.identity.clone()),
                })
                .collect()
        })
        .unwrap_or_default();
    let docs_row = DocsRow {
        required: engine.config().docs_required,
        reconciled: state.docs.clone(),
        waiver: state.docs_waiver.clone(),
        checks: [(DOC_LINT, "Spec lint"), (DOC_LINKS, "Link check")]
            .into_iter()
            .map(|(id, _)| {
                let record = state.doc_checks.get(id);
                DocCheck {
                    id,
                    outcome: record.map(|r| r.outcome),
                    summary: record
                        .and_then(|r| r.summary.clone())
                        .unwrap_or_else(|| "not run".into()),
                    current: record.is_some_and(|r| {
                        state
                            .docs
                            .as_ref()
                            .is_some_and(|d| d.fingerprint == r.fingerprint)
                    }),
                }
            })
            .collect(),
    };
    let mut blockers = engine.acceptance_problems();
    if state.accepted_at.is_some() {
        blockers.clear();
    }
    if state.accepted_at.is_none() {
        blockers.extend(formal_problems(&formal, &requirements));
    }
    let requirements: Vec<Requirement> = requirements
        .into_iter()
        .map(|r| Requirement {
            covered: r
                .covered
                .with_rules(|id| formal.iter().any(|f| f.rule == id && f.satisfied())),
            ..r
        })
        .collect();
    let satisfied = requirements.iter().filter(|r| r.satisfied()).count();
    let counts = Counts {
        requirements: requirements.len(),
        satisfied,
        failing: requirements
            .iter()
            .filter(|r| r.covered.state == CoverState::Failed)
            .count(),
        missing: requirements
            .iter()
            .filter(|r| r.covered.state == CoverState::Pending)
            .count(),
        tickets: state.counted_tickets().count(),
        verified: changes.iter().filter(|c| c.verified()).count(),
        formal: formal.len(),
        formal_ok: formal.iter().filter(|f| f.satisfied()).count(),
        blockers: blockers.len(),
    };
    let integration = match (&state.integration, state.integration_applies()) {
        (Some(v), _) => Some(format!(
            "{} by {}{}",
            if v.pass { "PASS" } else { "FAIL" },
            v.verifier,
            if v.fingerprint == state.integration_fingerprint() {
                ""
            } else {
                " (stale)"
            }
        )),
        (None, true) => Some("required, not verified".into()),
        (None, false) => None,
    };
    let integration_open = state.integration_applies()
        && !state
            .integration
            .as_ref()
            .is_some_and(|v| v.pass && v.fingerprint == state.integration_fingerprint());
    Review {
        run: state.run.clone(),
        project: state.project.clone(),
        phase: state.phase.unwrap_or(Phase::Request),
        cancelled: state.cancelled.clone(),
        accepted: state.accepted_at.is_some(),
        delivered: state.phase == Some(Phase::Report) || state.phase == Some(Phase::Publication),
        contract: contract.map(|c| (c.hash().to_string(), c.version())),
        untraced: state.coverage.is_empty(),
        requirements,
        changes,
        formal,
        back,
        docs: docs_row,
        findings: state.findings.clone(),
        integration,
        integration_open,
        blockers,
        publications: state.publications.clone(),
        counts,
        attention: state.attention(),
        metrics: None,
        missing: Vec::new(),
        standing: Standing::default(),
        outside: None,
    }
}

/// Where the run stands, from what is stored. Looks for formal tools only
/// when the project has formal rules.
pub fn standing(
    store: &Store,
    state: &State,
    resolved: &Resolved,
    missing: &[Missing],
) -> Standing {
    let covered = state.requirement_coverage();
    let formal = store
        .data_dir()
        .filter(|_| !state.tickets.is_empty())
        .map(|data| {
            let requirements: Vec<Requirement> = covered
                .into_iter()
                .map(|covered| Requirement {
                    covered,
                    criteria: Vec::new(),
                })
                .collect();
            let contracts = store::contracts(store, &state.request_id).unwrap_or_default();
            let rows = formal_rows(
                Path::new(&state.project),
                data,
                &state.run,
                &requirements,
                contracts
                    .iter()
                    .rfind(|c| state.approved_hash.as_deref() == Some(c.hash())),
                &state.integration_fingerprint(),
                std::env::var_os("PATH").as_deref(),
            );
            formal_problems(&rows, &requirements)
        })
        .unwrap_or_default();
    let config = super::engine::Config::from_resolved(resolved);
    super::standing::of(state, missing, &formal, config.docs_required)
}

/// Why the formal rules hold the close back: each unsatisfied one, and the
/// ones the contract names and the project does not have.
fn formal_problems(rows: &[FormalRow], requirements: &[Requirement]) -> Vec<String> {
    rows.iter()
        .filter_map(FormalRow::problem)
        .chain(
            requirements
                .iter()
                .filter(|r| {
                    r.covered.waits_for_rules_only()
                        && !rows.iter().any(|f| f.requirement == r.id())
                })
                .filter_map(|r| r.covered.problem()),
        )
        .collect()
}

/// The user's own decision about a criterion no check proves: it is kept as
/// theirs, with their reason, and holds only for the work as it is now.
pub fn decide_criterion(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    criterion: &str,
    accept: bool,
    reason: &str,
    now: u64,
) -> Result<(), String> {
    let mut engine = flow::open(store, resolved, run)?;
    if !engine
        .state()
        .criteria_unproven()
        .iter()
        .any(|c| c == criterion)
    {
        return Err(format!("{criterion} does not wait for a decision."));
    }
    let outcome = if accept { Outcome::Pass } else { Outcome::Fail };
    engine.review_criterion(
        criterion,
        flow::USER,
        outcome,
        reason,
        Some("user's decision"),
        now,
    )
}

fn formal_rows(
    project: &Path,
    data_dir: &Path,
    run: &str,
    requirements: &[Requirement],
    contract: Option<&Contract>,
    work: &str,
    path_var: Option<&OsStr>,
) -> Vec<FormalRow> {
    let rules: Vec<FormalRule> = formal::load_rules(project).unwrap_or_default();
    let records = formal::load_records(data_dir, run).unwrap_or_default();
    rules
        .into_iter()
        // A rule counts for this run when the contract has the requirement it backs.
        .filter(|r| requirements.iter().any(|q| q.id() == r.requirement))
        .map(|rule| {
            let record: Option<&Record> = records.get(&rule.id);
            // The contract's level wins over the one the project file says.
            let level = contract
                .into_iter()
                .flat_map(|c| &c.body().spec.assurance)
                .filter(|a| a.requirement == rule.requirement)
                .map(|a| a.level)
                .max()
                .unwrap_or(rule.level);
            let approval = formal::approval(&rule.tool, &rule.version_args, &rule.command);
            let current = formal::fingerprint(project, &rule, work);
            let pin = rule.statement.as_ref().and_then(|s| {
                std::fs::read(project.join(s))
                    .ok()
                    .map(|b| super::sha256(&b))
            });
            FormalRow {
                tool_available: Some(formal::find_tool(&rule.tool, project, path_var).is_some()),
                tool_version: record.and_then(|r| r.tool_version.clone()),
                verdict: record.map(|r| r.verdict),
                explanation: record.map(|r| r.explanation.clone()).unwrap_or_default(),
                covers: record.map(|r| r.covers.clone()).unwrap_or_default(),
                examples: record.map_or((0, 0), |r| (r.examples_passed, r.examples_total)),
                evidence: record.and_then(|r| r.evidence.clone()),
                stale: record.is_some_and(|r| {
                    (r.statement_pin.is_some() && r.statement_pin != pin)
                        || current.is_none()
                        || r.fingerprint != current
                }),
                version_args: rule.version_args,
                command: rule.command,
                approval,
                allowed: false,
                rule: rule.id,
                requirement: rule.requirement,
                claim: rule.claim,
                assumptions: rule.assumptions,
                level,
                method: rule.method,
                tool: rule.tool,
            }
        })
        .collect()
}

// ----- acting ----------------------------------------------------------------

/// Closes the run: acceptance (step 14) and delivery (step 15). Fails with
/// every reason at once when a mandatory check is pending, an approval is for
/// an older version, a requirement has no passing check, a formal rule is not
/// proved, a blocking finding is open or the documents are not reconciled.
/// It records nothing about publishing.
pub fn close(
    store: &Store,
    resolved: &Resolved,
    data_dir: &Path,
    run: &str,
    now: u64,
) -> Result<(), String> {
    close_with(
        store,
        resolved,
        data_dir,
        run,
        std::env::var_os("PATH").as_deref(),
        now,
    )
}

pub fn close_with(
    store: &Store,
    resolved: &Resolved,
    data_dir: &Path,
    run: &str,
    path_var: Option<&OsStr>,
    now: u64,
) -> Result<(), String> {
    let review = load_with(store, data_dir, run, path_var)?;
    if review.accepted {
        return Err("The run is already closed.".into());
    }
    if let Some(reason) = &review.cancelled {
        return Err(format!("The run was cancelled: {reason}"));
    }
    if !review.blockers.is_empty() {
        return Err(review.blockers.join(" "));
    }
    let mut engine = flow::open(store, resolved, run)?;
    // Steps the run did not need to stop at are walked, never skipped past a gate.
    let mut guard = 0;
    while engine.state().phase != Some(Phase::Acceptance) {
        guard += 1;
        let from = engine.state().phase.ok_or("The run has not started.")?;
        let docs_step = engine.config().docs_required && engine.state().docs.is_some();
        let next = match from {
            Phase::Implementation => Phase::Checks,
            Phase::Checks => Phase::Verification,
            Phase::Verification if engine.state().integration_applies() => Phase::Integration,
            Phase::Verification | Phase::Integration if docs_step => Phase::Documentation,
            Phase::Documentation if docs_step => Phase::Relint,
            Phase::Verification | Phase::Integration | Phase::Documentation | Phase::Relint => {
                Phase::Acceptance
            }
            other => {
                return Err(format!(
                    "The run is at {} (step {}); it cannot be closed from there.",
                    other.label(),
                    other.step()
                ));
            }
        };
        engine.advance(next, now)?;
        if guard > 16 {
            return Err("The run could not be brought to acceptance.".into());
        }
    }
    engine.advance(Phase::Report, now)
}

/// Records `identity`'s verdict on the version a ticket has now. The core
/// refuses anyone who implemented the ticket; the verdict answers the request
/// for one. Used for the user's own review and for a verifier's report.
#[allow(clippy::too_many_arguments)]
pub fn verify_ticket(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    ticket: &str,
    identity: &str,
    pass: bool,
    notes: &str,
    now: u64,
) -> Result<(), String> {
    let mut engine = flow::open(store, resolved, run)?;
    let current = engine
        .state()
        .ticket(ticket)
        .ok_or_else(|| format!("Unknown ticket {ticket}."))?
        .fingerprint()
        .ok_or_else(|| format!("Ticket {ticket} has no submitted version to verify."))?;
    engine.record_verdict(ticket, identity, pass, &current, notes, now)
}

/// Records `identity`'s verdict on the tickets as they are now (step 11). The
/// core refuses anyone who implemented a ticket. The verdict is tied to the
/// changes it saw: a later change makes it stale.
pub fn verify_integration(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    identity: &str,
    pass: bool,
    notes: &str,
    now: u64,
) -> Result<(), String> {
    let mut engine = flow::open(store, resolved, run)?;
    if !engine.state().integration_applies() {
        return Err("Integration verification does not apply to this run.".into());
    }
    let fingerprint = engine.state().integration_fingerprint();
    let system = engine
        .state()
        .classification
        .as_ref()
        .is_some_and(|c| c.consequences().system_integration);
    if system {
        engine.record_system_integration(identity, pass, &fingerprint, notes, now)
    } else {
        engine.record_integration(identity, pass, &fingerprint, notes, now)
    }
}

/// Closes one ticket in review: the core gate decides, and says why not.
pub fn close_ticket(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    ticket: &str,
    now: u64,
) -> Result<(), String> {
    flow::open(store, resolved, run)?.close_ticket(ticket, now)
}

/// Records the user's authorization of one publishing action. It does not
/// run it: committing, pushing or opening a pull request is still done by the
/// user, and each action is authorized by itself.
pub fn authorize_publication(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    action: &str,
    identity: &str,
    now: u64,
) -> Result<(), String> {
    let mut engine = flow::open(store, resolved, run)?;
    if engine.state().accepted_at.is_none() {
        return Err("Close the run first; publishing is authorized after acceptance.".into());
    }
    engine.authorize_publication(action, identity, now)
}

/// Step 12: the Librarian reports `Docs reconciled: yes (<identity>)`, and
/// step 13 runs at once on those documents: the spec lint and the link check,
/// recorded as checks.
pub fn reconcile_docs(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    identity: &str,
    reported: &[String],
    now: u64,
) -> Result<docs::DocsCheck, String> {
    let mut engine = flow::open(store, resolved, run)?;
    let contract = approved_contract(store, &engine)?;
    let root = PathBuf::from(&engine.state().project);
    let files = docs::document_set(&contract, reported);
    let fingerprint = docs::fingerprint(&root, &files);
    engine.record_docs_reconciled(identity, &files, &fingerprint, now)?;
    let result = docs::relint(&root, &contract, &files);
    docs::record(&mut engine, &result, now)?;
    Ok(result)
}

/// Step 13 again, on the documents that were reconciled (they may have been
/// edited since). A different fingerprint is refused: reconcile again.
pub fn relint_docs(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    now: u64,
) -> Result<docs::DocsCheck, String> {
    let mut engine = flow::open(store, resolved, run)?;
    let contract = approved_contract(store, &engine)?;
    let reconciled = engine
        .state()
        .docs
        .clone()
        .ok_or("The documents have not been reconciled yet.")?;
    let root = PathBuf::from(&engine.state().project);
    let result = docs::relint(&root, &contract, &reconciled.files);
    docs::record(&mut engine, &result, now)?;
    Ok(result)
}

pub fn waive_docs(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    identity: &str,
    reason: &str,
    now: u64,
) -> Result<(), String> {
    flow::open(store, resolved, run)?.waive_docs(identity, reason, now)
}

#[allow(clippy::too_many_arguments)]
pub fn raise_finding(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    ticket: Option<&str>,
    text: &str,
    blocking: bool,
    by: &str,
    now: u64,
) -> Result<String, String> {
    flow::open(store, resolved, run)?.raise_finding(ticket, text, blocking, by, now)
}

pub fn resolve_finding(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    id: &str,
    by: &str,
    now: u64,
) -> Result<(), String> {
    flow::open(store, resolved, run)?.resolve_finding(id, by, now)
}

/// Allows the formal rule commands the user was shown, by their
/// [`formal::approval`] hashes, in this run's project.
pub fn allow_formal(store: &Store, run: &str, approvals: &[String]) -> Result<(), String> {
    let state = State::replay(run, &EventLog::load(store, run)?);
    if state.project.is_empty() {
        return Err(format!("Run {run} has no events."));
    }
    let project = PathBuf::from(&state.project);
    let mut settings = store::project(store, &project)?;
    for approval in approvals {
        if !settings.formal_allowed.contains(approval) {
            settings.formal_allowed.push(approval.clone());
        }
    }
    store::save_project(store, &project, &settings)
}

/// The formal checks of one run, read from the store so that they can run
/// without holding it.
pub struct FormalJob {
    run: String,
    project: PathBuf,
    rules: Vec<FormalRule>,
    work: String,
}

/// Every formal rule of the project that backs a requirement of the run's
/// contract. Fails when one of their commands is not allowed yet.
pub fn formal_job(store: &Store, data_dir: &Path, run: &str) -> Result<FormalJob, String> {
    let review = load(store, data_dir, run)?;
    let project = PathBuf::from(&review.project);
    let allowed = store::project(store, &project)?.formal_allowed;
    let mut rules = formal::load_rules(&project)?;
    rules.retain(|r| review.requirements.iter().any(|q| q.id() == r.requirement));
    if let Some(rule) = rules
        .iter()
        .find(|r| !allowed.contains(&formal::approval(&r.tool, &r.version_args, &r.command)))
    {
        return Err(format!(
            "Rule {} runs `{}` only after you allow it; check its tool and command first.",
            rule.id, rule.command
        ));
    }
    let work = State::replay(run, &EventLog::load(store, run)?).integration_fingerprint();
    Ok(FormalJob {
        run: run.into(),
        project,
        rules,
        work,
    })
}

impl FormalJob {
    /// Runs the rules and stores their records. A rule whose tool is missing
    /// is recorded as "Tool not available"; nothing is assumed.
    pub fn run(
        &self,
        data_dir: &Path,
        timeout: Option<std::time::Duration>,
    ) -> Result<Vec<Record>, String> {
        let path_var = std::env::var_os("PATH");
        self.rules
            .iter()
            .map(|rule| {
                formal::check_for(
                    data_dir,
                    &self.run,
                    &self.project,
                    rule,
                    &self.work,
                    timeout,
                    path_var.as_deref(),
                )
            })
            .collect()
    }
}

/// [`formal_job`] and its run in one call.
pub fn check_formal(
    store: &Store,
    data_dir: &Path,
    run: &str,
    timeout: Option<std::time::Duration>,
) -> Result<Vec<Record>, String> {
    formal_job(store, data_dir, run)?.run(data_dir, timeout)
}

fn approved_contract(store: &Store, engine: &Engine<&Store>) -> Result<Contract, String> {
    let hash = engine
        .state()
        .approved_hash
        .clone()
        .ok_or("There is no approved contract.")?;
    store::contracts(store, &engine.state().request_id)?
        .into_iter()
        .rfind(|c| c.hash() == hash)
        .ok_or_else(|| "The approved contract is missing.".into())
}

/// The delivery report: the stored events, test runs and this review, in one
/// document. No model writes it.
pub fn report_text(store: &Store, data_dir: &Path, run: &str) -> Result<String, String> {
    let review = load(store, data_dir, run)?;
    report_of(store, data_dir, run, &review)
}

/// The report for a review that was just read.
pub fn report_of(
    store: &Store,
    data_dir: &Path,
    run: &str,
    review: &Review,
) -> Result<String, String> {
    let state = State::replay(run, &EventLog::load(store, run)?);
    let registry = checks::load_registry(data_dir, run)?;
    Ok(report::render_review(&state, &registry, review))
}
