//! What a role's chat receives for one ticket: the task, the rules that apply,
//! what changed and what failed. Everything else goes by path or ID.
use super::contract::Contract;
use super::engine::State;
use super::facts::Facts;
use super::measure::Measure;
use super::retry;
use super::settings::Role;
use super::ticket::Status;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub role: Role,
    pub ticket: String,
    pub task: String,
    pub scope: Vec<String>,
    /// `ID: text` of the requirements and rules this ticket covers.
    pub rules: Vec<String>,
    pub changes: Vec<String>,
    /// What the direct dependencies changed, as bounded summaries. Nothing
    /// else a finished ticket reported travels with this one.
    pub dependencies: Vec<String>,
    pub errors: Vec<String>,
    /// A fix starts from a defect that is reproduced first: what the check
    /// run before any change said, and what to do about it.
    pub fix: Vec<String>,
    /// Paths and IDs to fetch on demand.
    pub references: Vec<String>,
    /// What the ticket may spend and how its reports are bounded.
    pub limits: Vec<String>,
    /// Reports of indirect dependencies the pack points to by path.
    pub reports_referenced: usize,
}

const NO_REPORT: &str = "it left no report";

/// A failure as a retry is told it: the lines that matter, not the log.
pub const ERROR_LINES: usize = 8;
pub const ERROR_CHARS: usize = 800;
/// The most files a retry is told changed since the previous attempt.
const DIFF_FILES: usize = 20;

/// Replies are short summaries with links; detail goes in files.
pub const REPORT_MAX_LINES: usize = 10;

/// The most characters a report summary may have, however many lines: one
/// line of 12,000 characters is not a short summary either.
pub const REPORT_MAX_CHARS: usize = 1_500;

/// A subagent or feature report must stay within [`REPORT_MAX_LINES`] and
/// [`REPORT_MAX_CHARS`].
pub fn check_report(text: &str) -> Result<(), String> {
    let lines = text.lines().filter(|l| !l.trim().is_empty()).count();
    if lines > REPORT_MAX_LINES {
        return Err(format!(
            "The report has {lines} lines; keep it to {REPORT_MAX_LINES} and put detail in a file."
        ));
    }
    let chars = text.trim().chars().count();
    if chars > REPORT_MAX_CHARS {
        return Err(format!(
            "The report has {chars} characters; keep it to {REPORT_MAX_CHARS} and put detail in a file."
        ));
    }
    Ok(())
}

/// The part of a report that goes into the context: at most
/// [`REPORT_MAX_LINES`] lines and [`REPORT_MAX_CHARS`] characters, and the
/// text unchanged when it already fits. The caller stores the full report and
/// references it.
pub fn summarize(text: &str) -> String {
    bounded(text, REPORT_MAX_LINES, REPORT_MAX_CHARS)
}

/// `text` cut to `max_lines` non-empty lines and `max_chars` characters, with
/// a mark where it was cut; unchanged (trimmed) when it fits.
pub fn bounded(text: &str, max_lines: usize, max_chars: usize) -> String {
    let lines = text.lines().filter(|l| !l.trim().is_empty()).count();
    if lines <= max_lines && text.trim().chars().count() <= max_chars {
        return text.trim().to_string();
    }
    let mut out = String::new();
    // One character stays free for the mark that says it was cut.
    let mut room = max_chars - 1;
    for line in text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .take(max_lines)
    {
        if room == 0 {
            break;
        }
        let line = line.trim_end();
        if !out.is_empty() {
            out.push('\n');
            room = room.saturating_sub(1);
        }
        let take = line.chars().count().min(room);
        out.extend(line.chars().take(take));
        room -= take;
        if take < line.chars().count() {
            out.push('\u{2026}');
            break;
        }
    }
    if out.chars().count() < text.trim().chars().count() && !out.ends_with('\u{2026}') {
        out.push('\u{2026}');
    }
    out
}

/// Keeps a full report in a file of the run and says where. `None` when the
/// store has no folder or the file cannot be written.
pub fn keep_report(
    data_dir: &std::path::Path,
    run: &str,
    id: &str,
    report: &str,
) -> Option<std::path::PathBuf> {
    let dir = super::checks::run_dir(data_dir, run).join("reports");
    let safe: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    let hash = super::sha256(report.as_bytes());
    let path = dir.join(format!(
        "{safe}-{}.txt",
        &hash.trim_start_matches("sha256:")[..12]
    ));
    std::fs::create_dir_all(&dir).ok()?;
    std::fs::write(&path, report).ok()?;
    Some(path)
}

