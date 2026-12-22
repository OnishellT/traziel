//! The structured part of a spec (protocol `spec-v2`) that the contract
//! carries and its hash covers: classification and profile, the other
//! requirement tables, acceptance criteria, traceability, glossary and ADR
//! references. `lint` mirrors `workflow.py lint` for those rules, so a
//! contract that fails it cannot be approved.
//!
//! References are project-relative paths, never copies; callers list the
//! project files off the UI thread and pass the listing to
//! [`discover_references`].
use super::contract::{Contract, Requirement};
use crate::orchestration::validate_scope;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Complexity and risk levels (profiles.md).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Low,
    Medium,
    High,
}

/// Complexity picks the profile; risk sets the verification depth.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Profile {
    Small,
    Medium,
    Large,
}
impl Profile {
    pub fn for_complexity(complexity: Level) -> Self {
        match complexity {
            Level::Low => Self::Small,
            Level::Medium => Self::Medium,
            Level::High => Self::Large,
        }
    }
}

/// What profiles.md lists for complexity `low`, `medium` and `high`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Factors {
    pub modules: u32,
    pub tickets: u32,
    pub new_subsystem: bool,
    pub significant_dependencies: bool,
    pub unclear_architecture: bool,
}
impl Factors {
    pub fn complexity(&self) -> Level {
        if self.new_subsystem
            || self.significant_dependencies
            || self.unclear_architecture
            || self.tickets > 4
        {
            Level::High
        } else if self.modules > 1 || self.tickets > 1 {
            Level::Medium
        } else {
            Level::Low
        }
    }
}

/// Who plans and hands over the tickets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Planner {
    Orchestrator,
    /// SMALL: Trazo or the user hands the single ticket to a feature chat.
    TrazoOrUser,
}

/// What a profile and risk change in how the run is carried out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Consequences {
    pub planner: Planner,
    /// SMALL has one feature chat; others run independent tickets in parallel.
    pub max_parallel: Option<u32>,
    /// Integration verification is also required for one ticket.
    pub integration_always: bool,
    /// The integration record must be system level.
    pub system_integration: bool,
    pub isolated_worktrees: bool,
    /// Every `S` requirement traces a `security-review` check.
    pub security_review: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Classification {
    pub complexity: Level,
    pub risk: Level,
    pub profile: Profile,
    pub complexity_reason: String,
    pub risk_reason: String,
}
impl Classification {
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.complexity_reason.trim().is_empty() || self.risk_reason.trim().is_empty() {
            out.push("classification needs a reason for the complexity and for the risk".into());
        }
        if self.profile < Profile::for_complexity(self.complexity) {
            out.push(format!(
                "profile {:?} is too small for {:?} complexity (the profile follows complexity)",
                self.profile, self.complexity
            ));
        }
        out
    }

    pub fn consequences(&self) -> Consequences {
        Consequences {
            planner: if self.profile == Profile::Small {
                Planner::TrazoOrUser
            } else {
                Planner::Orchestrator
            },
            max_parallel: (self.profile == Profile::Small).then_some(1),
            integration_always: self.profile != Profile::Small || self.risk == Level::High,
            system_integration: self.profile == Profile::Large || self.risk == Level::High,
            isolated_worktrees: self.profile == Profile::Large,
            security_review: self.risk == Level::High,
        }
    }

    /// Integration verification applies with more than one ticket, MEDIUM or
    /// LARGE, or high risk.
    pub fn integration_required(&self, tickets: usize) -> bool {
        tickets > 1 || self.consequences().integration_always
    }

    /// The concurrency limit: the configured one, capped by the profile.
    pub fn parallel_limit(&self, configured: u32) -> u32 {
        self.consequences()
            .max_parallel
            .map_or(configured, |cap| cap.min(configured))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefKind {
    Glossary,
    Adr,
}

/// A glossary or ADR the work reuses, by project-relative path.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Reference {
    pub kind: RefKind,
    pub path: String,
}
impl Reference {
    pub fn new(kind: RefKind, path: &str) -> Result<Self, String> {
        validate_scope(path)?;
        if path == "." {
            return Err("A reference names a file, not the whole project.".into());
        }
        Ok(Self {
            kind,
            path: path.into(),
        })
    }
    pub fn label(&self) -> String {
        let kind = match self.kind {
            RefKind::Glossary => "glossary",
            RefKind::Adr => "adr",
        };
        format!("{kind} {}", self.path)
    }
}

