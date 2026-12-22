//! Delivery report, rendered only from the stored state (no model involved).
use super::checks::{verdict_detail, CaseState, HistoryEntry, Registry, Scope};
use super::delivery::{Review, PUBLISH_ACTIONS};
use super::engine::{CoverState, IntentState, Resolution, State};
use super::ticket::{Outcome, Status};
use std::fmt::Write;

pub fn render(state: &State) -> String {
    render_with(state, None, None)
}

/// The whole delivery report: events, test runs, and the review of what is
/// covered, who verified, the formal rules, the documents and what blocks.
pub fn render_review(state: &State, registry: &Registry, review: &Review) -> String {
    render_with(state, Some(registry), Some(review))
}

/// What a person coming back to the run needs first, worked out from the
/// stored tickets alone: which ticket waits for a decision (the one that holds
/// back the most others first), what can continue now, and what is still
/// running. Empty when nothing is open.
pub fn resume(state: &State) -> Vec<String> {
    let waiting_on = |id: &str| state.held_back(id);
    let mut out = Vec::new();
    let mut needs = state.needs_user();
    needs.sort_by_key(|(id, _)| std::cmp::Reverse(waiting_on(id)));
    for (id, why) in needs {
        let held = waiting_on(id);
        out.push(format!(
            "Decision needed: {id}, {why}{}",
            if held > 0 {
                format!(" (holds back {held} more)")
            } else {
                String::new()
            }
        ));
    }
    let ready: Vec<&str> = state
        .tickets
        .iter()
        .filter(|t| t.status == Status::Pending && state.waiting_on(t.id()).is_empty())
        .map(|t| t.id())
        .collect();
    if !ready.is_empty() {
        out.push(format!("Can continue now: {}", ready.join(", ")));
    }
    let running: Vec<&str> = state
        .tickets
        .iter()
        .filter(|t| matches!(t.status, Status::InProgress | Status::InReview))
        .map(|t| t.id())
        .collect();
    if !running.is_empty() {
        out.push(format!("In progress or in review: {}", running.join(", ")));
    }
    out
}

