//! What needs the user's eyes, in one list: decisions the engine handed over,
//! environment blocks, edits outside a ticket's scope, evidence that belongs
//! to another version and checks that could not complete. The strip, the
//! review and the notifications read this and decide nothing of their own.
//! Pure: it reads the replayed state.
use super::engine::State;
use super::flow::SCOPE_GUARD;
use super::ticket::Outcome;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// Retries ran out or the engine needs an answer.
    Decision,
    /// A tool, a plan or a login is missing.
    Environment,
    /// An agent edited files its ticket does not declare.
    OutOfScope,
    /// A result for another version of the work is all there is.
    OtherVersion,
    /// A mandatory check ended without a complete answer.
    CheckBlocked,
}
impl Kind {
    /// The words at the end of a row.
    pub fn label(self) -> &'static str {
        match self {
            Self::Decision => "Needs you",
            Self::Environment => "Blocked",
            Self::OutOfScope => "Edited outside its scope",
            Self::OtherVersion => "Another version was checked",
            Self::CheckBlocked => "Check blocked",
        }
    }
    /// What the one button of the item does, in words.
    pub fn action(self) -> &'static str {
        match self {
            Self::Decision => "Decide",
            Self::Environment => "See what is missing",
            Self::OutOfScope => "Review the edit",
            Self::OtherVersion => "Repeat on current",
            Self::CheckBlocked => "Repeat",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub kind: Kind,
    pub ticket: String,
    /// One line, no ids beyond the ticket's.
    pub brief: String,
    /// Identity of this particular occurrence: a new one is a new decision,
    /// the same one is never announced twice.
    pub key: String,
    /// Unfinished tickets that wait for this one.
    pub held_back: usize,
}

fn line(text: &str) -> String {
    let first = text.lines().next().unwrap_or_default().trim();
    let mut out: String = first.chars().take(140).collect();
    if out.chars().count() < first.chars().count() {
        out.push('\u{2026}');
    }
    out
}

impl State {
    /// Everything that needs attention, the item that holds back the most
    /// tickets first; among equals decisions, then the plan's order.
    pub fn attention(&self) -> Vec<Item> {
        let mut out: Vec<(usize, Item)> = Vec::new();
        for (order, ticket) in self.tickets.iter().enumerate() {
            if ticket.status.is_terminal() {
                continue;
            }
            let id = ticket.id();
            let held_back = self.held_back(id);
            let mut push = |kind: Kind, brief: String, key: String| {
                out.push((
                    order,
                    Item {
                        kind,
                        ticket: id.into(),
                        brief,
                        key,
                        held_back,
                    },
                ));
            };
            if let Some(escalation) = &ticket.escalation {
                let key = super::engine::escalation_key(id, escalation.at);
                match ticket.environment_block() {
                    Some(missing) => push(Kind::Environment, line(missing), key),
                    None => push(Kind::Decision, line(&escalation.reason), key),
                }
            }
            for finding in self
                .findings
                .iter()
                .filter(|f| f.is_open_blocking() && f.by == SCOPE_GUARD)
                .filter(|f| f.ticket.as_deref() == Some(id))
            {
                push(
                    Kind::OutOfScope,
                    line(&finding.text),
                    format!("finding:{}", finding.id),
                );
            }
            let stale = ticket.stale_checks();
            if !stale.is_empty() {
                push(
                    Kind::OtherVersion,
                    format!("Another version was checked: {}", stale.join(", ")),
                    format!("stale:{id}:{}", ticket.fingerprint().unwrap_or_default()),
                );
            }
            if ticket.escalation.is_none() {
                for check in ticket.spec.checks.iter().filter(|c| c.mandatory) {
                    let current = ticket.fingerprint();
                    let Some(record) = ticket.checks.get(&check.id) else {
                        continue;
                    };
                    if record.outcome == Outcome::Blocked
                        && Some(&record.fingerprint) == current.as_ref()
                    {
                        let why = line(record.summary.as_deref().unwrap_or("it did not complete"));
                        push(
                            Kind::CheckBlocked,
                            if why.starts_with(&check.id) {
                                why
                            } else {
                                format!("{}: {why}", check.id)
                            },
                            format!("blocked:{id}:{}:{}", check.id, record.launched),
                        );
                    }
                }
            }
        }
        out.sort_by_key(|(order, item)| (std::cmp::Reverse(item.held_back), item.kind, *order));
        out.into_iter().map(|(_, item)| item).collect()
    }
}

/// What was already announced, so each new item is announced once.
#[derive(Clone, Debug, Default)]
pub struct Announced {
    seen: BTreeSet<String>,
    primed: bool,
}
impl Announced {
    /// The items that are new since the last call. The first call only learns
    /// what is already there (reopening a project is the resume line's job, not
    /// a notification), and an item that went away is forgotten, so a new
    /// occurrence of the same thing is new again.
    pub fn fresh<'a>(&mut self, items: &'a [Item]) -> Vec<&'a Item> {
        let current: BTreeSet<String> = items.iter().map(|i| i.key.clone()).collect();
        let fresh = if self.primed {
            items
                .iter()
                .filter(|i| !self.seen.contains(&i.key))
                .collect()
        } else {
            Vec::new()
        };
        self.seen = current;
        self.primed = true;
        fresh
    }
}

/// The one line of the single notification for `fresh` items: the first and
/// how many more.
pub fn notice(fresh: &[&Item]) -> Option<String> {
    let first = fresh.first()?;
    let more = fresh.len() - 1;
    Some(if more == 0 {
        format!("{}: {}", first.ticket, first.brief)
    } else {
        format!("{}: {} (+{more} more)", first.ticket, first.brief)
    })
}