/// Picks the glossary and the ADRs out of a project file listing
/// (project-relative paths). The caller reads the directory off the UI thread.
pub fn discover_references(files: &[String]) -> Vec<Reference> {
    let mut out: Vec<Reference> = files
        .iter()
        .filter_map(|file| {
            let path = std::path::Path::new(file);
            let name = path.file_name()?.to_str()?;
            let in_adr = path
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("adr"));
            let kind = if name.eq_ignore_ascii_case("GLOSSARY.md") {
                RefKind::Glossary
            } else if in_adr
                && name.ends_with(".md")
                && name.starts_with(|c: char| c.is_ascii_digit())
            {
                RefKind::Adr
            } else {
                return None;
            };
            Reference::new(kind, file).ok()
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// A performance budget: a `P` row with a number and a unit.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Budget {
    pub id: String,
    pub text: String,
    pub value: u64,
    pub unit: String,
    pub source: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CriterionKind {
    Positive,
    Negative,
    Boundary,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Criterion {
    pub id: String,
    pub requirements: Vec<String>,
    pub kind: CriterionKind,
    pub given: String,
    pub when: String,
    pub then: String,
}

/// How strongly a requirement must be backed. `model` and `proof` rows have a
/// formal statement the independent spec reviewer back-translates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assurance {
    pub requirement: String,
    pub level: super::formal::Level,
    /// The formal statement itself (or the path of the pinned file).
    #[serde(default)]
    pub statement: String,
}
impl Assurance {
    /// Whether the spec reviewer must restate this row in plain language.
    pub fn needs_back_translation(&self) -> bool {
        matches!(
            self.level,
            super::formal::Level::Model | super::formal::Level::Proof
        )
    }
}

/// One traceability row: requirement -> acceptance criteria -> checks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trace {
    pub requirement: String,
    pub acceptance: Vec<String>,
    pub checks: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Spec {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub classification: Option<Classification>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub security: Vec<Requirement>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub budgets: Vec<Budget>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub maintainability: Vec<Requirement>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub invariants: Vec<Requirement>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub acceptance: Vec<Criterion>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub traceability: Vec<Trace>,
    /// Requirements with an assurance level above plain tests.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub assurance: Vec<Assurance>,
    /// Assumptions made explicit during discovery; a requirement resting on
    /// one must be confirmed (`user`, `decision`…) before approval.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<Reference>,
}
impl Spec {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
    /// Every ID the spec defines, in table order.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        let rows = [&self.security, &self.maintainability, &self.invariants];
        rows.into_iter()
            .flatten()
            .map(|r| r.id.as_str())
            .chain(self.budgets.iter().map(|b| b.id.as_str()))
            .chain(self.acceptance.iter().map(|a| a.id.as_str()))
    }
}

/// Lint strictness: a draft may rest on assumptions, an approval may not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Draft,
    Approval,
}

const SOURCES: [&str; 5] = ["user", "convention", "standard", "assumption", "decision"];

