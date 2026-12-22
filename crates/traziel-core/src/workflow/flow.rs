//! The request-to-tickets flow as the app runs it (protocol steps 1 to 8),
//! without any UI: what a model is told, how its tagged blocks are read, and
//! the engine and store calls that record the outcome. Every function takes
//! the store and does plain blocking I/O, so callers run it off the UI thread.
//!
//! A model never decides anything here. It only proposes: questions, a
//! contract, a review verdict, a ticket plan. Each proposal is parsed the way
//! `orchestration::parse` reads a plan (a complete tagged JSON block, or an
//! error and a retry) and then checked by the core before it changes a run.
use super::audit::CriterionDraft;
use super::contract::{
    rules_diff, ApprovalRole, BackTranslation, Body, Contract, Decision, Decline, Request,
    Requirement, Rule, Status,
};
use super::engine::{Config, Engine, Intent, IntentState, Question};
use super::phase::Phase;
use super::settings::{resolve_all, Resolved, Role, RoleAssignment};
use super::spec::{self, Spec, Stage};
use super::store;
use super::template::{self, TemplateVersion};
use super::ticket::{Fingerprints, Handover, Outcome, TicketSpec};
use crate::orchestration::Plan;
use crate::store::Store;
use serde::Deserialize;
use std::path::Path;

pub const QUESTIONS_TAG: &str = "traziel_workflow_questions";
pub const CONTRACT_TAG: &str = "traziel_workflow_contract";
pub const REVIEW_TAG: &str = "traziel_workflow_review";
/// Step 10: the independent verifier's verdict on one ticket version.
pub const VERDICT_TAG: &str = "traziel_workflow_verdict";
/// Step 12: the Librarian's report on the reconciled documents.
pub const DOCS_TAG: &str = "traziel_workflow_docs";
/// The ticket plan keeps the orchestrator's own block.
pub const PLAN_TAG: &str = "traziel_orchestration";
/// Every internal tag this flow adds to a reply.
pub const TAGS: [&str; 6] = [
    QUESTIONS_TAG,
    CONTRACT_TAG,
    REVIEW_TAG,
    VERDICT_TAG,
    DOCS_TAG,
    super::audit::AUDIT_TAG,
];

/// How many corrected versions a failed review may trigger by itself.
pub const MAX_AUTO_REVISIONS: u32 = 3;
const MAX_BLOCK: usize = 256 * 1024;
const MAX_QUESTIONS: usize = 3;

/// The user's identity in approvals and answers.
pub const USER: &str = "user:local";
pub fn author(lead: i64) -> String {
    format!("design:{lead}")
}
pub fn reviewer(session: i64) -> String {
    format!("review:{session}")
}
/// The identity a verifier chat signs a verdict with.
pub fn verifier(session: i64) -> String {
    format!("verify:{session}")
}
/// The identity a Librarian chat signs `Docs reconciled` with.
pub fn librarian(session: i64) -> String {
    format!("librarian:{session}")
}

// ----- tagged blocks ---------------------------------------------------

pub(super) fn block<'a>(raw: &'a str, tag: &str) -> Result<&'a str, String> {
    let body = crate::legacy::tagged(raw, tag)
        .ok_or_else(|| format!("The reply did not include a complete <{tag}> block."))?;
    if body.len() > MAX_BLOCK {
        return Err("The block is too large.".into());
    }
    Ok(strip_fence(body.trim()))
}

/// A model may wrap the JSON in a code fence inside the block.
fn strip_fence(body: &str) -> &str {
    let Some(rest) = body.strip_prefix("```") else {
        return body;
    };
    let rest = rest.split_once('\n').map_or(rest, |(_, r)| r);
    rest.trim_end().strip_suffix("```").unwrap_or(rest).trim()
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct QuestionDraft {
    pub text: String,
    pub recommended: String,
}

/// `[{"text","recommended"}]` or `{"questions":[…]}`, one to three questions.
pub fn parse_questions(raw: &str) -> Result<Vec<QuestionDraft>, String> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Shape {
        List(Vec<QuestionDraft>),
        Wrapped { questions: Vec<QuestionDraft> },
    }
    let questions = match serde_json::from_str(block(raw, QUESTIONS_TAG)?)
        .map_err(|e| format!("Invalid questions: {e}"))?
    {
        Shape::List(q) | Shape::Wrapped { questions: q } => q,
    };
    if questions.is_empty() || questions.len() > MAX_QUESTIONS {
        return Err(format!("Ask one to {MAX_QUESTIONS} questions."));
    }
    for q in &questions {
        if q.text.trim().is_empty() || q.recommended.trim().is_empty() || q.text.len() > 600 {
            return Err("Each question needs its text and a recommended answer.".into());
        }
    }
    Ok(questions)
}

/// What the design role proposes: the contract's sections.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ContractDraft {
    pub will_do: Vec<String>,
    pub how_checked: Vec<String>,
    pub out_of_scope: Vec<String>,
    pub requirements: Vec<Requirement>,
    pub rules: Vec<Rule>,
    pub spec: Spec,
}
impl ContractDraft {
    pub fn body(&self) -> Body {
        Body {
            will_do: self.will_do.clone(),
            how_checked: self.how_checked.clone(),
            out_of_scope: self.out_of_scope.clone(),
            requirements: self.requirements.clone(),
            spec: self.spec.clone(),
        }
    }
}

pub fn parse_contract(raw: &str) -> Result<ContractDraft, String> {
    let draft: ContractDraft = serde_json::from_str(block(raw, CONTRACT_TAG)?)
        .map_err(|e| format!("Invalid contract: {e}"))?;
    if draft.will_do.iter().all(|s| s.trim().is_empty()) {
        return Err("The contract says nothing under what will be done.".into());
    }
    if draft.how_checked.iter().all(|s| s.trim().is_empty()) {
        return Err("The contract says nothing under how it will be checked.".into());
    }
    Ok(draft)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewDraft {
    pub hash: String,
    pub decision: Decision,
    pub report: String,
    /// The reviewer's reading of each `model` or `proof` statement.
    pub back_translations: Vec<BackTranslation>,
}

/// `{"hash","decision":"PASS"|"FAIL","report"}`; the hash is checked by the
/// caller against the version that was sent.
pub fn parse_review(raw: &str) -> Result<ReviewDraft, String> {
    #[derive(Deserialize)]
    struct Wire {
        hash: String,
        decision: String,
        #[serde(default)]
        report: String,
        #[serde(default)]
        back_translations: Vec<BackTranslation>,
    }
    let wire: Wire = serde_json::from_str(block(raw, REVIEW_TAG)?)
        .map_err(|e| format!("Invalid review: {e}"))?;
    let decision = match wire.decision.trim().to_ascii_uppercase().as_str() {
        "PASS" => Decision::Pass,
        "FAIL" => Decision::Fail,
        other => return Err(format!("A review decides PASS or FAIL, not `{other}`.")),
    };
    if decision == Decision::Fail && wire.report.trim().is_empty() {
        return Err("A FAIL review needs its report.".into());
    }
    Ok(ReviewDraft {
        hash: wire.hash.trim().into(),
        decision,
        report: wire.report.trim().into(),
        back_translations: wire.back_translations,
    })
}

/// One finding of a verifier's verdict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindingDraft {
    pub text: String,
    pub blocking: bool,
}

/// The verifier's verdict on one version of one ticket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerdictDraft {
    pub ticket: String,
    pub fingerprint: String,
    pub pass: bool,
    pub report: String,
    pub findings: Vec<FindingDraft>,
    /// Ids of earlier open findings the verifier confirmed fixed.
    pub resolved: Vec<String>,
    /// What it concluded about the criteria it was asked to review.
    pub criteria: Vec<CriterionDraft>,
}

const MAX_FINDINGS: usize = 20;

