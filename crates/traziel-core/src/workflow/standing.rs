//! Where a run stands, in one place: what it is doing, what blocks it and the
//! one thing to do next. The strip, the board, the orchestrator's panel, the
//! delivery view and the main chat all say this, so none of them can call
//! finished what another shows as blocked.
use super::attention::Kind;
use super::engine::{ChecksGate, CoverState, Intent, State};
use super::proof::{Missing, Proof};
use super::ticket::{Outcome, Status};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stage {
    /// Questions, contract, approval, plan.
    #[default]
    Preparing,
    /// Some ticket is not done.
    Working,
    /// Every ticket is done; the delivery is not accepted.
    Delivery,
    Accepted,
    Stopped,
}

/// What the user can do about a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// Answer for the ticket that cannot go on alone.
    Ticket,
    /// Allow the commands the checks need.
    SetUpChecks,
    /// Run the checks again.
    RunChecks,
    /// Decide the criteria a reviewer could not settle.
    Decide,
    /// Ask for the final review again.
    ReviewAgain,
    /// Look at the findings.
    Findings,
    /// Check the formal rules.
    Formal,
    /// Ask the Librarian again, or waive the documents.
    Documents,
}
impl Act {
    pub fn label(self) -> &'static str {
        match self {
            Act::Ticket => "Open ticket",
            Act::SetUpChecks => "Set up checks",
            Act::RunChecks => "Run checks again",
            Act::Decide => "Decide",
            Act::ReviewAgain => "Review again",
            Act::Findings => "See findings",
            Act::Formal => "Check rules",
            Act::Documents => "See documents",
        }
    }
}

/// One reason the run is not accepted, whatever number of requirements it
/// holds back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub title: String,
    /// What it is about, one line each.
    pub lines: Vec<String>,
    /// What solves it, in words.
    pub how: String,
    /// The user's action; `None` when the app does it by itself in its turn.
    pub act: Option<Act>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Standing {
    pub stage: Stage,
    /// "Delivery pending", "In progress", "Accepted".
    pub headline: String,
    /// "4/4 tickets verified".
    pub detail: String,
    pub blocks: Vec<Block>,
    /// The next thing that happens or that the user does.
    pub next: String,
    /// Something works on it now, so there is something to stop.
    pub running: bool,
    /// Tickets whose checks the user stopped.
    pub stopped: Vec<String>,
}

fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

impl Standing {
    /// "Delivery pending · 3 blockers".
    pub fn line(&self) -> String {
        match self.blocks.len() {
            0 => self.headline.clone(),
            n => format!("{} · {}", self.headline, plural(n, "blocker")),
        }
    }
    /// The first thing the user can act on.
    pub fn act(&self) -> Option<Act> {
        self.blocks.iter().find_map(|b| b.act)
    }
}

/// `missing`: checks without a command. `formal`: why each formal rule is not
/// satisfied. `docs_required`: the settings ask for reconciled documents.
pub fn of(state: &State, missing: &[Missing], formal: &[String], docs_required: bool) -> Standing {
    let live: Vec<_> = state
        .tickets
        .iter()
        .filter(|t| t.status != Status::Cancelled)
        .collect();
    let done = live.iter().filter(|t| t.status == Status::Done).count();
    let mut out = Standing {
        detail: match state.counted_tickets().count() {
            0 => String::new(),
            n => format!("{done}/{n} tickets verified"),
        },
        ..Standing::default()
    };
    if state.cancelled.is_some() {
        out.stage = Stage::Stopped;
        out.headline = "Stopped".into();
        out.next = "Nothing runs until you start it again.".into();
        return out;
    }
    if state.accepted_at.is_some() {
        out.stage = Stage::Accepted;
        out.headline = "Accepted".into();
        out.next = "The report is ready. Publishing needs your authorization.".into();
        return out;
    }
    if live.is_empty() {
        out.headline = "Preparing".into();
        out.next = match state.approved_hash {
            Some(_) => "The plan is next.",
            None => "The contract needs its review and your approval.",
        }
        .into();
        return out;
    }
    let working = done < live.len();
    out.running = working || !state.pending_intents().is_empty();
    out.stage = if working {
        Stage::Working
    } else {
        Stage::Delivery
    };
    out.headline = if working {
        "In progress"
    } else {
        "Delivery pending"
    }
    .into();

    if working {
        out.blocks.extend(waiting(state));
        let stopped: Vec<_> = live
            .iter()
            .filter(|t| t.status == Status::InReview && t.checks_stopped)
            .filter(|t| {
                matches!(
                    state.checks_gate(t.id(), |_| false),
                    Some(ChecksGate::Pending(_))
                )
            })
            .collect();
        out.stopped = stopped.iter().map(|t| t.id().to_string()).collect();
        if !stopped.is_empty() {
            out.blocks.push(Block {
                title: format!(
                    "The checks of {} were stopped",
                    plural(stopped.len(), "ticket")
                ),
                lines: stopped.iter().map(|t| t.spec.title.clone()).collect(),
                how: "You stopped them before they ended; run them again to go on.".into(),
                act: Some(Act::RunChecks),
            });
        }
        // A finished ticket's checks wait for a command: only the user can
        // give it, so it blocks already.
        if live.iter().any(|t| t.status == Status::InReview) && !missing.is_empty() {
            out.blocks.push(set_up(missing));
        }
    } else {
        out.blocks = blocks(state, missing, formal, docs_required);
    }
    out.next = match out.blocks.first() {
        Some(b) => b.how.clone(),
        None if working => {
            let checking = live
                .iter()
                .filter(|t| {
                    t.status == Status::InReview
                        && matches!(
                            state.checks_gate(t.id(), |_| false),
                            Some(ChecksGate::Pending(_))
                        )
                })
                .count();
            if checking > 0 {
                format!("The checks of {} run.", plural(checking, "ticket"))
            } else {
                "The tickets continue.".into()
            }
        }
        None => "Nothing is missing: it can be accepted.".into(),
    };
    out
}

