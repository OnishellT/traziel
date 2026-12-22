//! The final review of a run: one independent chat judges the finished work
//! as a whole (step 11) and the criteria no check proves, from what was really
//! run and recorded. Its verdict goes through the same gates as any other;
//! what it finds wrong in a ticket sends that ticket back.
use super::contract::Contract;
use super::engine::{CheckLine, Intent, State};
use super::flow::{self, FindingDraft};
use super::log::EventLog;
use super::settings::Resolved;
use super::ticket::{Outcome, Status};
use super::{outside, store};
use crate::store::Store;
use serde::Deserialize;

pub const AUDIT_TAG: &str = "traziel_workflow_audit";

/// The identity the final review signs with.
pub fn auditor(session: i64) -> String {
    format!("audit:{session}")
}

/// The evidence of a review: the chat that did it, which can be opened.
pub fn chat_evidence(session: i64) -> String {
    format!("chat:{session}")
}
/// The chat a piece of evidence names, if it is one.
pub fn evidence_chat(evidence: &str) -> Option<i64> {
    evidence.strip_prefix("chat:")?.parse().ok()
}

/// What a reviewer says about one criterion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CriterionDraft {
    pub id: String,
    /// PASS, FAIL or BLOCKED (it cannot be told from what there is).
    pub outcome: Outcome,
    pub evidence: String,
}

#[derive(Deserialize)]
pub(super) struct WireCriterion {
    id: String,
    result: String,
    #[serde(default)]
    evidence: String,
}