/// `{"ticket","fingerprint","verdict":"PASS"|"FAIL","report","findings":[{"text","blocking"}],"resolved":[]}`.
/// PASS cannot carry a blocking finding; FAIL needs a reason. The ticket and
/// version are checked by the caller against what the chat was asked about.
pub fn parse_verdict(raw: &str) -> Result<VerdictDraft, String> {
    #[derive(Deserialize)]
    struct Wire {
        ticket: String,
        fingerprint: String,
        verdict: String,
        #[serde(default)]
        report: String,
        #[serde(default)]
        findings: Vec<WireFinding>,
        #[serde(default)]
        resolved: Vec<String>,
        #[serde(default)]
        criteria: Vec<super::audit::WireCriterion>,
    }
    #[derive(Deserialize)]
    struct WireFinding {
        text: String,
        #[serde(default = "yes")]
        blocking: bool,
    }
    fn yes() -> bool {
        true
    }
    let wire: Wire = serde_json::from_str(block(raw, VERDICT_TAG)?)
        .map_err(|e| format!("Invalid verdict: {e}"))?;
    let verdict = wire.verdict.trim().to_ascii_uppercase();
    let (pass, blocked) = match verdict.as_str() {
        "PASS" => (true, false),
        "FAIL" => (false, false),
        // A check that could not run is not a pass.
        "BLOCKED" => (false, true),
        other => return Err(format!("A verdict is PASS or FAIL, not `{other}`.")),
    };
    if wire.ticket.trim().is_empty() || wire.fingerprint.trim().is_empty() {
        return Err("A verdict names its ticket and its version.".into());
    }
    if wire.findings.len() > MAX_FINDINGS {
        return Err(format!("A verdict lists at most {MAX_FINDINGS} findings."));
    }
    let criteria = super::audit::criteria(wire.criteria)?;
    let mut findings: Vec<FindingDraft> = wire
        .findings
        .into_iter()
        .map(|f| FindingDraft {
            text: f.text.trim().into(),
            blocking: f.blocking,
        })
        .collect();
    if findings.iter().any(|f| f.text.is_empty()) {
        return Err("A finding needs its text.".into());
    }
    if pass && findings.iter().any(|f| f.blocking) {
        return Err("A PASS verdict cannot have blocking findings.".into());
    }
    // A criterion that fails is work to redo, whatever the verdict says.
    let failed = criteria.iter().filter(|c| c.outcome == Outcome::Fail);
    findings.extend(failed.map(|c| FindingDraft {
        text: format!("{} does not hold: {}", c.id, c.evidence),
        blocking: true,
    }));
    let pass = pass && !findings.iter().any(|f| f.blocking);
    let mut report = wire.report.trim().to_string();
    if !pass && report.is_empty() && findings.is_empty() {
        return Err("A FAIL verdict needs its report or its findings.".into());
    }
    if blocked {
        report = format!("BLOCKED: {report}");
    }
    Ok(VerdictDraft {
        ticket: wire.ticket.trim().into(),
        fingerprint: wire.fingerprint.trim().into(),
        pass,
        report,
        findings,
        resolved: wire.resolved,
        criteria,
    })
}

/// The Librarian's report: reconciled, or a decision it cannot make.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocsDraft {
    pub reconciled: bool,
    /// Project-relative paths of the documents it checked or changed.
    pub files: Vec<String>,
    pub report: String,
}

/// `{"status":"RECONCILED"|"NEEDS-DECISION","files":[],"report"}`.
pub fn parse_docs(raw: &str) -> Result<DocsDraft, String> {
    #[derive(Deserialize)]
    struct Wire {
        status: String,
        #[serde(default)]
        files: Vec<String>,
        #[serde(default)]
        report: String,
    }
    let wire: Wire = serde_json::from_str(block(raw, DOCS_TAG)?)
        .map_err(|e| format!("Invalid documents report: {e}"))?;
    let reconciled = match wire
        .status
        .trim()
        .to_ascii_uppercase()
        .replace('_', "-")
        .as_str()
    {
        "RECONCILED" => true,
        "NEEDS-DECISION" => false,
        other => {
            return Err(format!(
                "The status is RECONCILED or NEEDS-DECISION, not `{other}`."
            ));
        }
    };
    if !reconciled && wire.report.trim().is_empty() {
        return Err("NEEDS-DECISION says what has to be decided.".into());
    }
    if wire.files.len() > 200 {
        return Err("The report lists too many documents.".into());
    }
    Ok(DocsDraft {
        reconciled,
        files: wire.files,
        report: wire.report.trim().into(),
    })
}

/// The contract requirement ids each task id covers.
pub type Covers = Vec<(String, Vec<String>)>;

/// The ticket plan in the orchestrator's format, plus the contract
/// requirements each task covers (optional `requirements` per task).
pub fn parse_plan(raw: &str) -> Result<(Plan, Covers), String> {
    let plan = crate::orchestration::parse(raw)?;
    #[derive(Deserialize)]
    struct Tasks {
        tasks: Vec<Task>,
    }
    #[derive(Deserialize)]
    struct Task {
        id: String,
        #[serde(default)]
        requirements: Vec<String>,
    }
    let body = crate::legacy::tagged(raw, PLAN_TAG).unwrap_or_default();
    let covers = serde_json::from_str::<Tasks>(strip_fence(body.trim()))
        .map(|t| {
            t.tasks
                .into_iter()
                .map(|t| (t.id, t.requirements))
                .collect()
        })
        .unwrap_or_default();
    Ok((plan, covers))
}

// ----- what the models are told ----------------------------------------

const DESIGN: &str = r#"You are the design role of Traziel's engineering workflow. Work from the user's request, quoted verbatim below. You may inspect the project with read-only tools; do not edit files.
First decide whether the request is really ambiguous: ask only what you cannot decide and an answer would change what is built. To ask, end your reply with one block (at most 3 questions, each with the answer you recommend):
<traziel_workflow_questions>[{"text":"question","recommended":"your recommended answer"}]</traziel_workflow_questions>
Otherwise write the contract: a short plain-language explanation, then one block:
<traziel_workflow_contract>{"will_do":["..."],"how_checked":["..."],"out_of_scope":["..."],"requirements":[{"id":"R1","text":"...","source":"user"}],"rules":[{"id":"RULE1","text":"..."}],"spec":{"classification":{"complexity":"low","risk":"low","profile":"SMALL","complexity_reason":"...","risk_reason":"..."},"acceptance":[{"id":"AC1","requirements":["R1"],"kind":"positive","given":"...","when":"...","then":"..."}],"traceability":[{"requirement":"R1","acceptance":["AC1"],"checks":["what proves it"]}],"assumptions":[]}}</traziel_workflow_contract>
Rules: requirement ids R1, R2…; acceptance ids AC1…; each requirement source is user, convention, standard or decision; every requirement is traced to at least one acceptance criterion and one check; at least one positive and one negative or boundary criterion. Each entry of "checks" is one of: the id of a project check listed below; "run: <one command line>" for an automatic check the project does not have yet (the user is asked to allow it before it runs); or "manual: <what an independent reviewer looks at>" for what no command can prove. Do not put an explanation after a command, prefer an automatic check for behaviour, and remember that a build or a lint alone proves no behaviour. When the work is a responsive interface, check it also at widths between a phone and a desktop. Complexity and risk are low, medium or high; the profile follows complexity (low SMALL, medium MEDIUM, high LARGE). will_do, how_checked and out_of_scope are short lines a non-technical reader understands. Never weaken a requirement to make it pass. Never write anything after the block."#;

const REVIEW: &str = r#"You are the independent reviewer of Traziel's engineering workflow. You did not write this contract. Do not edit any file; inspect the project read-only if you need to.
Review exactly the contract version below (its hash is given). Check that it is faithful to the request, nothing is invented or weakened, each requirement is testable, the acceptance criteria are concrete and include a negative or boundary case, out of scope is explicit, the traceability is complete and the profile fits.
Reply with a short summary and then exactly one block, with the hash copied exactly:
<traziel_workflow_review>{"hash":"HASH","decision":"PASS","report":"what you checked, or the findings"}</traziel_workflow_review>
decision is PASS or FAIL; a FAIL report lists every finding the author must fix.
If the contract lists formal statements under "Formal statements to back-translate", first write, for each one and BEFORE reading the requirement's prose, what the statement says in plain language, then compare it with the prose. Add them to the block as "back_translations":[{"requirement":"I1","restatement":"your plain-language reading","matches":true}]. A reading that differs in meaning from the prose is a FAIL finding (matches false)."#;

/// What the design chat is told for one turn. Everything but the request is
/// optional: what the user answered, what the reviewer or the user asked to
/// change, and the version being corrected.
#[derive(Clone, Debug, Default)]
pub struct DesignContext<'a> {
    pub request: &'a str,
    pub project: &'a str,
    /// `(question, answer)` as written by the user.
    pub answers: Vec<(String, String)>,
    pub previous: Option<&'a Contract>,
    /// The reviewer's findings or the user's change request.
    pub feedback: Option<(&'static str, String)>,
    /// Why the last reply could not be used.
    pub error: Option<String>,
    pub test_commands: Vec<String>,
    pub references: Vec<String>,
    pub template: Option<&'a TemplateVersion>,
}

pub fn design_prompt(ctx: &DesignContext) -> String {
    let mut out = format!("{DESIGN}\n\nProject: {}\n", ctx.project);
    if !ctx.test_commands.is_empty() {
        out += &format!(
            "Project checks (id: command): {}\n",
            ctx.test_commands.join(", ")
        );
    }
    if !ctx.references.is_empty() {
        out += &format!(
            "Reuse these project documents by path, never copy them: {}\n",
            ctx.references.join(", ")
        );
    }
    if let Some(template) = ctx.template {
        out += &format!(
            "The user's template for the contract summary ({} v{}) shows which sections matter:\n{}\n",
            template.id, template.version, template.body
        );
    }
    out += &format!("\nUser request (verbatim):\n{}\n", ctx.request);
    if !ctx.answers.is_empty() {
        out += "\nThe user's answers (verbatim):\n";
        for (q, a) in &ctx.answers {
            out += &format!("- {q}\n  Answer: {a}\n");
        }
        out += "Do not ask these again.\n";
    }
    if let Some(previous) = ctx.previous {
        out += &format!(
            "\nThe current contract version {} (hash {}):\n{}\n",
            previous.version(),
            previous.hash(),
            contract_json(previous)
        );
    }
    if let Some((who, text)) = &ctx.feedback {
        out += &format!(
            "\n{who}:\n{text}\nWrite the corrected contract as a new block; change only what this requires.\n"
        );
    }
    if let Some(error) = &ctx.error {
        out += &format!(
            "\nYour previous reply could not be used: {error}\nReply again with the block.\n"
        );
    }
    out
}