fn render_with(state: &State, registry: Option<&Registry>, review: Option<&Review>) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# Delivery report: run {}", state.run);
    let _ = writeln!(out);
    let _ = writeln!(out, "- Request: {}", state.request_id);
    let _ = writeln!(out, "- Project: {}", state.project);
    let phase = state.phase.map_or("not started".to_string(), |p| {
        format!("{} (step {})", p.label(), p.step())
    });
    let _ = writeln!(out, "- Phase: {phase}");
    let _ = writeln!(
        out,
        "- Contract: {}",
        state.approved_hash.as_deref().unwrap_or("not approved")
    );
    if let Some(reason) = &state.cancelled {
        let _ = writeln!(out, "- Cancelled: {reason}");
    }
    let _ = writeln!(
        out,
        "- Accepted: {}",
        state
            .accepted_at
            .map_or("no".to_string(), |at| format!("yes, {}", when(at)))
    );

    let standing = resume(state);
    if !standing.is_empty() {
        let _ = writeln!(out, "\n## Where it stands\n");
        for line in standing {
            let _ = writeln!(out, "- {line}");
        }
    }

    let _ = writeln!(out, "\n## Discovery\n");
    if state.questions.is_empty() {
        let _ = writeln!(out, "No questions were needed.");
    }
    for q in &state.questions {
        let how = match &q.resolution {
            Some(Resolution::Answered { answer, by, .. }) => format!("answered by {by}: {answer}"),
            Some(Resolution::Assumed { assumption, by, .. }) => {
                format!("assumed by {by}: {assumption}")
            }
            None => "open".to_string(),
        };
        let _ = writeln!(out, "- {} {} ({how})", q.id, q.text);
    }
    if !state.rejected.is_empty() {
        let _ = writeln!(
            out,
            "\nVersions that failed spec review: {}.",
            state.rejected.join(", ")
        );
    }

    let _ = writeln!(out, "\n## Tickets\n");
    let _ = writeln!(
        out,
        "| Ticket | Status | Attempts | Verified by | Checks | Jira |"
    );
    let _ = writeln!(out, "|---|---|---|---|---|---|");
    for t in &state.tickets {
        let checks = t
            .spec
            .checks
            .iter()
            .map(|c| {
                let result = t.checks.get(&c.id).map_or("pending", |r| r.outcome.label());
                format!(
                    "{} {}{}",
                    c.id,
                    result,
                    if c.mandatory { "" } else { " (optional)" }
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        let jira = t
            .jira
            .as_ref()
            .map_or("—".to_string(), |j| format!("{} (status in Jira)", j.key));
        let _ = writeln!(
            out,
            "| {} — {} | {}{} | {} | {} | {} | {} |",
            t.id(),
            cell(&t.spec.title),
            t.status.column(),
            if t.paused.is_some() { " (paused)" } else { "" },
            t.attempts,
            t.closed_by.as_deref().unwrap_or("—"),
            if checks.is_empty() {
                "—".into()
            } else {
                checks
            },
            jira
        );
    }

    let mut failures = Vec::new();
    for t in &state.tickets {
        for e in &t.errors {
            failures.push(format!("{}: {e}", t.id()));
        }
        if let (Status::Blocked, Some(reason)) = (t.status, &t.blocked) {
            failures.push(format!("{} blocked: {reason}", t.id()));
        }
        if let Some(e) = &t.escalation {
            failures.push(format!("{} waits for your decision: {}", t.id(), e.reason));
        }
        if let (Status::Cancelled, Some(reason)) = (t.status, &t.cancelled) {
            failures.push(format!("{} cancelled: {reason}", t.id()));
        }
        for (id, r) in &t.checks {
            if let Some(j) = &r.justification {
                failures.push(format!("{} {id} NOT_APPLICABLE: {j}", t.id()));
            }
        }
    }
    for (key, (decision, _)) in &state.decisions {
        let ticket = key.split_once('@').map_or(key.as_str(), |(t, _)| t);
        failures.push(format!(
            "{ticket}: you {} after it needed you",
            decision.label()
        ));
    }
    for r in state.intents.values() {
        if let IntentState::Failed { error } = &r.state {
            failures.push(format!("{} failed: {error}", r.intent.key()));
        }
    }
    if let Some(registry) = registry {
        for entry in &registry.history {
            if !matches!(entry.state, CaseState::Fail | CaseState::Blocked) {
                continue;
            }
            let later = registry
                .history
                .iter()
                .filter(|h| {
                    h.check == entry.check && h.ticket == entry.ticket && h.attempt > entry.attempt
                })
                .find(|h| h.state == CaseState::Pass);
            failures.push(format!(
                "check {}{} attempt {} {}{}{}; {}",
                owner(&entry.ticket),
                entry.check,
                entry.attempt,
                state_text(entry.state),
                why_text(entry_detail(entry)),
                if entry.failed.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", entry.failed.join(", "))
                },
                match later {
                    Some(l) => format!("PASS at attempt {} ({})", l.attempt, scope_text(&l.scope)),
                    None => "not passing since".to_string(),
                }
            ));
        }
    }
    let _ = writeln!(out, "\n## Failures, retries and exceptions\n");
    if failures.is_empty() {
        let _ = writeln!(out, "None recorded.");
    }
    for f in failures {
        let _ = writeln!(out, "- {f}");
    }

    if let Some(registry) = registry {
        test_runs(&mut out, registry);
    }

    let _ = writeln!(out, "\n## Invalidations\n");
    if state.invalidations.is_empty() {
        let _ = writeln!(out, "None recorded.");
    }
    for (at, list) in &state.invalidations {
        for inv in list {
            let _ = writeln!(
                out,
                "- {}: {} — {}",
                when(*at),
                inv.ticket,
                inv.reason.describe()
            );
        }
    }

    let _ = writeln!(out, "\n## Integration\n");
    match (&state.integration, state.integration_applies()) {
        (Some(v), _) => {
            let _ = writeln!(
                out,
                "{} by {} on {}{}",
                if v.pass { "PASS" } else { "FAIL" },
                v.verifier,
                v.fingerprint,
                if v.fingerprint == state.integration_fingerprint() {
                    ""
                } else {
                    " (stale)"
                }
            );
        }
        (None, true) => {
            let _ = writeln!(out, "Required, not verified.");
        }
        (None, false) => {
            let _ = writeln!(out, "Not applicable (single ticket).");
        }
    }

    if let Some(review) = review {
        review_sections(&mut out, review);
    }

    let _ = writeln!(out, "\n## Publication\n");
    if state.publications.is_empty() {
        let _ = writeln!(
            out,
            "Nothing published. Commit, push or pull request each need your explicit authorization."
        );
    }
    for p in &state.publications {
        let _ = writeln!(
            out,
            "- {} authorized by {} at {}",
            p.action,
            p.identity,
            when(p.at)
        );
    }
    out
}

/// A stored time (ms since the epoch) as a date, in UTC.
fn when(ms: u64) -> String {
    i64::try_from(ms)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map_or_else(
            || ms.to_string(),
            |d| d.format("%Y-%m-%d %H:%M UTC").to_string(),
        )
}

fn scope_text(scope: &Scope) -> String {
    match scope {
        Scope::All => "whole check".into(),
        Scope::Case(name) => format!("repeat of {name}"),
        Scope::Group(name) => format!("whole check again, for {name}"),
    }
}

fn state_text(state: CaseState) -> String {
    state.label().to_uppercase()
}

/// " (stopped at the time limit; 0 executed)": why the state is what it is,
/// when the process or the completeness is the reason. The same words the
/// test grid shows.
fn why_text(detail: Option<String>) -> String {
    detail.map_or(String::new(), |d| format!(" [{d}]"))
}

fn entry_detail(entry: &HistoryEntry) -> Option<String> {
    verdict_detail(entry.ended, entry.incomplete.as_deref(), false)
}

/// "ticket/" in front of a check id, or nothing outside a ticket.
fn owner(ticket: &str) -> String {
    if ticket.is_empty() {
        String::new()
    } else {
        format!("{ticket}/")
    }
}

fn reused_text(reused: bool, from: Option<&str>) -> String {
    match (reused, from) {
        (false, _) => String::new(),
        (true, Some(from)) => format!(", reused from {from}"),
        (true, None) => ", reused".into(),
    }
}

fn test_runs(out: &mut String, registry: &Registry) {
    let _ = writeln!(out, "\n## Test runs\n");
    if registry.checks.is_empty() {
        let _ = writeln!(out, "No test was run.");
        return;
    }
    for run in registry.checks.values() {
        let id = &run.check;
        let counts = run.counts();
        let of = |s: CaseState| counts.get(&s).copied().unwrap_or(0);
        let _ = writeln!(
            out,
            "- {}{id}{}: latest {}{}{} at attempt {} ({}); {} passed, {} failed, {} blocked, {} skipped, {} cancelled; evidence {}",
            owner(&run.ticket),
            if run.mandatory { " (mandatory)" } else { "" },
            state_text(run.state),
            why_text(run.detail()),
            reused_text(run.reused, run.reused_from.as_deref()),
            run.attempt,
            scope_text(&run.scope),
            of(CaseState::Pass),
            of(CaseState::Fail),
            of(CaseState::Blocked),
            of(CaseState::Skipped),
            of(CaseState::Cancelled),
            run.evidence.display()
        );
        for entry in registry
            .history
            .iter()
            .filter(|h| h.check == run.check && h.ticket == run.ticket)
        {
            let _ = writeln!(
                out,
                "  - attempt {}: {}{}{} ({}){}{}",
                entry.attempt,
                state_text(entry.state),
                why_text(entry_detail(entry)),
                if entry.reused { ", reused" } else { "" },
                scope_text(&entry.scope),
                if entry.failed.is_empty() {
                    String::new()
                } else {
                    format!(": {}", entry.failed.join(", "))
                },
                if entry.evidence == run.evidence {
                    String::new()
                } else {
                    format!(" [{}]", entry.evidence.display())
                }
            );
        }
    }
}

fn outcome_text(outcome: Option<Outcome>) -> &'static str {
    outcome.map_or("not run", Outcome::label)
}

