//! The request, its contract versions and the separate approval log.
//!
//! * The request text is literal and immutable (no setters).
//! * A contract version freezes rules and template; its hash covers only its
//!   own content, so recording an approval never changes it.
//! * Approved ⇔ an independent reviewer and the user approved the current
//!   hash, and neither is the author.
use super::spec::Spec;
use super::template::TemplateVersion;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    id: String,
    project: String,
    text: String,
    created_at: u64,
}
impl Request {
    pub fn new(project: &str, text: &str, created_at: u64) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            project: project.into(),
            text: text.into(),
            created_at,
        }
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn project(&self) -> &str {
        &self.project
    }
    /// Exactly what the user wrote.
    pub fn text(&self) -> &str {
        &self.text
    }
    pub fn created_at(&self) -> u64 {
        self.created_at
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Requirement {
    pub id: String,
    pub text: String,
    /// `user`, `convention`, `standard`, `assumption` or `decision` (several
    /// separated by `;`); see `spec::source_kinds`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
}

/// A rule the work is held to (protocol rule, formal statement, project rule).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub id: String,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Body {
    pub will_do: Vec<String>,
    pub how_checked: Vec<String>,
    pub out_of_scope: Vec<String>,
    pub requirements: Vec<Requirement>,
    /// Classification, the other requirement tables, acceptance criteria,
    /// traceability and references; empty for a contract that has none.
    #[serde(default, skip_serializing_if = "Spec::is_empty")]
    pub spec: Spec,
}

/// The template as it was when the contract was written.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateSnapshot {
    pub id: String,
    pub version: u32,
    pub hash: String,
    pub body: String,
}
impl From<&TemplateVersion> for TemplateSnapshot {
    fn from(t: &TemplateVersion) -> Self {
        Self {
            id: t.id.clone(),
            version: t.version,
            hash: t.hash.clone(),
            body: t.body.clone(),
        }
    }
}

/// Identity is `role:session` (or `user:<name>`), compared literally.
pub type Identity = String;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Contract {
    request_id: String,
    request_text: String,
    version: u32,
    author: Identity,
    body: Body,
    rules: Vec<Rule>,
    template: TemplateSnapshot,
    created_at: u64,
    hash: String,
}

#[derive(Serialize)]
struct Hashed<'a> {
    request_id: &'a str,
    request_text: &'a str,
    version: u32,
    author: &'a str,
    body: &'a Body,
    rules: &'a [Rule],
    template: &'a TemplateSnapshot,
}