/// The reviewer's whole task: the request and the exact version to review.
pub fn review_prompt(contract: &Contract) -> String {
    let formal: String = contract
        .formal_rows()
        .iter()
        .map(|a| format!("- {} ({:?}): {}\n", a.requirement, a.level, a.statement))
        .collect();
    let formal = if formal.is_empty() {
        String::new()
    } else {
        format!("\n\nFormal statements to back-translate (read these first):\n{formal}")
    };
    format!(
        "{}{}\n\nContract hash: {}\nVersion: {}\nRequest (verbatim):\n{}\n\nContract:\n{}\n",
        REVIEW.replace("HASH", contract.hash()),
        formal,
        contract.hash(),
        contract.version(),
        contract.request_text(),
        contract_json(contract)
    )
}

/// The ticket plan of an approved contract, asked of the design role.
pub fn plan_prompt(contract: &Contract, tickets_for: &str) -> String {
    format!(
        "{}\n\nThe user approved this contract (hash {}). Plan {tickets_for} that deliver it. For each task you may add \"requirements\":[\"R1\"], the contract requirement ids it finishes: the app runs a requirement's checks when the last task that lists it ends, so list it only where it can really be checked. The contract already has the checks; do not add verification tasks.\n\nRequest (verbatim):\n{}\n\nContract:\n{}\n",
        crate::orchestration::INSTRUCTIONS,
        contract.hash(),
        contract.request_text(),
        contract_json(contract)
    )
}

fn contract_json(contract: &Contract) -> String {
    #[derive(serde::Serialize)]
    struct View<'a> {
        #[serde(flatten)]
        body: &'a Body,
        rules: &'a [Rule],
    }
    serde_json::to_string_pretty(&View {
        body: contract.body(),
        rules: contract.rules(),
    })
    .unwrap_or_default()
}

// ----- who writes the design turns ------------------------------------------

/// The role of the next design turn: the first turn of a request clarifies
/// (it may ask or propose); once questions were asked or a version exists the
/// turn designs.
pub fn design_role(snapshot: Option<&Snapshot>) -> Role {
    match snapshot {
        Some(s) if s.contract.is_some() || !s.questions.is_empty() => Role::Design,
        _ => Role::Clarify,
    }
}

/// Harness and model the effective settings give `role`. With no value (the
/// role is off or unset) the defaults apply: Claude Code and the model the
/// user already uses there.
pub fn role_assignment(resolved: &Resolved, role: Role) -> RoleAssignment {
    resolved.role(role).value.clone().unwrap_or_default()
}

/// Whether the lead chat itself can take a turn for `role`: same harness, and
/// either no model of its own or the one the lead already runs. Otherwise the
/// turn has a chat of its own.
pub fn runs_in_lead(
    assignment: &RoleAssignment,
    lead_harness: &str,
    lead_model: Option<&str>,
) -> bool {
    assignment.harness == lead_harness
        && assignment
            .model
            .as_deref()
            .is_none_or(|model| Some(model) == lead_model)
}

// ----- the run -----------------------------------------------------------

pub fn resolved(store: &Store, project: &Path) -> Result<Resolved, String> {
    Ok(resolve_all(
        &store::global(store)?,
        Some(&store::project(store, project)?),
    ))
}

pub(super) fn open<'a>(
    store: &'a Store,
    resolved: &Resolved,
    run: &str,
) -> Result<Engine<&'a Store>, String> {
    Engine::open(store, Config::from_resolved(resolved), run)
}

/// Whether sending in `project` starts the workflow.
pub fn enabled(store: &Store, project: &Path) -> bool {
    resolved(store, project).is_ok_and(|r| r.is_enabled())
}

/// Step 1: the request is stored as written and the lead chat bound to the run.
pub fn start(
    store: &Store,
    lead: i64,
    project: &str,
    text: &str,
    resolved: &Resolved,
    now: u64,
) -> Result<String, String> {
    let request = Request::new(project, text, now);
    store::save_request(store, &request)?;
    Engine::start(
        store,
        Config::from_resolved(resolved),
        request.id(),
        request.id(),
        project,
        now,
    )?;
    store::bind_lead(store, lead, request.id())?;
    Ok(request.id().into())
}

/// Step 2: the clarifying questions. Ids are assigned here, so a model that
/// reuses `q1` in a later round cannot collide.
pub fn ask(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    lead: i64,
    drafts: &[QuestionDraft],
    now: u64,
) -> Result<(), String> {
    let mut engine = open(store, resolved, run)?;
    if engine.state().phase == Some(Phase::Request) {
        engine.advance(Phase::Discovery, now)?;
    }
    let first = engine.state().questions.len();
    for (i, q) in drafts.iter().enumerate() {
        engine.ask(
            &format!("q{}", first + i + 1),
            &q.text,
            &q.recommended,
            &author(lead),
            now,
        )?;
    }
    Ok(())
}

/// The user's answer, stored as written.
pub fn answer(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    question: &str,
    text: &str,
    now: u64,
) -> Result<(), String> {
    open(store, resolved, run)?.answer(question, text, USER, now)
}

/// Step 3: the proposed contract becomes the next stored version (a revision
/// when one exists) once it passes the draft lint, and goes to review.
/// Returns the stored contract and the review to start, if one is new.
pub fn propose(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    lead: i64,
    draft: &ContractDraft,
    now: u64,
) -> Result<(Contract, Option<Intent>), String> {
    let mut engine = open(store, resolved, run)?;
    let request = store::request(store, &engine.state().request_id)?
        .ok_or("The request of this run is missing.")?;
    let previous = store::contracts(store, request.id())?.pop();
    let contract = match &previous {
        Some(previous) => {
            previous.revise(&author(lead), draft.body(), draft.rules.clone(), None, now)?
        }
        None => Contract::draft(
            &request,
            &author(lead),
            draft.body(),
            draft.rules.clone(),
            &template_of(store, resolved)?,
            now,
        )?,
    };
    let problems = spec::lint(&contract, Stage::Draft);
    if !problems.is_empty() {
        return Err(format!(
            "The spec does not pass its checks: {}.",
            problems.join("; ")
        ));
    }
    match engine.state().phase {
        Some(Phase::Request | Phase::Discovery) => engine.advance(Phase::Spec, now)?,
        Some(Phase::SpecReview | Phase::Approval) => engine.advance(Phase::Spec, now)?,
        Some(Phase::Spec) => {}
        _ => return Err("The contract was already approved.".into()),
    }
    store::save_contract(store, &contract)?;
    engine.advance(Phase::SpecReview, now)?;
    let intent = engine.request_review(&contract, now)?;
    Ok((contract, intent))
}

fn template_of(store: &Store, resolved: &Resolved) -> Result<TemplateVersion, String> {
    let id = resolved
        .template
        .value
        .clone()
        .unwrap_or_else(|| template::BUILTIN_ID.into());
    Ok(store::templates(store)?
        .latest(&id)
        .unwrap_or_else(template::builtin))
}

/// Step 4: the independent reviewer's verdict on one exact version.
pub fn review(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    reviewer_session: i64,
    verdict: &ReviewDraft,
    now: u64,
) -> Result<Decision, String> {
    let mut engine = open(store, resolved, run)?;
    let latest = latest_contract(store, &engine)?;
    if verdict.hash != latest.hash() {
        return Err(format!(
            "The review is for {}, but the version under review is {}.",
            verdict.hash,
            latest.hash()
        ));
    }
    let log = store::record_review(
        store,
        &latest,
        &reviewer(reviewer_session),
        verdict.decision,
        &verdict.report,
        &verdict.back_translations,
        now,
    )?;
    match verdict.decision {
        Decision::Fail => engine.reject_contract(&latest, &log, now)?,
        Decision::Pass if engine.state().phase == Some(Phase::SpecReview) => {
            engine.advance(Phase::Approval, now)?
        }
        Decision::Pass => {}
    }
    Ok(verdict.decision)
}

pub(super) fn latest_contract(store: &Store, engine: &Engine<&Store>) -> Result<Contract, String> {
    store::contracts(store, &engine.state().request_id)?
        .pop()
        .ok_or_else(|| "There is no contract yet.".into())
}

/// Step 5: the user approves the version they saw. A version that is no
/// longer the current one, or one the reviewer has not passed, is refused; so
/// is the author. Returns the planning intent once both approvals hold.
pub fn approve(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    hash: &str,
    identity: &str,
    now: u64,
) -> Result<Option<Intent>, String> {
    let mut engine = open(store, resolved, run)?;
    let latest = latest_contract(store, &engine)?;
    if latest.hash() != hash {
        return Err(
            "That version is no longer the current contract; review the new one before approving."
                .into(),
        );
    }
    if engine.state().phase != Some(Phase::Approval) {
        return Err("The independent reviewer has not passed this version yet.".into());
    }
    let log = store::record_approval(store, &latest, ApprovalRole::User, identity, now)?;
    engine.approve_contract(&latest, &log, now)?;
    engine.advance(Phase::Planning, now)?;
    engine.request_plan(now)
}