/// The kinds a `Source` cell names (`user; assumption (why)`), or why it is
/// invalid. Semicolons inside parentheses do not split.
pub fn source_kinds(source: &str) -> Result<Vec<&'static str>, String> {
    let (mut segments, mut depth, mut start) = (Vec::new(), 0i32, 0);
    for (i, ch) in source.char_indices() {
        depth += i32::from(ch == '(') - i32::from(ch == ')');
        if ch == ';' && depth <= 0 {
            segments.push(&source[start..i]);
            start = i + 1;
        }
    }
    segments.push(&source[start..]);
    segments
        .iter()
        .map(|s| {
            let word: String = s
                .trim()
                .chars()
                .take_while(char::is_ascii_alphabetic)
                .collect();
            SOURCES
                .iter()
                .find(|k| **k == word.to_ascii_lowercase())
                .copied()
                .ok_or_else(|| {
                    format!(
                        "Source '{source}' must start with one of {}",
                        SOURCES.join(", ")
                    )
                })
        })
        .collect()
}

fn id_matches(id: &str, prefix: &str) -> bool {
    id.strip_prefix(prefix)
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Requirement rows as `(id, prefix, source)`.
pub(super) fn rows(contract: &Contract) -> Vec<(&str, &'static str, &str)> {
    let spec = &contract.body().spec;
    fn table<'a>(
        rows: &'a [Requirement],
        prefix: &'static str,
    ) -> impl Iterator<Item = (&'a str, &'static str, &'a str)> {
        rows.iter()
            .map(move |r| (r.id.as_str(), prefix, r.source.as_str()))
    }
    let mut out: Vec<_> = table(&contract.body().requirements, "R").collect();
    out.extend(table(&spec.security, "S"));
    out.extend(
        spec.budgets
            .iter()
            .map(|b| (b.id.as_str(), "P", b.source.as_str())),
    );
    out.extend(table(&spec.maintainability, "M"));
    out.extend(table(&spec.invariants, "I"));
    out
}

fn lint_requirements(contract: &Contract, stage: Stage, out: &mut Vec<String>) {
    let spec = &contract.body().spec;
    let mut seen = BTreeSet::new();
    for (id, prefix, source) in rows(contract) {
        if !id_matches(id, prefix) {
            out.push(format!(
                "{id}: a {prefix} requirement needs an ID like {prefix}1"
            ));
        }
        if !seen.insert(id) {
            out.push(format!("requirement {id} defined twice"));
        }
        match source_kinds(source) {
            Err(why) => out.push(format!("{id}: {why}")),
            Ok(kinds) if stage == Stage::Approval && kinds.contains(&"assumption") => out
                .push(format!(
                    "{id}: an assumption source is only allowed in a draft; confirm it with the user"
                )),
            Ok(_) => {}
        }
    }
    for b in &spec.budgets {
        if b.value == 0 || b.unit.trim().is_empty() {
            out.push(format!(
                "{}: a performance budget needs a number above zero and a unit",
                b.id
            ));
        }
    }
    if contract.body().requirements.is_empty() {
        out.push("no functional requirement (R1…)".into());
    }
}

fn lint_acceptance(contract: &Contract, defined: &BTreeSet<&str>, out: &mut Vec<String>) {
    let acceptance = &contract.body().spec.acceptance;
    if acceptance.is_empty() {
        out.push("no acceptance criteria (AC1…)".into());
        return;
    }
    let has = |kind: CriterionKind| acceptance.iter().any(|a| a.kind == kind);
    if !has(CriterionKind::Positive)
        || !(has(CriterionKind::Negative) || has(CriterionKind::Boundary))
    {
        out.push("acceptance criteria need a positive and a negative or boundary scenario".into());
    }
    for a in acceptance {
        if !id_matches(&a.id, "AC") {
            out.push(format!(
                "{}: an acceptance criterion needs an ID like AC1",
                a.id
            ));
        }
        if a.requirements.is_empty() {
            out.push(format!("{} cites no requirement", a.id));
        }
        for r in a
            .requirements
            .iter()
            .filter(|r| !defined.contains(r.as_str()))
        {
            out.push(format!("{} refers to undefined requirement {r}", a.id));
        }
        if [&a.given, &a.when, &a.then]
            .iter()
            .any(|s| s.trim().is_empty())
        {
            out.push(format!("{} is not in Given/When/Then form", a.id));
        }
    }
}