impl Contract {
    pub fn draft(
        request: &Request,
        author: &str,
        body: Body,
        rules: Vec<Rule>,
        template: &TemplateVersion,
        created_at: u64,
    ) -> Result<Self, String> {
        Self::build(
            request.id().into(),
            request.text().into(),
            1,
            author.into(),
            body,
            rules,
            template.into(),
            created_at,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        request_id: String,
        request_text: String,
        version: u32,
        author: Identity,
        body: Body,
        rules: Vec<Rule>,
        template: TemplateSnapshot,
        created_at: u64,
    ) -> Result<Self, String> {
        validate(&body, &rules)?;
        if author.trim().is_empty() {
            return Err("a contract needs an author".into());
        }
        let mut contract = Self {
            request_id,
            request_text,
            version,
            author,
            body,
            rules,
            template,
            created_at,
            hash: String::new(),
        };
        contract.hash = contract.compute_hash();
        Ok(contract)
    }

    /// A new version. Template stays frozen unless `template` is given.
    pub fn revise(
        &self,
        author: &str,
        body: Body,
        rules: Vec<Rule>,
        template: Option<&TemplateVersion>,
        created_at: u64,
    ) -> Result<Self, String> {
        Self::build(
            self.request_id.clone(),
            self.request_text.clone(),
            self.version + 1,
            author.into(),
            body,
            rules,
            template.map_or_else(|| self.template.clone(), Into::into),
            created_at,
        )
    }

    fn compute_hash(&self) -> String {
        super::canonical_hash(&Hashed {
            request_id: &self.request_id,
            request_text: &self.request_text,
            version: self.version,
            author: &self.author,
            body: &self.body,
            rules: &self.rules,
            template: &self.template,
        })
        .expect("plain JSON")
    }
    /// False if a stored contract was edited outside this module.
    pub fn verify(&self) -> bool {
        self.hash == self.compute_hash()
    }
    /// Names of the contract parts that differ in `newer`, for the diff the
    /// user sees before approving again.
    pub fn changed_sections(&self, newer: &Self) -> Vec<&'static str> {
        let (a, b) = (&self.body, &newer.body);
        let (sa, sb) = (&a.spec, &b.spec);
        [
            ("what will be done", a.will_do != b.will_do),
            ("how it is checked", a.how_checked != b.how_checked),
            ("out of scope", a.out_of_scope != b.out_of_scope),
            ("requirements", a.requirements != b.requirements),
            ("classification", sa.classification != sb.classification),
            ("assurance", sa.assurance != sb.assurance),
            ("security requirements", sa.security != sb.security),
            ("performance budgets", sa.budgets != sb.budgets),
            ("maintainability", sa.maintainability != sb.maintainability),
            ("domain invariants", sa.invariants != sb.invariants),
            ("acceptance criteria", sa.acceptance != sb.acceptance),
            ("traceability", sa.traceability != sb.traceability),
            ("assumptions", sa.assumptions != sb.assumptions),
            ("references", sa.references != sb.references),
            ("rules", self.rules != newer.rules),
            ("template", self.template != newer.template),
        ]
        .into_iter()
        .filter_map(|(name, changed)| changed.then_some(name))
        .collect()
    }

    pub fn request_id(&self) -> &str {
        &self.request_id
    }
    pub fn request_text(&self) -> &str {
        &self.request_text
    }
    pub fn version(&self) -> u32 {
        self.version
    }
    pub fn author(&self) -> &str {
        &self.author
    }
    pub fn body(&self) -> &Body {
        &self.body
    }
    /// The rows whose formal statement the spec reviewer back-translates.
    pub fn formal_rows(&self) -> Vec<&super::spec::Assurance> {
        self.body
            .spec
            .assurance
            .iter()
            .filter(|a| a.needs_back_translation())
            .collect()
    }

    /// Why `back` does not satisfy the back-translation rule, if it does not.
    pub fn back_translation_problems(&self, back: &[BackTranslation]) -> Result<(), String> {
        let missing: Vec<&str> = self
            .formal_rows()
            .into_iter()
            .filter(|row| {
                !back
                    .iter()
                    .any(|b| b.requirement == row.requirement && !b.restatement.trim().is_empty())
            })
            .map(|row| row.requirement.as_str())
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "A PASS review needs the reviewer's plain-language reading of the formal statement for {}.",
                missing.join(", ")
            ));
        }
        let differs: Vec<&str> = back
            .iter()
            .filter(|b| !b.matches)
            .map(|b| b.requirement.as_str())
            .collect();
        if !differs.is_empty() {
            return Err(format!(
                "The reading of {} does not match the row's prose; a difference in meaning is a FAIL finding.",
                differs.join(", ")
            ));
        }
        Ok(())
    }

    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }
    pub fn template(&self) -> &TemplateSnapshot {
        &self.template
    }
    pub fn created_at(&self) -> u64 {
        self.created_at
    }
    pub fn hash(&self) -> &str {
        &self.hash
    }
}