/// The user declines this version: their refusal (with the reason, if they
/// gave one) is recorded apart from the contract, and the run returns to the
/// spec for another version.
pub fn decline(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    hash: &str,
    identity: &str,
    reason: Option<&str>,
    now: u64,
) -> Result<(), String> {
    let mut engine = open(store, resolved, run)?;
    let latest = latest_contract(store, &engine)?;
    if latest.hash() != hash {
        return Err("That version is no longer the current contract.".into());
    }
    if !matches!(
        engine.state().phase,
        Some(Phase::SpecReview | Phase::Approval)
    ) {
        return Err("Only a contract waiting for approval can be declined.".into());
    }
    store::record_decline(store, &latest, identity, reason, now)?;
    engine.advance(Phase::Spec, now)
}

/// Step 6 and 7: the plan becomes tickets, validated by the engine, and the
/// first ready ones are requested for dispatch.
pub fn plan(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    plan: &Plan,
    covers: &[(String, Vec<String>)],
    now: u64,
) -> Result<Vec<Intent>, String> {
    let mut engine = open(store, resolved, run)?;
    if engine.state().phase != Some(Phase::Planning) {
        return Err("The run is not waiting for a plan.".into());
    }
    let contract = latest_contract(store, &engine)?;
    if engine.state().approved_hash.as_deref() != Some(contract.hash()) {
        return Err("The approved contract is not the latest version.".into());
    }
    let known: Vec<&str> = contract
        .body()
        .requirements
        .iter()
        .map(|r| r.id.as_str())
        .chain(contract.rules().iter().map(|r| r.id.as_str()))
        // Security, performance, maintainability and invariant rows of the
        // spec are covered by tickets too.
        .chain(
            super::spec::rows(&contract)
                .into_iter()
                .map(|(id, _, _)| id),
        )
        .collect();
    // The whole plan is judged before the first ticket: a refused plan leaves
    // nothing behind.
    crate::orchestration::validate(plan)?;
    let covered = |task: &str| -> Vec<String> {
        covers
            .iter()
            .find(|(id, _)| id == task)
            .map(|(_, r)| r.clone())
            .unwrap_or_default()
    };
    for task in &plan.tasks {
        if let Some(bad) = covered(&task.id)
            .iter()
            .find(|r| !known.contains(&r.as_str()))
        {
            return Err(format!(
                "Task {} covers {bad}, which the contract does not have.",
                task.id
            ));
        }
    }
    // A ticket can only depend on one that exists, so dependencies go first;
    // the validation above found no cycle.
    let mut order: Vec<&crate::orchestration::Task> = Vec::new();
    while order.len() < plan.tasks.len() {
        for task in &plan.tasks {
            let placed = |id: &String| order.iter().any(|t| &t.id == id);
            if !placed(&task.id) && task.depends_on.iter().all(placed) {
                order.push(task);
            }
        }
    }
    for task in order {
        let requirements = covered(&task.id);
        engine.create_ticket(
            TicketSpec {
                id: task.id.clone(),
                title: task.title.clone(),
                body: task.prompt.clone(),
                scope: task.files.clone(),
                depends_on: task.depends_on.clone(),
                requirements,
                // Given below, from the contract; the planner chooses none.
                checks: Vec::new(),
            },
            now,
        )?;
    }
    super::commands::assign(&mut engine, &resolved.test_commands, now)?;
    engine.advance(Phase::Tickets, now)?;
    // The plan arrived: the ask is answered (a planner chat completed it when
    // it was created; the lead's own turn completes it here).
    let asked = engine
        .state()
        .intents
        .iter()
        .find(|(_, r)| matches!(r.intent, Intent::Plan { .. }) && r.state == IntentState::Requested)
        .map(|(key, _)| key.clone());
    if let Some(key) = asked {
        engine.complete_intent(&key, None, now)?;
    }
    let intents = engine.schedule(now)?;
    if !intents.is_empty() {
        engine.advance(Phase::Implementation, now)?;
        if let Some(data) = store.data_dir() {
            super::outside::begin(data, run, Path::new(&engine.state().project));
        }
    }
    Ok(intents)
}

/// What a ticket's finished chat led to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Finished {
    /// Dispatches this makes ready.
    pub intents: Vec<Intent>,
    /// The version was handed in just now: its mandatory checks are next.
    pub submitted: bool,
}

/// What of a report goes into the run's events (and so into the context of
/// the next attempt): a short summary. A longer report is kept whole in a
/// file of the run, and the summary says where.
fn bounded_report(store: &Store, run: &str, ticket: &str, report: &str) -> String {
    if super::context::check_report(report).is_ok() {
        return report.trim().to_string();
    }
    let mut out = super::context::summarize(report);
    let saved = store
        .data_dir()
        .and_then(|data| super::context::keep_report(data, run, ticket, report));
    match saved {
        Some(path) => out.push_str(&format!("\n(full report: {})", path.display())),
        None => out.push_str("\n(the full report was not kept)"),
    }
    out
}

/// A ticket's chat ended: a clean end hands in the version, anything else
/// fails the attempt (retries and escalation follow the engine's rules).
/// Returns the dispatches this makes ready.
pub fn worker_finished(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    ticket: &str,
    success: bool,
    report: &str,
    now: u64,
) -> Result<Vec<Intent>, String> {
    worker_finished_with(store, resolved, run, ticket, success, report, now).map(|f| f.intents)
}

/// [`worker_finished`], also saying whether a version was handed in, so the
/// caller runs the ticket's mandatory checks (step 9) and nothing else.
pub fn worker_finished_with(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    ticket: &str,
    success: bool,
    report: &str,
    now: u64,
) -> Result<Finished, String> {
    worker_finished_touching(store, resolved, run, ticket, success, report, &[], now)
}

/// Who raises the finding of an edit outside the declared scope.
pub const SCOPE_GUARD: &str = "scope-guard";

/// [`worker_finished_with`], also given the files the chat edited (as the
/// transcript's edit tools name them). Any outside the ticket's declared
/// scope raises a blocking finding on the ticket, once per list of files, so
/// the hand-in is never silently clean; the user accepts or sends it back.
#[allow(clippy::too_many_arguments)]
pub fn worker_finished_touching(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    ticket: &str,
    success: bool,
    report: &str,
    touched: &[String],
    now: u64,
) -> Result<Finished, String> {
    let mut engine = open(store, resolved, run)?;
    if engine
        .state()
        .ticket(ticket)
        .is_none_or(|t| t.session.is_none() || t.status != super::ticket::Status::InProgress)
    {
        return Ok(Finished::default());
    }
    if success {
        // The project may have gained the commands its checks need.
        super::commands::assign(&mut engine, &resolved.test_commands, now)?;
        // The version is what is on disk in the ticket's scope now; when that
        // cannot be read, the report is all there is to tell versions apart.
        let spec = engine.state().ticket(ticket).map(|t| t.spec.clone());
        let project = std::path::PathBuf::from(&engine.state().project);
        let fingerprints = match spec
            .map(|spec| super::pipeline::fingerprint(&project, &spec, &resolved.test_commands))
        {
            Some(Ok(fingerprints)) => fingerprints,
            // Without a version no check or verdict can be bound to the work,
            // so it is not handed in.
            Some(Err(why)) => {
                if engine
                    .state()
                    .ticket(ticket)
                    .is_some_and(|t| t.escalation.is_none())
                {
                    let reason = format!("The finished work cannot be read: {why}.");
                    engine.escalate(ticket, &reason, now)?;
                }
                return Ok(Finished {
                    intents: engine.schedule(now)?,
                    submitted: false,
                });
            }
            None => Fingerprints::default(),
        };
        // What the tickets that depend on this one are told, and what a retry
        // compares against: a bounded summary, where the whole report is, and
        // the files of the scope.
        let handover = Handover {
            summary: super::context::summarize(report),
            report: store
                .data_dir()
                .and_then(|data| super::context::keep_report(data, run, ticket, report))
                .map(|p| p.display().to_string()),
            files: engine
                .state()
                .ticket(ticket)
                .map(|t| super::pipeline::scope_files(&project, &t.spec.scope))
                .unwrap_or_default(),
        };
        engine.submit_with(ticket, fingerprints, Some(handover), now)?;
        let outside = engine
            .state()
            .ticket(ticket)
            .map(|t| crate::orchestration::outside_scope(&project, &t.spec.scope, touched))
            .unwrap_or_default();
        if let Some(data) = store.data_dir() {
            super::outside::edited(data, run, &outside);
        }
        if !outside.is_empty() {
            let shown = outside
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            let more = outside.len().saturating_sub(5);
            let text = format!(
                "Edited outside the declared scope: {shown}{}.",
                if more > 0 {
                    format!(" (+{more} more)")
                } else {
                    String::new()
                }
            );
            let known = engine.state().findings.iter().any(|f| {
                f.ticket.as_deref() == Some(ticket) && f.text == text && f.resolved.is_none()
            });
            if !known {
                engine.raise_finding(Some(ticket), &text, true, SCOPE_GUARD, now)?;
            }
        }
    } else {
        engine.fail_attempt(ticket, &bounded_report(store, run, ticket, report), now)?;
    }
    Ok(Finished {
        intents: engine.schedule(now)?,
        submitted: success,
    })
}

/// `session` is the chat of the ticket's current attempt. An earlier attempt's
/// chat, read again after a restart or resumed by the user, never answers for it.
pub fn is_current_worker(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    ticket: &str,
    session: i64,
) -> Result<bool, String> {
    Ok(open(store, resolved, run)?
        .state()
        .ticket(ticket)
        .is_some_and(|t| {
            t.status == super::ticket::Status::InProgress
                && t.session.as_deref() == Some(session.to_string().as_str())
        }))
}