fn lint_traceability(contract: &Contract, defined: &BTreeSet<&str>, out: &mut Vec<String>) {
    let spec = &contract.body().spec;
    let rows: BTreeMap<&str, &Trace> = spec
        .traceability
        .iter()
        .map(|t| (t.requirement.as_str(), t))
        .collect();
    let acs: BTreeMap<&str, &Criterion> =
        spec.acceptance.iter().map(|a| (a.id.as_str(), a)).collect();
    let mut listed = BTreeSet::new();
    for t in &spec.traceability {
        listed.extend(t.acceptance.iter().map(String::as_str));
    }
    for id in defined.iter().filter(|id| !id.starts_with("AC")) {
        let Some(row) = rows.get(id) else {
            out.push(format!("requirement {id} missing from the traceability"));
            continue;
        };
        if row.checks.iter().all(|c| c.trim().is_empty()) {
            out.push(format!("requirement {id} has no check in the traceability"));
        }
        for a in row
            .acceptance
            .iter()
            .filter(|a| !acs.contains_key(a.as_str()))
        {
            out.push(format!("{id} refers to undefined {a}"));
        }
        let cited = row.acceptance.iter().any(|a| {
            acs.get(a.as_str())
                .is_some_and(|c| c.requirements.iter().any(|r| r == id))
        });
        if !cited {
            out.push(format!(
                "requirement {id} names no existing acceptance criterion that references it"
            ));
        }
    }
    for t in &spec.traceability {
        if !defined.contains(t.requirement.as_str()) {
            out.push(format!(
                "traceability row for unknown requirement {}",
                t.requirement
            ));
        }
    }
    for a in acs.keys().filter(|a| !listed.contains(*a)) {
        out.push(format!("{a} appears in no traceability row"));
    }
}

fn lint_risk(contract: &Contract, out: &mut Vec<String>) {
    let spec = &contract.body().spec;
    let Some(class) = &spec.classification else {
        return;
    };
    if !class.consequences().security_review {
        return;
    }
    if spec.security.is_empty() {
        out.push("high risk needs security requirements (S1…)".into());
    }
    for s in &spec.security {
        let traced = spec
            .traceability
            .iter()
            .any(|t| t.requirement == s.id && t.checks.iter().any(|c| c == "security-review"));
        if !traced {
            out.push(format!(
                "high risk: {} needs a security-review check in the traceability",
                s.id
            ));
        }
    }
}

/// Everything that keeps this contract from being approved; empty when clean.
pub fn lint(contract: &Contract, stage: Stage) -> Vec<String> {
    let spec = &contract.body().spec;
    let mut out = Vec::new();
    if contract.request_text().trim().is_empty() {
        out.push("the original request is empty".into());
    }
    match &spec.classification {
        None => out.push("the spec has no classification (complexity, risk, profile)".into()),
        Some(c) => out.extend(c.problems()),
    }
    lint_requirements(contract, stage, &mut out);
    let defined: BTreeSet<&str> = rows(contract)
        .into_iter()
        .map(|(id, ..)| id)
        .chain(spec.acceptance.iter().map(|a| a.id.as_str()))
        .collect();
    let requirements: BTreeSet<&str> = defined
        .iter()
        .copied()
        .filter(|id| !id.starts_with("AC"))
        .collect();
    lint_acceptance(contract, &requirements, &mut out);
    lint_traceability(contract, &defined, &mut out);
    lint_risk(contract, &mut out);
    for a in &spec.assurance {
        if !requirements.contains(a.requirement.as_str()) {
            out.push(format!(
                "assurance refers to undefined requirement {}",
                a.requirement
            ));
        }
        if a.needs_back_translation() && a.statement.trim().is_empty() {
            out.push(format!(
                "{} is a model or proof row and needs its formal statement",
                a.requirement
            ));
        }
    }
    for r in &spec.references {
        if let Err(why) = Reference::new(r.kind, &r.path) {
            out.push(why);
        }
    }
    out
}