/// Tickets `direct` depend on, transitively, without the direct ones.
pub fn indirect<'a>(
    direct: &[String],
    parents: impl Fn(&str) -> Option<&'a [String]>,
) -> Vec<String> {
    let mut seen: Vec<String> = direct.to_vec();
    let mut queue: Vec<String> = direct.to_vec();
    let mut out = Vec::new();
    while let Some(id) = queue.pop() {
        for parent in parents(&id).unwrap_or_default() {
            if !seen.contains(parent) {
                seen.push(parent.clone());
                queue.push(parent.clone());
                out.push(parent.clone());
            }
        }
    }
    out.sort();
    out
}

pub fn package(
    state: &State,
    contract: Option<&Contract>,
    ticket: &str,
    role: Role,
) -> Result<Package, String> {
    package_with(state, contract, ticket, role, &Facts::default())
}

/// [`package`], with what earlier runs of the project recorded.
pub fn package_with(
    state: &State,
    contract: Option<&Contract>,
    ticket: &str,
    role: Role,
    facts: &Facts,
) -> Result<Package, String> {
    let t = state
        .ticket(ticket)
        .ok_or_else(|| format!("Unknown ticket {ticket}."))?;
    let wanted = |id: &str| t.spec.requirements.iter().any(|r| r == id);
    let mut rules = Vec::new();
    let mut references = Vec::new();
    if let Some(contract) = contract {
        for r in &contract.body().requirements {
            if wanted(&r.id) {
                rules.push(format!("{}: {}", r.id, r.text));
            }
        }
        for r in contract.rules() {
            if wanted(&r.id) {
                rules.push(format!("{}: {}", r.id, r.text));
            }
        }
        references.push(format!(
            "contract {} v{} ({})",
            contract.request_id(),
            contract.version(),
            contract.hash()
        ));
        // Glossary and ADRs travel as project-relative paths, never as copies.
        references.extend(contract.body().spec.references.iter().map(|r| r.label()));
    }
    for id in &t.spec.requirements {
        if !rules.iter().any(|r| r.starts_with(&format!("{id}:"))) {
            references.push(format!("requirement {id}"));
        }
    }
    let mut dependencies = Vec::new();
    for dep in &t.spec.depends_on {
        let found = state.ticket(dep);
        let status = found.map_or("unknown", |d| d.status.column());
        references.push(format!("ticket {dep} ({status})"));
        // Only the implementer builds on what a dependency changed; the
        // verifier judges this ticket's own version.
        if role != Role::Implement {
            continue;
        }
        if let Some(d) = found {
            let handover = d.handover.as_ref();
            let text = handover
                .map(|h| h.summary.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or(NO_REPORT);
            dependencies.push(format!(
                "{dep} {} ({status}):\n  {}",
                d.spec.title,
                text.replace('\n', "\n  ")
            ));
            if let Some(path) = handover.and_then(|h| h.report.as_ref()) {
                references.push(format!("full report of {dep}: {path}"));
            }
        }
    }
    // Reports further up the chain are not repeated, only pointed to.
    let mut reports_referenced = 0;
    if role == Role::Implement {
        let far = indirect(&t.spec.depends_on, |id| {
            state.ticket(id).map(|d| d.spec.depends_on.as_slice())
        });
        for id in far {
            if let Some(path) = state
                .ticket(&id)
                .and_then(|d| d.handover.as_ref())
                .and_then(|h| h.report.as_ref())
            {
                references.push(format!("report of {id} (indirect dependency): {path}"));
                reports_referenced += 1;
            }
        }
    }
    references.extend(facts.references(t, role));
    if let Some(jira) = &t.jira {
        references.push(format!("jira {} at {}", jira.key, jira.origin));
    }
    // The newest failure and how often it repeated, not every attempt's log;
    // the rest stays in the ticket's history.
    let mut pass_notes = Vec::new();
    let mut errors: Vec<String> = t
        .errors
        .iter()
        .filter(|e| !e.starts_with("attempt "))
        .cloned()
        .collect();
    if let Some(latest) = retry::latest_failure(&t.errors) {
        let mut text = bounded(&latest.text, ERROR_LINES, ERROR_CHARS);
        if latest.repeats > 0 {
            text += &format!(
                "\n(the same failure happened in the {} attempt(s) before: nothing new)",
                latest.repeats
            );
        }
        if latest.earlier > 0 {
            text += &format!(
                "\n({} earlier, different failure(s) are in the ticket's history)",
                latest.earlier
            );
        }
        errors.push(text);
    }
    for (id, record) in &t.checks {
        if let Some(evidence) = &record.evidence {
            references.push(format!("evidence {id}: {evidence}"));
        }
        // A pass that says it fixed a test that failed before is a result to keep.
        if record.outcome == super::ticket::Outcome::Pass {
            if let Some(summary) = &record.summary {
                pass_notes.push(format!("check {id}: {summary}"));
            }
        }
        if !matches!(
            record.outcome,
            super::ticket::Outcome::Pass | super::ticket::Outcome::NotApplicable
        ) {
            errors.push(format!(
                "check {id} {}{}",
                record.outcome.label(),
                record
                    .summary
                    .as_ref()
                    .map(|s| format!(": {s}"))
                    .unwrap_or_default()
            ));
        }
    }
    let mut changes = t.changes.clone();
    if let Some(diff) = &t.scope_diff {
        changes.push(if diff.is_empty() {
            "no file in the scope changed since the previous handed-in version".to_string()
        } else {
            let more = diff.len().saturating_sub(DIFF_FILES);
            format!(
                "since the previous handed-in version: {}{}",
                diff.iter()
                    .take(DIFF_FILES)
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join("; "),
                if more > 0 {
                    format!(" (+{more} more)")
                } else {
                    String::new()
                }
            )
        });
    }
    changes.extend(pass_notes);
    if role == Role::Review {
        if let Some(fp) = t.fingerprint() {
            changes.push(format!("version under review: {fp}"));
        }
        let mandatory: Vec<&str> = t
            .spec
            .checks
            .iter()
            .filter(|c| c.mandatory)
            .map(|c| c.id.as_str())
            .collect();
        if !mandatory.is_empty() {
            rules.push(format!("mandatory checks: {}", mandatory.join(", ")));
        }
    }
    if t.status == Status::Blocked {
        if let Some(reason) = &t.blocked {
            errors.push(format!("blocked: {reason}"));
        }
    }
    let mut limits = vec![format!(
        "report back in at most {REPORT_MAX_LINES} lines; paths and IDs, not copies"
    )];
    let budget = &t.budget;
    if let Some(n) = budget.retries {
        limits.push(format!("retries: {n}"));
    }
    if let Some(n) = budget.minutes {
        limits.push(format!("wall time: {n} minutes"));
    }
    if let Some(n) = budget.subagents {
        limits.push(format!("implementation subagents: {n}"));
    }
    let fix = if role == Role::Implement && super::facts::is_bug_fix(t) {
        super::reproduce::instructions(t)
    } else {
        Vec::new()
    };
    Ok(Package {
        role,
        ticket: ticket.into(),
        task: format!("{}\n\n{}", t.spec.title, t.spec.body).trim().into(),
        scope: t.spec.scope.clone(),
        rules,
        changes,
        dependencies,
        errors,
        fix,
        references,
        limits,
        reports_referenced,
    })
}

impl Package {
    pub fn to_prompt(&self) -> String {
        let section = |title: &str, items: &[String]| {
            if items.is_empty() {
                String::new()
            } else {
                format!(
                    "\n\n{title}:\n{}",
                    items
                        .iter()
                        .map(|i| format!("- {i}"))
                        .collect::<Vec<_>>()
                        .join("\n")
                )
            }
        };
        format!(
            "Ticket {}\n{}\n\nScope: {}{}{}{}{}{}{}{}",
            self.ticket,
            self.task,
            self.scope.join(", "),
            section("Rules", &self.rules),
            section("Changes", &self.changes),
            section(
                "Direct dependencies (what they changed)",
                &self.dependencies
            ),
            section("Errors", &self.errors),
            section("Fix protocol", &self.fix),
            section("Fetch on demand", &self.references),
            section("Limits", &self.limits),
        )
    }

    /// What this prompt carries of other tickets' reports.
    pub fn measure(&self, prompt: &str) -> Measure {
        let included: Vec<&str> = self
            .dependencies
            .iter()
            .filter(|d| !d.ends_with(NO_REPORT))
            .map(String::as_str)
            .collect();
        Measure::of(prompt, &included, self.reports_referenced)
    }
}