pub(super) fn criteria(wire: Vec<WireCriterion>) -> Result<Vec<CriterionDraft>, String> {
    if wire.len() > 200 {
        return Err("The review lists too many criteria.".into());
    }
    wire.into_iter()
        .map(|c| {
            let outcome = match c.result.trim().to_ascii_uppercase().as_str() {
                "PASS" => Outcome::Pass,
                "FAIL" => Outcome::Fail,
                "UNSURE" | "BLOCKED" => Outcome::Blocked,
                other => {
                    return Err(format!(
                        "A criterion is PASS, FAIL or UNSURE, not `{other}`."
                    ))
                }
            };
            let evidence = c.evidence.trim().to_string();
            if evidence.is_empty() {
                return Err(format!(
                    "{} needs its evidence: what you looked at and what it showed.",
                    c.id
                ));
            }
            Ok(CriterionDraft {
                id: c.id.trim().into(),
                outcome,
                evidence,
            })
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditDraft {
    pub fingerprint: String,
    pub pass: bool,
    pub report: String,
    pub criteria: Vec<CriterionDraft>,
    /// `(ticket, finding)`; the ticket when the reviewer named one.
    pub findings: Vec<(Option<String>, FindingDraft)>,
}

pub fn parse(raw: &str) -> Result<AuditDraft, String> {
    #[derive(Deserialize)]
    struct Wire {
        fingerprint: String,
        integration: String,
        #[serde(default)]
        report: String,
        #[serde(default)]
        criteria: Vec<WireCriterion>,
        #[serde(default)]
        findings: Vec<Finding>,
    }
    #[derive(Deserialize)]
    struct Finding {
        #[serde(default)]
        ticket: Option<String>,
        text: String,
    }
    let wire: Wire = serde_json::from_str(flow::block(raw, AUDIT_TAG)?)
        .map_err(|e| format!("Invalid final review: {e}"))?;
    let pass = match wire.integration.trim().to_ascii_uppercase().as_str() {
        "PASS" => true,
        "FAIL" => false,
        other => return Err(format!("Integration is PASS or FAIL, not `{other}`.")),
    };
    if wire.report.trim().is_empty() {
        return Err("The final review needs its report.".into());
    }
    if wire.findings.len() > 20 || wire.findings.iter().any(|f| f.text.trim().is_empty()) {
        return Err("List at most 20 findings, each with its text.".into());
    }
    Ok(AuditDraft {
        fingerprint: wire.fingerprint.trim().into(),
        pass,
        report: wire.report.trim().into(),
        criteria: criteria(wire.criteria)?,
        findings: wire
            .findings
            .into_iter()
            .map(|f| {
                (
                    f.ticket
                        .map(|t| t.trim().to_string())
                        .filter(|t| !t.is_empty()),
                    FindingDraft {
                        text: f.text.trim().into(),
                        blocking: true,
                    },
                )
            })
            .collect(),
    })
}

const AUDIT: &str = r#"You are the final reviewer of Traziel's engineering workflow. You implemented nothing of this. Do not edit any file of the project; read it and run read-only commands. If you need to run something that writes, do it on a copy in a temporary folder.
Judge the finished work as a whole: that the tickets work together, that nothing one of them did undid another, and each criterion listed below that no automatic check proves. Use only what is recorded here and what you check yourself: a check that is not listed did not run, and an implementer's report is a claim, not evidence. Never infer that something passed.
For a criterion, say PASS or FAIL with what you looked at and what it showed. Say UNSURE when what there is does not settle it; the user then decides.
Reply with a short summary (at most 10 lines) and then exactly one block, copying the fingerprint exactly:
<traziel_workflow_audit>{"fingerprint":"FINGERPRINT","integration":"PASS","report":"what you checked","criteria":[{"id":"AC1","result":"PASS","evidence":"what you looked at and what it showed"}],"findings":[{"ticket":"task-1","text":"what is wrong and where"}]}</traziel_workflow_audit>
integration is PASS only when the tickets work together; a FAIL lists what is wrong and the ticket that has to fix it. Never write anything after the block."#;

/// One check result in a line: what a reviewer may rely on.
pub(super) fn result_line(line: &CheckLine) -> String {
    let outcome = line.outcome.map_or("did not run", |o| o.label());
    let mut out = format!("- {} on {}: {outcome}", line.check, line.ticket);
    if let Some(summary) = line.summary.as_deref().filter(|s| !s.trim().is_empty()) {
        out += &format!(" ({})", super::context::bounded(summary, 2, 240));
    }
    if let Some(evidence) = &line.evidence {
        out += &format!(", evidence: {evidence}");
    }
    out
}

/// `id: Given …, when …, then …` for each criterion (or requirement) id.
pub(super) fn criteria_text(contract: &Contract, state: &State, ids: &[String]) -> String {
    ids.iter()
        .map(|id| {
            let spec = &contract.body().spec;
            let text = spec
                .acceptance
                .iter()
                .find(|a| &a.id == id)
                .map(|a| format!("Given {}, when {}, then {}", a.given, a.when, a.then))
                .or_else(|| {
                    let row = state.coverage.iter().find(|c| &c.requirement == id)?;
                    Some(row.text.clone())
                })
                .unwrap_or_default();
            let hows: Vec<&str> = state
                .coverage
                .iter()
                .filter(|c| &c.requirement == id || c.acceptance.contains(id))
                .flat_map(|c| &c.checks)
                .filter(|t| state.proof_of(t) == super::proof::Proof::Manual)
                .map(String::as_str)
                .collect();
            let how = if hows.is_empty() {
                String::new()
            } else {
                format!("\n  The contract asks to: {}", hows.join("; "))
            };
            format!("- {id}: {text}{how}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn prompt(store: &Store, run: &str, fingerprint: &str) -> Result<String, String> {
    let state = State::replay(run, &EventLog::load(store, run)?);
    let contract = store::contracts(store, &state.request_id)?
        .into_iter()
        .rfind(|c| state.approved_hash.as_deref() == Some(c.hash()))
        .ok_or("The approved contract is missing.")?;
    let mut out = format!(
        "{}\n\nFingerprint: {fingerprint}\nProject: {}\nContract {} v{} ({})\nRequest (verbatim):\n{}\n\nRequirements:\n",
        AUDIT.replace("FINGERPRINT", fingerprint),
        state.project,
        contract.request_id(),
        contract.version(),
        contract.hash(),
        contract.request_text()
    );
    for c in &state.coverage {
        out += &format!("- {}: {}\n", c.requirement, c.text);
    }
    let review = state.criteria_unproven();
    out += &if review.is_empty() {
        "\nEvery criterion is proven by a check; review none of them.\n".to_string()
    } else {
        format!(
            "\nCriteria to review (answer every one in \"criteria\"):\n{}\n",
            criteria_text(&contract, &state, &review)
        )
    };
    let mut lines: Vec<String> = Vec::new();
    for c in state.requirement_coverage() {
        for line in c.lines.iter().map(result_line) {
            if !lines.contains(&line) {
                lines.push(line);
            }
        }
    }
    out += &if lines.is_empty() {
        "\nThe app ran no automatic check for this work.\n".to_string()
    } else {
        format!("\nChecks the app ran:\n{}\n", lines.join("\n"))
    };
    out += "\nTickets:\n";
    for t in state.tickets.iter().filter(|t| t.status == Status::Done) {
        out += &format!(
            "- {}: {} (scope: {}; verified by {})\n",
            t.id(),
            t.spec.title,
            t.spec.scope.join(", "),
            t.closed_by.as_deref().unwrap_or("nobody")
        );
        if let Some(path) = t.handover.as_ref().and_then(|h| h.report.as_ref()) {
            out += &format!("  - implementer's report: {path}\n");
        }
    }
    if let Some(text) = outside_text(store, &state) {
        out += &format!("\n{text}\n");
    }
    Ok(out)
}

/// What changed outside the tickets' scopes, for a reviewer's prompt.
pub(super) fn outside_text(store: &Store, state: &State) -> Option<String> {
    Some(outside::compare(store.data_dir()?, state)?.describe())
}

/// What a final review led to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Audited {
    /// `None`: the work moved on, or this review was recorded before.
    pub pass: Option<bool>,
    /// Tickets sent back to be fixed.
    pub sent_back: Vec<String>,
    /// Criteria the reviewer could not settle: the user decides.
    pub unsure: Vec<String>,
}

/// Records the reply of a final review chat. Blocking store I/O.
pub fn record(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    session: i64,
    draft: &AuditDraft,
    now: u64,
) -> Result<Audited, String> {
    let mut engine = flow::open(store, resolved, run)?;
    let key = store::session_action(store, session)?
        .map(|(_, key)| key)
        .ok_or("This chat was not made by the workflow.")?;
    let Some(Intent::Audit { fingerprint, .. }) =
        engine.state().intents.get(&key).map(|r| r.intent.clone())
    else {
        return Err("This chat was not asked for the final review.".into());
    };
    let who = auditor(session);
    let state = engine.state();
    let done = |by: &str| by == who;
    if state.accepted_at.is_some()
        || state.integration_fingerprint() != fingerprint
        || state
            .integration
            .as_ref()
            .is_some_and(|v| done(&v.verifier))
        || state.reviews.values().any(|r| done(&r.by))
    {
        return Ok(Audited::default());
    }
    if draft.fingerprint != fingerprint {
        return Err(format!(
            "The review is for version {}, but the version under review is {fingerprint}.",
            draft.fingerprint
        ));
    }
    let asked = state.criteria_unproven();
    if let Some(id) = asked
        .iter()
        .find(|id| !draft.criteria.iter().any(|c| &&c.id == id))
    {
        return Err(format!("The review says nothing about {id}."));
    }
    if let Some(ticket) = draft
        .findings
        .iter()
        .filter_map(|(t, _)| t.as_ref())
        .find(|t| state.ticket(t).is_none())
    {
        return Err(format!("The review names {ticket}, which is not a ticket."));
    }
    let failed: Vec<&CriterionDraft> = draft
        .criteria
        .iter()
        .filter(|c| c.outcome == Outcome::Fail)
        .collect();
    if draft.pass && failed.is_empty() && !draft.findings.is_empty() {
        return Err("A review without a FAIL cannot list something to fix.".into());
    }
    if !draft.pass && draft.findings.is_empty() {
        return Err("A FAIL says what is wrong and which ticket has to fix it.".into());
    }
    let mut out = Audited {
        pass: Some(draft.pass && failed.is_empty()),
        ..Audited::default()
    };
    let applies = state.integration_applies();
    let chat = chat_evidence(session);
    for c in draft.criteria.iter().filter(|c| asked.contains(&c.id)) {
        engine.review_criterion(&c.id, &who, c.outcome, &c.evidence, Some(&chat), now)?;
        if c.outcome == Outcome::Blocked {
            out.unsure.push(c.id.clone());
        }
    }
    if applies {
        let system = engine
            .state()
            .classification
            .as_ref()
            .is_some_and(|c| c.consequences().system_integration);
        if system {
            engine.record_system_integration(&who, draft.pass, &fingerprint, &draft.report, now)?;
        } else {
            engine.record_integration(&who, draft.pass, &fingerprint, &draft.report, now)?;
        }
    }
    // One send-back per ticket, with everything found about it.
    let mut by_ticket: Vec<(String, Vec<String>)> = Vec::new();
    for (ticket, finding) in &draft.findings {
        match ticket {
            None => {
                engine.raise_finding(None, &finding.text, true, &who, now)?;
            }
            Some(id) => match by_ticket.iter_mut().find(|(t, _)| t == id) {
                Some((_, texts)) => texts.push(finding.text.clone()),
                None => by_ticket.push((id.clone(), vec![finding.text.clone()])),
            },
        }
    }
    for (id, texts) in by_ticket {
        engine.send_back(
            &id,
            &format!("final review {who}: {}", texts.join("; ")),
            now,
        )?;
        out.sent_back.push(id);
    }
    Ok(out)
}