/// The ticket's chat waits (`Some(reason)`: out of quota, stopped) or works again (`None`).
/// The chat keeps the ticket: no attempt fails and no other chat is made, and
/// the wait does not count against its time. Repeating either changes nothing.
pub fn worker_waits(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    ticket: &str,
    session: i64,
    reason: Option<&str>,
    now: u64,
) -> Result<(), String> {
    if !is_current_worker(store, resolved, run, ticket, session)? {
        return Ok(());
    }
    let mut engine = open(store, resolved, run)?;
    let paused = engine
        .state()
        .ticket(ticket)
        .is_some_and(|t| t.paused.is_some());
    let intent = match reason {
        Some(reason) if !paused => engine.pause_because(ticket, Some(reason), now)?,
        None if paused => engine.resume(ticket, now)?,
        _ => return Ok(()),
    };
    // The chat itself already stopped or continued: nothing is left to run.
    engine.complete_intent(&intent.key(), None, now)?;
    Ok(())
}

/// After a restart: what the run still owes and which chats it already made.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Recovered {
    /// Intents whose chat does not exist: run them again under the same key.
    pub redo: Vec<Intent>,
    /// Every chat the run made, with what it was made for.
    pub chats: Vec<(Intent, i64)>,
    /// The chats nothing waits for any more (an earlier attempt, a replaced
    /// version, a closed run): never read or continued again.
    pub settled: Vec<i64>,
    /// The chats whose ticket was waiting for them ([`worker_waits`]).
    pub waiting: Vec<i64>,
    /// Tickets handed in whose version has no verifier yet: their mandatory
    /// checks were cut short, or ended just before the app did.
    pub check: Vec<String>,
}

pub fn recover(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    now: u64,
) -> Result<Recovered, String> {
    let mut engine = open(store, resolved, run)?;
    let mut redo = engine.recover(
        |key, _| {
            store::session_for(store, run, key)
                .ok()
                .flatten()
                .map(|s| s.to_string())
        },
        now,
    )?;
    // A review of a version that is no longer the current one is not worth a
    // chat: the next version has its own intent.
    if let Ok(current) = latest_contract(store, &engine) {
        let (stale, keep): (Vec<_>, Vec<_>) = redo
            .into_iter()
            .partition(|i| matches!(i, Intent::Review { hash, .. } if hash != current.hash()));
        for intent in stale {
            engine.fail_intent(
                &intent.key(),
                "the contract changed before its review started",
                now,
            )?;
        }
        redo = keep;
    }
    // A verifier for a version that is gone, or a Librarian after the
    // documents were settled, is not worth a chat either.
    let (stale, keep): (Vec<_>, Vec<_>) = redo.into_iter().partition(|i| match i {
        Intent::Verify {
            ticket,
            fingerprint,
            ..
        } => engine.state().ticket(ticket).is_none_or(|t| {
            t.status != super::ticket::Status::InReview
                || t.fingerprint().as_deref() != Some(fingerprint.as_str())
                || superseded(engine.state(), &i.key())
        }),
        Intent::Reconcile { .. } => engine.state().docs_settled(),
        Intent::Audit { fingerprint, .. } => {
            engine.state().integration_fingerprint() != *fingerprint
        }
        _ => false,
    });
    for intent in stale {
        engine.fail_intent(
            &intent.key(),
            "it was answered before the chat started",
            now,
        )?;
    }
    redo = keep;
    // A stop between a failing verdict and the failed attempt it means.
    let rejected: Vec<(String, String)> = engine
        .state()
        .tickets
        .iter()
        .filter(|t| t.status == super::ticket::Status::InReview && t.escalation.is_none())
        .filter_map(|t| {
            let verdict = t.verdict.as_ref()?;
            (!verdict.pass && t.fingerprint().as_deref() == Some(verdict.fingerprint.as_str()))
                .then(|| {
                    let error = format!(
                        "verifier {} rejected it: {}",
                        verdict.verifier, verdict.notes
                    );
                    (t.id().to_string(), error)
                })
        })
        .collect();
    if engine.state().cancelled.is_none() {
        for (ticket, error) in rejected {
            engine.fail_attempt(&ticket, &error, now)?;
        }
    }
    // Read the contract's checks with the project's commands: a run from
    // before they were related changes no ticket, only how it is read.
    if engine.state().cancelled.is_none()
        && engine.state().accepted_at.is_none()
        && !engine.state().tickets.is_empty()
    {
        super::commands::read_proofs(&mut engine, &resolved.test_commands, now)?;
    }
    // The app may have closed right after a ticket did, before what follows
    // was asked for.
    if engine.state().cancelled.is_none() && engine.state().accepted_at.is_none() {
        redo.extend(follow_up(&mut engine, now)?);
    }
    let chats: Vec<(Intent, i64)> = engine
        .state()
        .intents
        .values()
        .filter_map(|r| match &r.state {
            IntentState::Done { session: Some(s) } => {
                s.parse().ok().map(|id| (r.intent.clone(), id))
            }
            _ => None,
        })
        .collect();
    let state = engine.state();
    let contract = latest_contract(store, &engine).ok();
    let closed = state.cancelled.is_some() || state.accepted_at.is_some();
    let settled = chats
        .iter()
        .filter(|(intent, id)| {
            closed
                || match intent {
                    Intent::Dispatch { ticket, .. } => state.ticket(ticket).is_none_or(|t| {
                        t.status != super::ticket::Status::InProgress
                            || t.session.as_deref() != Some(id.to_string().as_str())
                    }),
                    Intent::Verify {
                        ticket,
                        fingerprint,
                        ..
                    } => state.ticket(ticket).is_none_or(|t| {
                        t.status != super::ticket::Status::InReview
                            || t.fingerprint().as_deref() != Some(fingerprint.as_str())
                            || superseded(state, &intent.key())
                    }),
                    Intent::Review { hash, .. } => {
                        contract.as_ref().is_some_and(|c| c.hash() != hash.as_str())
                    }
                    Intent::Plan { .. } => !state.tickets.is_empty(),
                    Intent::Reconcile { .. } => {
                        state.docs_settled()
                            || state
                                .intents
                                .get(&intent.key())
                                .is_some_and(|r| state.changed_since(r))
                    }
                    Intent::Audit {
                        fingerprint,
                        attempt,
                        ..
                    } => {
                        let newer = |i: &Intent| matches!(i, Intent::Audit { fingerprint: f, attempt: n, .. } if f == fingerprint && n > attempt);
                        state.integration_fingerprint() != *fingerprint
                            || state.intents.values().any(|r| newer(&r.intent))
                            || (!state.integration_missing()
                                && state.criteria_to_review().is_empty())
                    }
                    _ => false,
                }
        })
        .map(|(_, id)| *id)
        .collect();
    let waiting = engine
        .state()
        .tickets
        .iter()
        .filter(|t| t.paused.is_some())
        .filter_map(|t| t.session.as_ref()?.parse().ok())
        .collect();
    let state = engine.state();
    let check = state
        .tickets
        .iter()
        .filter(|_| !closed)
        .filter(|t| t.status == super::ticket::Status::InReview)
        .filter(|t| t.escalation.is_none() && t.verdict.is_none() && !t.checks_stopped)
        .filter(|t| !state.verification_asked(t))
        .map(|t| t.id().to_string())
        .collect();
    Ok(Recovered {
        redo,
        chats,
        settled,
        waiting,
        check,
    })
}

fn superseded(state: &super::engine::State, key: &str) -> bool {
    state.intents.get(key).is_some_and(|r| r.superseded)
}

/// Whether a chat should still be made for `intent`: the ticket or the run
/// may have been given up, or changed, while it was on its way. Then it is
/// closed, so nothing asks for it again.
pub fn chat_wanted(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    intent: &Intent,
    now: u64,
) -> Result<bool, String> {
    let mut engine = open(store, resolved, run)?;
    let key = intent.key();
    if engine.state().intents.get(&key).map(|r| &r.state) != Some(&IntentState::Requested) {
        return Ok(false);
    }
    let unwanted = engine.is_abandoned(intent) || superseded(engine.state(), &key);
    if unwanted {
        engine.fail_intent(&key, "given up before the chat started", now)?;
    }
    Ok(!unwanted)
}

/// A chat was made for `intent`: record it once, under its key. A chat nobody
/// wants any more is to be stopped: that is what it returns.
pub fn chat_created(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    intent: &Intent,
    session: i64,
    now: u64,
) -> Result<Vec<Intent>, String> {
    let key = intent.key();
    store::tag_session(store, run, &key, session)?;
    let mut engine = open(store, resolved, run)?;
    if let Some(IntentState::Requested) = engine.state().intents.get(&key).map(|r| &r.state) {
        return engine.complete_intent(&key, Some(&session.to_string()), now);
    }
    Ok(Vec::new())
}

/// A chat could not be made.
pub fn chat_failed(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    intent: &Intent,
    error: &str,
    now: u64,
) -> Result<(), String> {
    let mut engine = open(store, resolved, run)?;
    let key = intent.key();
    if engine.state().intents.get(&key).map(|r| &r.state) == Some(&IntentState::Requested) {
        engine.fail_intent(&key, error, now)?;
    }
    Ok(())
}