fn validate(body: &Body, rules: &[Rule]) -> Result<(), String> {
    if body.requirements.is_empty() {
        return Err("a contract needs at least one requirement".into());
    }
    let mut ids = std::collections::HashSet::new();
    for id in body
        .requirements
        .iter()
        .map(|r| r.id.as_str())
        .chain(rules.iter().map(|r| r.id.as_str()))
        .chain(body.spec.ids())
    {
        if id.trim().is_empty() {
            return Err("requirement and rule ids cannot be empty".into());
        }
        if !ids.insert(id) {
            return Err(format!("duplicate id `{id}`"));
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalRole {
    Reviewer,
    User,
}

/// A spec review is PASS or FAIL; approvals are always PASS.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    #[default]
    Pass,
    Fail,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub role: ApprovalRole,
    pub identity: Identity,
    pub contract_hash: String,
    pub at: u64,
    #[serde(default)]
    pub decision: Decision,
    /// Where the review report is (path or reference); required for FAIL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<String>,
    /// The reviewer's back-translations, for contracts with `model` or `proof` rows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub back_translations: Vec<BackTranslation>,
}

/// The independent spec reviewer's plain-language reading of one formal
/// statement, written before reading the row's prose, and whether it means
/// the same as the prose.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackTranslation {
    pub requirement: String,
    pub restatement: String,
    pub matches: bool,
}

/// Approvals live apart from the contract they name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ApprovalLog {
    records: Vec<Approval>,
}
impl ApprovalLog {
    pub fn records(&self) -> &[Approval] {
        &self.records
    }
    /// Records an approval of `contract` as it is now.
    pub fn approve(
        &mut self,
        contract: &Contract,
        role: ApprovalRole,
        identity: &str,
        at: u64,
    ) -> Result<&Approval, String> {
        self.record(contract, role, identity, Decision::Pass, None, &[], at)
    }

    /// The independent spec review: PASS or FAIL with its report. A FAIL
    /// rejects this version for good; the fix is a new version and a new review.
    pub fn review(
        &mut self,
        contract: &Contract,
        identity: &str,
        decision: Decision,
        report: &str,
        at: u64,
    ) -> Result<&Approval, String> {
        self.review_with(contract, identity, decision, report, &[], at)
    }