/// Tickets that stopped until the user answers: their attempts ran out, or
/// something of the environment is missing.
fn waiting(state: &State) -> Option<Block> {
    let lines: Vec<String> = state
        .attention()
        .into_iter()
        .filter(|i| matches!(i.kind, Kind::Decision | Kind::Environment))
        .map(|i| {
            let title = state
                .ticket(&i.ticket)
                .map_or(i.ticket.as_str(), |t| t.spec.title.as_str());
            format!("{title}: {}", i.brief)
        })
        .collect();
    (!lines.is_empty()).then(|| Block {
        title: format!(
            "{} for your decision",
            if lines.len() == 1 {
                "1 ticket waits".to_string()
            } else {
                format!("{} tickets wait", lines.len())
            }
        ),
        lines,
        how: "Open the ticket: retry it, mark it resolved and check it again, or cancel it.".into(),
        act: Some(Act::Ticket),
    })
}

fn set_up(missing: &[Missing]) -> Block {
    let requirements: BTreeSet<&String> = missing.iter().flat_map(|m| &m.requirements).collect();
    Block {
        title: format!(
            "{} without a check to prove {}",
            plural(requirements.len(), "requirement"),
            if requirements.len() == 1 {
                "it"
            } else {
                "them"
            }
        ),
        lines: missing
            .iter()
            .map(|m| {
                format!(
                    "{}: {} ({})",
                    m.check,
                    m.proposal
                        .as_ref()
                        .map_or("no command found in the project".to_string(), |p| {
                            format!("the project has `{}`", p.command)
                        }),
                    m.requirements.join(", ")
                )
            })
            .collect(),
        how: "Allow the commands that prove them; the app runs them and shows the results.".into(),
        act: Some(Act::SetUpChecks),
    }
}