/// The chat of a stop stopped: its ticket's files are free again, so a retry
/// can start. Repeating it changes nothing.
pub fn chat_stopped(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    stop: &Intent,
    now: u64,
) -> Result<(), String> {
    let mut engine = open(store, resolved, run)?;
    let key = stop.key();
    if engine.state().intents.get(&key).map(|r| &r.state) == Some(&IntentState::Requested) {
        engine.complete_intent(&key, None, now)?;
    }
    Ok(())
}

/// Fails the attempts past the time limit; the chats to stop come back.
/// `since` is when this process took up the run.
pub fn expire(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    since: u64,
    now: u64,
) -> Result<Vec<Intent>, String> {
    open(store, resolved, run)?.expire(since, now)
}

/// When a ticket next reaches its time limit, if one is at work.
pub fn next_deadline(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    since: u64,
) -> Result<Option<u64>, String> {
    Ok(open(store, resolved, run)?.next_deadline(since))
}

/// The run was stopped by the user: every live chat is to be stopped.
pub fn stop(store: &Store, resolved: &Resolved, run: &str, now: u64) -> Result<Vec<i64>, String> {
    let mut engine = open(store, resolved, run)?;
    let stops = engine.cancel_run("stopped by the user", now)?;
    let mut sessions: Vec<i64> = stops
        .iter()
        .filter_map(|i| match i {
            Intent::Stop { session, .. } => session.parse().ok(),
            _ => None,
        })
        .collect();
    // Nothing follows in a closed run, so nothing waits for these to end.
    for stop in &stops {
        engine.complete_intent(&stop.key(), None, now)?;
    }
    // The other chats belong to no ticket's slot: a stop on the run reaches
    // them too (stopping an idle chat does nothing). The lead's own chat stays
    // the user's.
    for record in engine.state().intents.values() {
        if let (
            Intent::Review { .. }
            | Intent::Plan { separate: true, .. }
            | Intent::Verify { .. }
            | Intent::Reconcile { .. }
            | Intent::Audit { .. },
            IntentState::Done { session: Some(s) },
        ) = (&record.intent, &record.state)
        {
            if let Ok(id) = s.parse() {
                if !sessions.contains(&id) {
                    sessions.push(id);
                }
            }
        }
    }
    Ok(sessions)
}

// ----- what the card shows ------------------------------------------------

/// The reviewer's verdict on the version being shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verdict {
    pub identity: String,
    pub pass: bool,
    pub report: Option<String>,
}

/// How the current version differs from the one before it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub from_version: u32,
    /// The user had approved that version.
    pub approved_before: bool,
    pub sections: Vec<&'static str>,
    /// Lines of the rule diff (`- old`, `+ new`); empty when rules are equal.
    pub rules: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TicketRow {
    pub id: String,
    pub title: String,
    pub column: &'static str,
    /// The engine's own reading of the ticket (single authority): the strip,
    /// the sidebar and the board all take their words from it.
    pub work: super::work::Work,
    /// Unfinished tickets that wait for this one, directly or further down.
    pub held_back: usize,
    pub session: Option<String>,
    /// What was delegated, who works and what holds it back.
    pub delegation: super::delegation::Delegation,
    /// Why it needs a look (decision, environment, edits outside its scope,
    /// evidence of another version, a check that could not complete).
    pub attention: Vec<super::attention::Item>,
}

/// Everything the lead chat's strip needs, derived from stored data only.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub run: String,
    /// Last stored event; a newer snapshot has a larger one.
    pub seq: u64,
    pub phase: Phase,
    pub cancelled: bool,
    pub request: String,
    pub questions: Vec<Question>,
    pub contract: Option<Contract>,
    pub reviewer: Option<Verdict>,
    pub user_approved: bool,
    pub approved: bool,
    /// The user's latest refusal of the current version, while the run waits
    /// for another one.
    pub declined: Option<Decline>,
    pub change: Option<Change>,
    /// Versions a reviewer failed so far.
    pub failed_reviews: u32,
    /// The latest failed review's report while a corrected version is due.
    pub findings: Option<String>,
    pub tickets: Vec<TicketRow>,
    /// Everything that needs attention, the item that holds back the most first.
    pub attention: Vec<super::attention::Item>,
    /// The planner asked for the plan, in a chat of its own.
    pub plan_asked: bool,
    /// Every ticket is done and the run is still open: what it waits for.
    pub closing: Option<&'static str>,
    /// Checks the contract asks for that the project has no command for.
    pub missing: Vec<super::proof::Missing>,
    pub accepted: bool,
    pub standing: super::standing::Standing,
    /// What the main chat is told with each message once there are tickets.
    pub note: String,
    /// Imported from another app and not taken over yet: only shown.
    pub held: bool,
}

impl Snapshot {
    pub fn open_question(&self) -> Option<&Question> {
        self.questions.iter().find(|q| q.resolution.is_none())
    }
    /// `(question, answer)` pairs, in the order asked.
    pub fn answers(&self) -> Vec<(String, String)> {
        use super::engine::Resolution;
        self.questions
            .iter()
            .filter_map(|q| match q.resolution.as_ref()? {
                Resolution::Answered { answer, .. } => Some((q.text.clone(), answer.clone())),
                Resolution::Assumed { assumption, .. } => {
                    Some((q.text.clone(), format!("(assumed) {assumption}")))
                }
            })
            .collect()
    }
}

/// The delivery report of `run` from what is stored: the run's events and its
/// test records. Blocking store and file I/O.
pub fn delivery_report(store: &Store, data_dir: &Path, run: &str) -> Result<String, String> {
    super::delivery::report_text(store, data_dir, run)
}

pub fn snapshot(store: &Store, run: &str) -> Result<Snapshot, String> {
    use super::log::EventLog;
    let state = super::engine::State::replay(run, &EventLog::load(store, run)?);
    let request = store::request(store, &state.request_id)?;
    let contracts = store::contracts(store, &state.request_id)?;
    let log = store::approvals(store, &state.request_id)?;
    let declines = store::declines(store, &state.request_id)?;
    let contract = contracts.last().cloned();
    let status: Option<Status> = contract.as_ref().map(|c| log.status(c));
    let change = match contracts.as_slice() {
        [.., previous, current] => Some(Change {
            from_version: previous.version(),
            approved_before: log.status(previous).user.is_some(),
            sections: previous.changed_sections(current),
            rules: {
                let diff = rules_diff(previous, current);
                diff.text.lines().map(str::to_owned).collect()
            },
        }),
        _ => None,
    };
    let findings = log
        .records()
        .iter()
        .rfind(|a| a.decision == Decision::Fail)
        .filter(|_| !status.as_ref().is_some_and(|s| s.reviewer.is_some()))
        .and_then(|a| a.report.clone());
    let attention = state.attention();
    let project = Path::new(&state.project);
    let resolved = resolved(store, project)?;
    let missing = super::commands::missing(&state, &resolved.test_commands);
    let standing = super::delivery::standing(store, &state, &resolved, &missing);
    Ok(Snapshot {
        run: run.into(),
        seq: state.last_seq,
        phase: state.phase.unwrap_or(Phase::Request),
        cancelled: state.cancelled.is_some(),
        request: request.map(|r| r.text().to_owned()).unwrap_or_default(),
        questions: state.questions.clone(),
        reviewer: status.as_ref().and_then(|s| {
            s.rejected
                .as_ref()
                .or(s.reviewer.as_ref())
                .map(|a| Verdict {
                    identity: a.identity.clone(),
                    pass: a.decision == Decision::Pass,
                    report: a.report.clone(),
                })
        }),
        user_approved: status.as_ref().is_some_and(|s| s.user.is_some()),
        approved: state.approved_hash.is_some()
            && contract
                .as_ref()
                .is_some_and(|c| state.approved_hash.as_deref() == Some(c.hash())),
        declined: contract
            .as_ref()
            .filter(|_| state.phase == Some(Phase::Spec))
            .and_then(|c| declines.latest(c).cloned()),
        change,
        failed_reviews: state.rejected.len() as u32,
        findings,
        attention: attention.clone(),
        tickets: state
            .tickets
            .iter()
            .filter_map(|t| {
                Some(TicketRow {
                    attention: attention
                        .iter()
                        .filter(|i| i.ticket == t.id())
                        .cloned()
                        .collect(),
                    id: t.id().into(),
                    title: t.spec.title.clone(),
                    column: t.status.column(),
                    work: t.work(),
                    held_back: state.held_back(t.id()),
                    session: t.session.clone(),
                    delegation: state.delegation(t.id())?,
                })
            })
            .collect(),
        plan_asked: state
            .intents
            .values()
            .any(|r| matches!(r.intent, Intent::Plan { .. })),
        closing: state.closing(),
        missing,
        note: if state.tickets.is_empty() {
            String::new()
        } else {
            super::standing::context(&state, &standing)
        },
        held: held(store, run)?,
        standing,
        accepted: state.accepted_at.is_some(),
        contract,
    })
}