    /// The review with the reviewer's back-translations. A PASS needs one for
    /// every `model` or `proof` row, and a difference in meaning is a FAIL.
    pub fn review_with(
        &mut self,
        contract: &Contract,
        identity: &str,
        decision: Decision,
        report: &str,
        back: &[BackTranslation],
        at: u64,
    ) -> Result<&Approval, String> {
        let report = Some(report.trim()).filter(|r| !r.is_empty());
        if decision == Decision::Fail && report.is_none() {
            return Err("A FAIL review needs its report or findings.".into());
        }
        if decision == Decision::Pass {
            contract.back_translation_problems(back)?;
        }
        self.record(
            contract,
            ApprovalRole::Reviewer,
            identity,
            decision,
            report,
            back,
            at,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn record(
        &mut self,
        contract: &Contract,
        role: ApprovalRole,
        identity: &str,
        decision: Decision,
        report: Option<&str>,
        back: &[BackTranslation],
        at: u64,
    ) -> Result<&Approval, String> {
        if identity.trim().is_empty() {
            return Err("an approval needs an identity".into());
        }
        if identity == contract.author() {
            return Err("the author cannot approve their own contract".into());
        }
        if !contract.verify() {
            return Err("the contract does not match its hash".into());
        }
        if self.is_rejected(contract) {
            return Err(
                "this version failed its spec review; write a corrected version for a new review"
                    .into(),
            );
        }
        self.records.push(Approval {
            role,
            identity: identity.into(),
            contract_hash: contract.hash().into(),
            at,
            decision,
            report: report.map(Into::into),
            back_translations: back.to_vec(),
        });
        Ok(self.records.last().unwrap())
    }

    /// A reviewer failed exactly this version.
    pub fn is_rejected(&self, contract: &Contract) -> bool {
        self.records
            .iter()
            .any(|a| a.contract_hash == contract.hash() && a.decision == Decision::Fail)
    }

    pub fn status(&self, contract: &Contract) -> Status {
        let valid = |role| {
            self.records
                .iter()
                .rfind(|a| {
                    a.role == role
                        && a.decision == Decision::Pass
                        && a.contract_hash == contract.hash()
                        && a.identity != contract.author()
                })
                .cloned()
        };
        let reviewer = valid(ApprovalRole::Reviewer);
        let user = valid(ApprovalRole::User);
        let stale = self
            .records
            .iter()
            .filter(|a| a.contract_hash != contract.hash() && a.decision == Decision::Pass)
            .cloned()
            .collect();
        let rejected = self
            .records
            .iter()
            .rfind(|a| a.contract_hash == contract.hash() && a.decision == Decision::Fail)
            .cloned();
        Status {
            approved: reviewer.is_some()
                && user.is_some()
                && rejected.is_none()
                && contract.verify(),
            reviewer,
            user,
            stale,
            rejected,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub approved: bool,
    pub reviewer: Option<Approval>,
    pub user: Option<Approval>,
    /// Approvals of other versions; shown, never counted.
    pub stale: Vec<Approval>,
    /// The failed review of exactly this version, if any.
    pub rejected: Option<Approval>,
}

/// The user's refusal of one contract version. It names the version by hash and
/// lives in its own log, so recording it never touches the contract or the
/// approvals; the reason is whatever the user chose to say.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decline {
    pub contract_hash: String,
    pub version: u32,
    pub identity: Identity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub at: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeclineLog {
    records: Vec<Decline>,
}
impl DeclineLog {
    pub fn records(&self) -> &[Decline] {
        &self.records
    }
    /// Appends the refusal of `contract` as it is now.
    pub fn decline(
        &mut self,
        contract: &Contract,
        identity: &str,
        reason: Option<&str>,
        at: u64,
    ) -> Result<&Decline, String> {
        if identity.trim().is_empty() {
            return Err("a decision needs an identity".into());
        }
        if !contract.verify() {
            return Err("the contract does not match its hash".into());
        }
        self.records.push(Decline {
            contract_hash: contract.hash().into(),
            version: contract.version(),
            identity: identity.into(),
            reason: reason
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .map(Into::into),
            at,
        });
        Ok(self.records.last().unwrap())
    }
    /// The latest refusal of exactly this version.
    pub fn latest(&self, contract: &Contract) -> Option<&Decline> {
        self.records
            .iter()
            .rfind(|d| d.contract_hash == contract.hash())
    }
}

/// Readable rule differences between two versions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RulesDiff {
    pub added: Vec<Rule>,
    pub removed: Vec<Rule>,
    /// `(old, new)` with the same id.
    pub changed: Vec<(Rule, Rule)>,
    /// Unified line diff, `-`/`+` prefixed.
    pub text: String,
}
impl RulesDiff {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }
}

pub fn rules_diff(old: &Contract, new: &Contract) -> RulesDiff {
    let mut diff = RulesDiff::default();
    for rule in new.rules() {
        match old.rules().iter().find(|r| r.id == rule.id) {
            None => diff.added.push(rule.clone()),
            Some(previous) if previous.text != rule.text => {
                diff.changed.push((previous.clone(), rule.clone()))
            }
            Some(_) => {}
        }
    }
    for rule in old.rules() {
        if !new.rules().iter().any(|r| r.id == rule.id) {
            diff.removed.push(rule.clone());
        }
    }
    let lines = |c: &Contract| {
        c.rules()
            .iter()
            .map(|r| format!("{}: {}\n", r.id, r.text))
            .collect::<String>()
    };
    let (before, after) = (lines(old), lines(new));
    let text_diff = similar::TextDiff::from_lines(&before, &after);
    for change in text_diff.iter_all_changes() {
        let sign = match change.tag() {
            similar::ChangeTag::Delete => "- ",
            similar::ChangeTag::Insert => "+ ",
            similar::ChangeTag::Equal => "  ",
        };
        diff.text.push_str(sign);
        diff.text.push_str(change.value());
        if !change.value().ends_with('\n') {
            diff.text.push('\n');
        }
    }
    diff
}