fn blocks(
    state: &State,
    missing: &[Missing],
    formal: &[String],
    docs_required: bool,
) -> Vec<Block> {
    let mut out = Vec::new();
    let pending = |f: fn(&Intent) -> bool| state.pending_intents().iter().any(f);
    let coverage = state.requirement_coverage();
    let open: Vec<_> = coverage
        .iter()
        .filter(|c| c.problem().is_some() && !c.waits_for_rules_only())
        .collect();
    let failed = open.iter().any(|c| c.state == CoverState::Failed);
    let unrun = open.iter().any(|c| {
        c.proofs
            .iter()
            .any(|p| matches!(p.proof, Proof::Run { .. }) && p.state != CoverState::Passed)
    });
    if !missing.is_empty() {
        out.push(set_up(missing));
    } else if failed || unrun {
        out.push(Block {
            title: format!(
                "{} {}",
                plural(open.len(), "requirement"),
                if failed {
                    "with a failed check"
                } else {
                    "waiting for results"
                }
            ),
            lines: open.iter().filter_map(|c| c.problem()).collect(),
            how: if failed {
                "See what failed; run the checks again once it is fixed."
            } else {
                "The checks that have no result have to run."
            }
            .into(),
            act: Some(Act::RunChecks),
        });
    }
    // Criteria someone looked at and could not tell.
    let undecided: Vec<String> = state
        .criteria_unproven()
        .into_iter()
        .filter_map(|id| {
            let review = state.current_review(&id)?;
            (review.outcome == Outcome::Blocked).then(|| format!("{id}: {}", review.note))
        })
        .collect();
    let unseen = state.criteria_to_review();
    if state.integration_missing() || !unseen.is_empty() {
        let auditing = pending(|i| matches!(i, Intent::Audit { .. }));
        let ran_out = !auditing
            && out.is_empty()
            && state
                .intents
                .values()
                .any(|r| matches!(&r.intent, Intent::Audit { fingerprint, .. } if *fingerprint == state.integration_fingerprint()));
        let mut lines = Vec::new();
        if state.integration_missing() {
            lines.push("The tickets have not been verified working together.".to_string());
        }
        if !unseen.is_empty() {
            lines.push(format!("Criteria to review: {}.", unseen.join(", ")));
        }
        out.push(Block {
            title: "Final review pending".into(),
            lines,
            how: if auditing {
                "An independent reviewer is looking at the whole result."
            } else if ran_out {
                "The last review gave no verdict; ask for another."
            } else {
                "It starts by itself once the checks have passed."
            }
            .into(),
            act: ran_out.then_some(Act::ReviewAgain),
        });
    } else if state.integration_applies() && state.integration.as_ref().is_some_and(|v| !v.pass) {
        out.push(Block {
            title: "The final review did not pass".into(),
            lines: state.integration.iter().map(|v| v.notes.clone()).collect(),
            how: "See what it found; ask for another review once it is solved.".into(),
            act: Some(Act::ReviewAgain),
        });
    }
    if !undecided.is_empty() {
        out.push(Block {
            title: format!(
                "{} for you to decide",
                if undecided.len() == 1 { "1 criterion".into() } else { format!("{} criteria", undecided.len()) }
            ),
            lines: undecided,
            how: "The reviewer could not settle it; accept it with your reason, or repeat the check in an isolated copy.".into(),
            act: Some(Act::Decide),
        });
    }
    let findings = state.open_blocking_findings();
    if !findings.is_empty() {
        out.push(Block {
            title: plural(findings.len(), "open finding"),
            lines: findings
                .iter()
                .map(|f| format!("{}: {}", f.id, f.text))
                .collect(),
            how: "Each one is fixed, or resolved with its reason.".into(),
            act: Some(Act::Findings),
        });
    }
    if !formal.is_empty() {
        out.push(Block {
            title: format!("{} not satisfied", plural(formal.len(), "formal rule")),
            lines: formal.to_vec(),
            how: "Check the rules in Delivery.".into(),
            act: Some(Act::Formal),
        });
    }
    let running: Vec<String> = state
        .pending_intents()
        .iter()
        .filter(|i| !matches!(i, Intent::Audit { .. } | Intent::Reconcile { .. }))
        .map(Intent::key)
        .collect();
    if !running.is_empty() {
        out.push(Block {
            title: "Something is still running".into(),
            lines: running,
            how: "It ends by itself.".into(),
            act: None,
        });
    }
    if docs_required {
        let relint = state.relint_problems();
        if !state.docs_settled() {
            let asked = pending(|i| matches!(i, Intent::Reconcile { .. }));
            let gave_up = !asked
                && out.is_empty()
                && state
                    .intents
                    .values()
                    .any(|r| matches!(r.intent, Intent::Reconcile { .. }));
            out.push(Block {
                title: "Documents not reconciled".into(),
                lines: vec![
                    "The project's documents have not been compared with what was built.".into(),
                ],
                how: if asked {
                    "The Librarian is updating the documents."
                } else if gave_up {
                    "The Librarian did not finish; ask again or waive it."
                } else {
                    "The Librarian does it by itself after the final review."
                }
                .into(),
                act: gave_up.then_some(Act::Documents),
            });
        } else if state.docs_waiver.is_none() && !relint.is_empty() {
            out.push(Block {
                title: "The documents' checks did not pass".into(),
                lines: relint,
                how: "Run them again once the documents are fixed.".into(),
                act: Some(Act::Documents),
            });
        }
    }
    out
}

/// What the main chat is told with each message, hidden from the user: the
/// run's real state, so it never answers from what it remembers of it.
pub fn context(state: &State, standing: &Standing) -> String {
    let mut out = format!(
        "<traziel_workflow_status>\nState of the engineering workflow, from the app. When asked how it is going, or if it is finished, answer briefly from this: the state, what blocks it, the next step. The work is finished only when the state is Accepted; before that you may share a way to try it, saying that acceptance is pending. Do not repeat this block.\nState: {}. {}\nNext: {}\n",
        standing.line(),
        standing.detail,
        standing.next
    );
    for b in &standing.blocks {
        out += &format!("- {}: {}\n", b.title, b.how);
        for line in b.lines.iter().take(4) {
            out += &format!("  - {}\n", super::context::bounded(line, 1, 200));
        }
    }
    let mut files: Vec<String> = Vec::new();
    for t in &state.tickets {
        if let Some(path) = t.handover.as_ref().and_then(|h| h.report.as_ref()) {
            files.push(format!("{} report: {path}", t.id()));
        }
        for (check, r) in &t.checks {
            if let Some(evidence) = &r.evidence {
                files.push(format!(
                    "{} {check} {}: {evidence}",
                    t.id(),
                    r.outcome.label()
                ));
            }
        }
    }
    if !files.is_empty() {
        out += "What the delegates left (read one only when you need its detail):\n";
        for f in files.iter().take(24) {
            out += &format!("- {f}\n");
        }
    }
    out + "</traziel_workflow_status>"
}