/// Step 8, one dispatch: what the implementer chat is told.
pub fn worker_prompt(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    ticket: &str,
) -> Result<String, String> {
    use super::log::EventLog;
    let state = super::engine::State::replay(run, &EventLog::load(store, run)?);
    let contract = store::contracts(store, &state.request_id)?.pop();
    let facts = super::facts::load(store, Path::new(&state.project), &resolved.test_commands);
    let package = super::context::package_with(
        &state,
        contract.as_ref(),
        ticket,
        super::settings::Role::Implement,
        &facts,
    )?;
    let prompt = format!(
        "You are completing a ticket in a Traziel engineering workflow. Write only within the scope below; other agents share this checkout, so preserve their changes and do not reset the repository. Run focused checks and report your changes and any remaining issue.\n\n{}",
        package.to_prompt()
    );
    measured(store, &state, run, ticket, "implement", &package, &prompt);
    Ok(prompt)
}

/// Keeps what the prompt carried of other tickets' reports, per ticket and
/// attempt, in the run's folder. A measurement that cannot be kept is skipped.
fn measured(
    store: &Store,
    state: &super::engine::State,
    run: &str,
    ticket: &str,
    role: &str,
    package: &super::context::Package,
    prompt: &str,
) {
    if let Some(data) = store.data_dir() {
        let _ = super::measure::record(
            data,
            run,
            &super::measure::Entry {
                ticket: ticket.into(),
                role: role.into(),
                attempt: state.ticket(ticket).map_or(0, |t| t.attempts),
                measure: package.measure(prompt),
            },
        );
    }
}

// ----- step 10: the independent verifier ---------------------------------

const VERIFY: &str = r#"You are the independent Verifier of Traziel's engineering workflow. You did not write this code. Do not edit any file; inspect the project and run only read-only commands.
Judge the one ticket below against its requirements and rules. "What the app ran" lists every automatic check of this ticket and its result; what is not listed there did not run, and the implementer's report is a claim, not evidence. Never infer that a check passed. Review the changes in the ticket's scope for correctness against each requirement, work outside the scope, security, performance and maintainability, and think of plausible wrong implementations that would still pass the checks. You may re-run checks read-only. A check you could not run is a finding, never a pass.
Reply with a short summary (at most 10 lines) and then exactly one block, copying the ticket and the fingerprint exactly:
<traziel_workflow_verdict>{"ticket":"TICKET","fingerprint":"FINGERPRINT","verdict":"PASS","report":"what you checked","findings":[{"text":"what is wrong and where","blocking":true}],"resolved":[]}</traziel_workflow_verdict>
verdict is PASS only when every requirement is satisfied and no blocking finding stands; otherwise FAIL, listing every blocking finding the implementer must fix. "resolved" lists the ids of earlier open findings that you confirmed are fixed. When "Criteria to review" is listed below, add "criteria":[{"id":"AC1","result":"PASS","evidence":"what you looked at and what it showed"}] to the block, one entry for each: PASS, FAIL, or UNSURE when it cannot be settled from what there is. Never write anything after the block."#;

/// What the verifier chat is told: the core's context pack for the ticket
/// (task, relevant rules, changes, failing checks, evidence paths) and the
/// version to judge, not the history of the run.
pub fn verifier_prompt(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    ticket: &str,
    fingerprint: &str,
) -> Result<String, String> {
    use super::log::EventLog;
    let state = super::engine::State::replay(run, &EventLog::load(store, run)?);
    let contract = store::contracts(store, &state.request_id)?.pop();
    let facts = super::facts::load(store, Path::new(&state.project), &resolved.test_commands);
    let package =
        super::context::package_with(&state, contract.as_ref(), ticket, Role::Review, &facts)?;
    let mut out = format!(
        "{}\n\nTicket: {ticket}\nFingerprint: {fingerprint}\n\n{}",
        VERIFY
            .replace("TICKET", ticket)
            .replace("FINGERPRINT", fingerprint),
        package.to_prompt()
    );
    if let Some(t) = state.ticket(ticket) {
        out += "\n\nWhat the app ran:\n";
        let lines: Vec<String> = t
            .spec
            .checks
            .iter()
            .map(|c| {
                let record = t.checks.get(&c.id).filter(|r| r.fingerprint == fingerprint);
                super::audit::result_line(&super::engine::CheckLine {
                    check: c.id.clone(),
                    ticket: ticket.into(),
                    outcome: record.map(|r| r.outcome),
                    evidence: record.and_then(|r| r.evidence.clone()),
                    summary: record.and_then(|r| r.summary.clone()),
                })
            })
            .collect();
        out += &if lines.is_empty() {
            "- nothing: no automatic check decides this ticket. Judge it from the code, and say what you could not confirm.".to_string()
        } else {
            lines.join("\n")
        };
        if let Some(path) = t.handover.as_ref().and_then(|h| h.report.as_ref()) {
            out += &format!("\nThe implementer's report: {path}");
        }
    }
    let asked = asked_criteria(&state, ticket);
    if let (Some(contract), false) = (&contract, asked.is_empty()) {
        out += &format!(
            "\n\nCriteria to review:\n{}",
            super::audit::criteria_text(contract, &state, &asked)
        );
        if let Some(text) = super::audit::outside_text(store, &state) {
            out += &format!("\n\n{text}");
        }
    }
    let open: Vec<String> = state
        .findings
        .iter()
        // The edits outside the scope are for the user to judge.
        .filter(|f| {
            f.is_open_blocking() && f.ticket.as_deref() == Some(ticket) && f.by != SCOPE_GUARD
        })
        .map(|f| format!("- {}: {}", f.id, f.text))
        .collect();
    if !open.is_empty() {
        out += &format!(
            "\n\nOpen blocking findings from an earlier version (list the ones now fixed in \"resolved\"):\n{}",
            open.join("\n")
        );
    }
    measured(store, &state, run, ticket, "review", &package, &out);
    Ok(out)
}

/// The criteria the verifier of `ticket` can review: no check proves them, it
/// covers them, and everything they are about has been handed in.
fn asked_criteria(state: &super::engine::State, ticket: &str) -> Vec<String> {
    let mut ids = state.criteria_to_review();
    ids.retain(|id| {
        state.covering(id).iter().any(|t| t.id() == ticket)
            && state.criterion_fingerprint(id).is_some()
    });
    ids
}

/// What a verdict recorded.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Judged {
    /// The verdict, or `None` when the version had moved on or already had
    /// one (a restart reading the same reply again records nothing twice).
    pub pass: Option<bool>,
    /// A PASS closed the ticket.
    pub closed: bool,
    /// Why a PASS did not close it.
    pub problem: Option<String>,
    /// A FAIL's retry dispatches, or the Librarian once every ticket is done.
    pub intents: Vec<Intent>,
}

/// Step 10: a verifier chat's verdict. The core refuses an implementer and a
/// stale version; a PASS closes the ticket through the gate (a ticket is
/// `done` once the verifier's record passes); a FAIL fails the attempt with
/// the findings, so the implementer is asked again within the retry limit.
pub fn record_verdict(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    session: i64,
    draft: &VerdictDraft,
    now: u64,
) -> Result<Judged, String> {
    let mut engine = open(store, resolved, run)?;
    let key = store::session_action(store, session)?
        .map(|(_, key)| key)
        .ok_or("This chat was not made by the workflow.")?;
    let Some(Intent::Verify {
        ticket,
        fingerprint,
        ..
    }) = engine.state().intents.get(&key).map(|r| r.intent.clone())
    else {
        return Err("This chat was not asked for a verdict.".into());
    };
    if draft.ticket != ticket {
        return Err(format!(
            "The verdict is about {}, but this chat verifies {ticket}.",
            draft.ticket
        ));
    }
    let Some(found) = engine.state().ticket(&ticket) else {
        return Err(format!("Run {run} has no ticket {ticket}."));
    };
    let current = found.fingerprint();
    // Another version is under review now, something it depends on changed,
    // the ticket is closed, or the user already judged this one: this reply
    // has nothing left to decide.
    if found.status != super::ticket::Status::InReview
        || superseded(engine.state(), &key)
        || current.as_deref() != Some(fingerprint.as_str())
        || found
            .verdict
            .as_ref()
            .is_some_and(|v| v.fingerprint == fingerprint)
    {
        return Ok(Judged::default());
    }
    if draft.fingerprint != fingerprint {
        return Err(format!(
            "The verdict is for version {}, but the version under review is {fingerprint}.",
            draft.fingerprint
        ));
    }
    let who = verifier(session);
    let mut notes = draft.report.clone();
    for f in &draft.findings {
        notes += &format!(
            "\n- {}{}",
            if f.blocking { "(blocking) " } else { "" },
            f.text
        );
    }
    let asked = asked_criteria(engine.state(), &ticket);
    for c in draft.criteria.iter().filter(|c| asked.contains(&c.id)) {
        // Someone who wrote another part of it cannot judge it: the final
        // review does.
        let chat = super::audit::chat_evidence(session);
        let _ = engine.review_criterion(&c.id, &who, c.outcome, &c.evidence, Some(&chat), now);
    }
    engine.record_verdict(&ticket, &who, draft.pass, &fingerprint, notes.trim(), now)?;
    for f in &draft.findings {
        engine.raise_finding(Some(&ticket), &f.text, f.blocking && !draft.pass, &who, now)?;
    }
    let mut judged = Judged {
        pass: Some(draft.pass),
        ..Judged::default()
    };
    if draft.pass {
        for id in &draft.resolved {
            // Only what this verifier was shown; a wrong id is its slip and
            // what is open stays open.
            let shown = engine.state().findings.iter().any(|f| {
                &f.id == id && f.ticket.as_deref() == Some(ticket.as_str()) && f.by != SCOPE_GUARD
            });
            if shown {
                let _ = engine.resolve_finding(id, &who, now);
            }
        }
        match engine.close_ticket(&ticket, now) {
            Ok(()) => {
                judged.closed = true;
                if let Some(t) = engine.state().ticket(&ticket) {
                    super::facts::learn_decision(
                        store,
                        Path::new(&engine.state().project),
                        super::facts::Prior {
                            run: run.into(),
                            ticket: ticket.clone(),
                            title: t.spec.title.clone(),
                            report: t.handover.as_ref().and_then(|h| h.report.clone()),
                        },
                    );
                }
            }
            Err(why) => judged.problem = Some(why),
        }
    }
    judged.intents = follow_up(&mut engine, now)?;
    Ok(judged)
}