fn cell(text: &str) -> String {
    text.replace('|', "/").replace('\n', " ")
}

/// The sections that come from the review data, so the report says what the
/// review view shows.
fn review_sections(out: &mut String, review: &Review) {
    let _ = writeln!(out, "\n## Requirements\n");
    if review.untraced {
        let _ = writeln!(
            out,
            "The approved contract recorded no traceability, so coverage cannot be shown."
        );
    } else {
        let _ = writeln!(
            out,
            "{} of {} satisfied; {} failing, {} without a result.\n",
            review.counts.satisfied,
            review.counts.requirements,
            review.counts.failing,
            review.counts.missing
        );
        let _ = writeln!(out, "| Requirement | Criteria | Checks | Status |");
        let _ = writeln!(out, "|---|---|---|---|");
        for r in &review.requirements {
            let checks = r
                .covered
                .lines
                .iter()
                .map(|l| format!("{} {} ({})", l.check, outcome_text(l.outcome), l.ticket))
                .collect::<Vec<_>>()
                .join("; ");
            let status = match r.covered.state {
                CoverState::Passed if r.satisfied() && r.covered.accepted_by_user() => {
                    "ACCEPTED BY THE USER".to_string()
                }
                CoverState::Passed if r.satisfied() => "PASS".to_string(),
                CoverState::Passed => "PASS without evidence".to_string(),
                CoverState::Failed => "FAIL".to_string(),
                CoverState::Pending => "pending".to_string(),
            };
            let _ = writeln!(
                out,
                "| {} {} | {} | {} | {} |",
                r.id(),
                cell(&r.covered.text),
                if r.covered.acceptance.is_empty() {
                    "—".into()
                } else {
                    r.covered.acceptance.join(", ")
                },
                if checks.is_empty() {
                    "—".into()
                } else {
                    cell(&checks)
                },
                status
            );
        }
    }

    let _ = writeln!(out, "\n## Who verified\n");
    let _ = writeln!(out, "| Ticket | Implemented by | Verified by | Verdict |");
    let _ = writeln!(out, "|---|---|---|---|");
    for c in &review.changes {
        let verdict = match (c.verdict_pass, c.current, c.independent) {
            (None, ..) => "no verdict".to_string(),
            (Some(_), _, false) => "refused: the verifier implemented it".to_string(),
            (Some(true), true, true) => "PASS on the current version".to_string(),
            (Some(true), false, true) => "PASS, but for an older version".to_string(),
            (Some(false), ..) => "FAIL".to_string(),
        };
        let _ = writeln!(
            out,
            "| {} — {} | {} | {} | {} |",
            c.ticket,
            cell(&c.title),
            if c.authors.is_empty() {
                "—".into()
            } else {
                c.authors.join(", ")
            },
            c.verifier.as_deref().unwrap_or("—"),
            verdict
        );
    }
    if let Some(integration) = &review.integration {
        let _ = writeln!(out, "\nIntegration: {integration}.");
    }

    let _ = writeln!(out, "\n## Formal rules\n");
    if review.formal.is_empty() {
        let _ = writeln!(out, "No formal rule backs a requirement of this run.");
    }
    for f in &review.formal {
        let _ = writeln!(
            out,
            "- {} ({}, {} · {:?}): {}",
            f.rule,
            f.requirement,
            f.kind(),
            f.level,
            f.claim
        );
        if !f.assumptions.is_empty() {
            let _ = writeln!(out, "  - Assumptions: {}", f.assumptions.join("; "));
        }
        let _ = writeln!(
            out,
            "  - Verifier {}: {}{}",
            f.tool,
            f.result(),
            f.tool_version
                .as_ref()
                .map_or(String::new(), |v| format!(" ({v})"))
        );
        if !f.explanation.is_empty() {
            let _ = writeln!(out, "  - {}", f.explanation);
        }
        if !f.covers.is_empty() {
            let _ = writeln!(out, "  - Covers: {}", f.covers);
        }
    }
    for b in &review.back {
        let _ = writeln!(
            out,
            "- Spec review of {} ({:?}): {}",
            b.requirement,
            b.level,
            match &b.reading {
                Some(r) => format!(
                    "{} reads it as \"{}\" ({})",
                    b.reviewer.as_deref().unwrap_or("the reviewer"),
                    r.restatement,
                    if r.matches {
                        "matches the prose"
                    } else {
                        "differs from the prose"
                    }
                ),
                None => "pending: no back-translation was recorded".into(),
            }
        );
    }

    let _ = writeln!(out, "\n## Documentation\n");
    match (&review.docs.reconciled, &review.docs.waiver) {
        (Some(d), _) => {
            let _ = writeln!(out, "Docs reconciled: yes ({}).", d.identity);
        }
        (None, Some(w)) => {
            let _ = writeln!(
                out,
                "Docs reconciled: no, waived by {}: {}.",
                w.identity, w.reason
            );
        }
        (None, None) => {
            let _ = writeln!(
                out,
                "Docs reconciled: no{}.",
                if review.docs.required {
                    " (required)"
                } else {
                    " (not required)"
                }
            );
        }
    }
    for c in review
        .docs
        .checks
        .iter()
        .filter(|_| review.docs.reconciled.is_some())
    {
        let _ = writeln!(
            out,
            "- {} {}{}: {}",
            c.id,
            outcome_text(c.outcome),
            if c.current || c.outcome.is_none() {
                ""
            } else {
                " (stale)"
            },
            c.summary
        );
    }

    let _ = writeln!(out, "\n## Findings\n");
    if review.findings.is_empty() {
        let _ = writeln!(out, "None recorded.");
    }
    for f in &review.findings {
        let _ = writeln!(
            out,
            "- {} {}{}: {} ({})",
            f.id,
            if f.blocking { "blocking" } else { "note" },
            f.ticket
                .as_ref()
                .map_or(String::new(), |t| format!(" on {t}")),
            f.text,
            match &f.resolved {
                Some((by, _)) => format!("resolved by {by}"),
                None => "open".to_string(),
            }
        );
    }

    let _ = writeln!(out, "\n## Close\n");
    if review.accepted {
        let _ = writeln!(out, "Closed: every gate passed.");
    } else if review.blockers.is_empty() {
        let _ = writeln!(out, "Ready to close.");
    } else {
        let _ = writeln!(out, "Not closed. Still blocking:");
        for b in &review.blockers {
            let _ = writeln!(out, "- {b}");
        }
    }

    let _ = writeln!(out, "\n## Handoff\n");
    let _ = writeln!(out, "```");
    let _ = writeln!(
        out,
        "DELIVERY {}: {}",
        review.run,
        if review.accepted {
            "DONE".to_string()
        } else {
            format!(
                "BLOCKED {}",
                review.blockers.first().map_or("not closed", String::as_str)
            )
        }
    );
    let _ = writeln!(
        out,
        "Requirements: {}/{} satisfied; integration {}",
        review.counts.satisfied,
        review.counts.requirements,
        review.integration.as_deref().unwrap_or("not applicable")
    );
    let _ = writeln!(
        out,
        "Docs reconciled: {}",
        if review.docs.reconciled.is_some() {
            "yes"
        } else {
            "no"
        }
    );
    let limits: Vec<String> = review
        .blockers
        .iter()
        .cloned()
        .chain(
            review
                .formal
                .iter()
                .filter(|f| f.tool_available == Some(false))
                .map(|f| format!("{} not checked: {} is not installed", f.rule, f.tool)),
        )
        .collect();
    let _ = writeln!(
        out,
        "Limitations: {}",
        if limits.is_empty() {
            "none".to_string()
        } else {
            limits.join("; ")
        }
    );
    let pending: Vec<&str> = PUBLISH_ACTIONS
        .iter()
        .copied()
        .filter(|a| !review.authorized(a))
        .collect();
    let _ = writeln!(
        out,
        "Publication: not done; awaiting the user's authorization for {}",
        pending.join(" | ")
    );
    let _ = writeln!(out, "```");
}