/// What the state of the run asks for now: the tickets a closed one was
/// holding back (steps 8 to 10 repeat for them), or the Librarian once every
/// ticket is done and the final review passed. Each is asked for once.
fn follow_up(engine: &mut Engine<&Store>, now: u64) -> Result<Vec<Intent>, String> {
    let mut intents = engine.schedule(now)?;
    if !intents.is_empty()
        && matches!(
            engine.state().phase,
            Some(Phase::Tickets | Phase::Checks | Phase::Verification)
        )
    {
        engine.advance(Phase::Implementation, now)?;
    }
    let audit = engine.request_audit(false, now)?;
    let auditing = engine
        .state()
        .pending_intents()
        .iter()
        .any(|i| matches!(i, Intent::Audit { .. }));
    intents.extend(audit);
    if !auditing {
        intents.extend(engine.request_reconciliation(now)?);
    }
    Ok(intents)
}

// ----- step 12: the Librarian --------------------------------------------

const RECONCILE: &str = r#"You are the Librarian of Traziel's engineering workflow. You implemented no ticket. Keep the written record true to what was decided and built: align spec prose, ticket records and workflow documents with the verified work; fix broken relative links; record a decision (ADR) only when it is hard to reverse, surprising and a real trade-off; add glossary terms only when they are new.
Edit documentation only. Never change code, the original request, the acceptance contract or its hash, a check result, or mark a ticket done. If a contradiction cannot be resolved from the record, report NEEDS-DECISION instead of inventing a decision.
Reply with a short summary (at most 10 lines) and then exactly one block:
<traziel_workflow_docs>{"status":"RECONCILED","files":["docs/example.md"],"report":"what you changed or confirmed"}</traziel_workflow_docs>
status is RECONCILED or NEEDS-DECISION (say what in the report). files lists the project-relative path of every document you checked or changed. The app runs the lint and the link check on exactly those documents afterwards. Never write anything after the block."#;

/// What the Librarian chat is told: the documents the contract lists, what
/// each done ticket changed, and the request and contract by hash.
pub fn librarian_prompt(store: &Store, resolved: &Resolved, run: &str) -> Result<String, String> {
    use super::log::EventLog;
    let _ = resolved;
    let state = super::engine::State::replay(run, &EventLog::load(store, run)?);
    let contract = store::contracts(store, &state.request_id)?
        .into_iter()
        .find(|c| state.approved_hash.as_deref() == Some(c.hash()))
        .ok_or("The approved contract is missing.")?;
    let docs = super::docs::document_set(&contract, &[]);
    let mut out = format!(
        "{RECONCILE}\n\nProject: {}\nContract {} v{} (hash {})\nRequest (verbatim):\n{}\n",
        state.project,
        contract.request_id(),
        contract.version(),
        contract.hash(),
        contract.request_text()
    );
    out += &if docs.is_empty() {
        "\nThe contract lists no documents; look for ADRs, GLOSSARY.md and the spec under docs/ and report what you checked.\n"
            .to_string()
    } else {
        format!("\nDocuments the contract lists:\n- {}\n", docs.join("\n- "))
    };
    out += "\nDone tickets:\n";
    for t in state
        .tickets
        .iter()
        .filter(|t| t.status == super::ticket::Status::Done)
    {
        out += &format!(
            "- {}: {} (scope: {})\n",
            t.id(),
            t.spec.title,
            t.spec.scope.join(", ")
        );
        for change in &t.changes {
            out += &format!("  - {change}\n");
        }
        if let Some(path) = t.handover.as_ref().and_then(|h| h.report.as_ref()) {
            out += &format!("  - full report: {path}\n");
        }
    }
    Ok(out)
}

/// The chats that are due after a ticket closed or integration passed,
/// wherever that happened: see [`follow_up`].
#[cfg(test)]
pub fn next_due(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    now: u64,
) -> Result<Vec<Intent>, String> {
    follow_up(&mut open(store, resolved, run)?, now)
}

/// The run came from another app and the user has not continued it here:
/// both could be working on the same project, so nothing moves by itself.
pub fn held(store: &Store, run: &str) -> Result<bool, String> {
    let value = store.setting(&format!("{}{run}", crate::store::HELD_PREFIX))?;
    Ok(value.is_some_and(|v| !v.is_empty()))
}

/// The user continues an imported run here.
pub fn take_over(store: &Store, run: &str) -> Result<(), String> {
    store.save_setting(&format!("{}{run}", crate::store::HELD_PREFIX), "")
}

/// What moves the run on by itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Due {
    /// Chats to make.
    pub intents: Vec<Intent>,
    /// Checks to run again: something moved since they passed.
    pub reruns: Vec<super::pipeline::Rerun>,
    /// Nothing was missing: the run was accepted and its report is ready.
    pub closed: bool,
}

/// Takes the run as far as it can go without anyone deciding: what is due
/// (see [`follow_up`]) and, when nothing blocks it, a last look at the files,
/// the acceptance and the report. Safe to call at any time and as often as
/// wanted. Blocking store and file I/O.
pub fn advance(store: &Store, resolved: &Resolved, run: &str, now: u64) -> Result<Due, String> {
    let mut engine = open(store, resolved, run)?;
    if engine.state().cancelled.is_some()
        || engine.state().accepted_at.is_some()
        || engine.state().tickets.is_empty()
    {
        return Ok(Due::default());
    }
    let intents = follow_up(&mut engine, now)?;
    let waiting = !intents.is_empty() || !engine.acceptance_problems().is_empty();
    drop(engine);
    let mut due = Due {
        intents,
        ..Due::default()
    };
    let Some(data) = store.data_dir().filter(|_| !waiting) else {
        return Ok(due);
    };
    if !super::delivery::load(store, data, run)?.can_close() {
        return Ok(due);
    }
    due.reruns = super::pipeline::rescan(store, resolved, run, now)?;
    if due.reruns.is_empty() && super::delivery::load(store, data, run)?.can_close() {
        super::delivery::close(store, resolved, data, run, now)?;
        due.closed = true;
    }
    Ok(due)
}

/// The user asks for the final review again.
pub fn audit_again(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    now: u64,
) -> Result<Vec<Intent>, String> {
    open(store, resolved, run)?
        .request_audit(true, now)?
        .map(|i| vec![i])
        .ok_or_else(|| {
            "The final review follows once every ticket is done and its checks passed.".into()
        })
}

/// What the Librarian's report led to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reconciled {
    /// Already recorded (a restart reading the same reply again).
    Already,
    /// The work changed after it was asked: nothing is recorded.
    Outdated,
    /// The Librarian cannot decide something: nothing is recorded.
    NeedsDecision(String),
    /// Recorded; the re-lint and the link check ran on those documents.
    Done {
        files: usize,
        passed: bool,
        summary: String,
    },
}

/// Step 12 and, at once, step 13.
pub fn record_docs(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    session: i64,
    draft: &DocsDraft,
    now: u64,
) -> Result<Reconciled, String> {
    let engine = open(store, resolved, run)?;
    let key = store::session_action(store, session)?
        .map(|(_, key)| key)
        .ok_or("This chat was not made by the workflow.")?;
    let asked = engine
        .state()
        .intents
        .get(&key)
        .filter(|r| matches!(r.intent, Intent::Reconcile { .. }))
        .ok_or("This chat was not asked to reconcile the documents.")?;
    // It compared the documents with an earlier result: another one is asked.
    if engine.state().changed_since(asked) {
        return Ok(Reconciled::Outdated);
    }
    // Recorded and vouched for by a passing re-lint: nothing left to do. When
    // the re-lint failed, a new report is another go at fixing it.
    if engine.state().docs_settled() && engine.state().relint_problems().is_empty() {
        return Ok(Reconciled::Already);
    }
    if !draft.reconciled {
        return Ok(Reconciled::NeedsDecision(draft.report.clone()));
    }
    drop(engine);
    let check = super::delivery::reconcile_docs(
        store,
        resolved,
        run,
        &librarian(session),
        &draft.files,
        now,
    )?;
    Ok(Reconciled::Done {
        files: check.files.len(),
        passed: check.lint.is_empty() && check.broken.is_empty() && check.unread.is_empty(),
        summary: format!(
            "Re-lint: {}. Links: {}.",
            check.lint_summary(),
            check.links_summary()
        ),
    })
}

#[cfg(test)]
#[path = "flow_tests.rs"]
mod tests;
