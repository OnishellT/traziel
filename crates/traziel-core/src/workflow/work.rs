//! One derived state of a ticket's work, and what each unfinished ticket holds
//! back. The engine is the only authority: a chat that ended its turn has
//! handed a version in (checks pending), it never made the ticket done. The
//! strip, the sidebar summary, the board and the report read this and
//! compute nothing of their own.
use super::engine::State;
use super::ticket::{Outcome, Status, Ticket};

/// How the reason of an environment block starts in an escalation.
pub const ENVIRONMENT: &str = "blocked by the environment: ";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
    Queued,
    Working,
    /// The agent ended its turn and handed a version in; its mandatory checks
    /// have not all passed on that version yet.
    HandedIn,
    /// A mandatory check has only a result for another version of the work:
    /// nothing counts until it is repeated on the current one.
    OtherVersion,
    /// Checks passed on this version; an independent verifier decides.
    InReview,
    /// The engine closed it: checks, evidence and an independent verdict.
    Verified,
    /// It waits for the user's decision.
    NeedsYou,
    Blocked,
    Cancelled,
}

impl Work {
    pub fn label(self) -> &'static str {
        match self {
            Self::Queued => "Pending",
            Self::Working => "In progress",
            Self::HandedIn => "Checks pending",
            Self::OtherVersion => "Another version was checked",
            Self::InReview => "In review",
            Self::Verified => "Verified",
            Self::NeedsYou => "Needs you",
            Self::Blocked => "Blocked",
            Self::Cancelled => "Cancelled",
        }
    }
    /// The word of the sidebar summary and the strip (`SummaryTask::status`).
    /// Only [`Work::Verified`] reads as completed.
    pub fn summary_status(self) -> &'static str {
        match self {
            Self::Queued | Self::Cancelled => "queued",
            Self::Working => "running",
            Self::HandedIn => "handed",
            Self::OtherVersion => "stale",
            Self::InReview => "review",
            Self::Verified => "completed",
            Self::NeedsYou | Self::Blocked => "blocked",
        }
    }
}

impl Ticket {
    /// What the ticket is, from the engine's own data.
    pub fn work(&self) -> Work {
        if self.escalation.is_some() && !self.status.is_terminal() {
            return Work::NeedsYou;
        }
        match self.status {
            Status::Pending => Work::Queued,
            Status::InProgress => Work::Working,
            Status::InReview if self.checks_settled() => Work::InReview,
            Status::InReview if !self.stale_checks().is_empty() => Work::OtherVersion,
            Status::InReview => Work::HandedIn,
            Status::Blocked => Work::Blocked,
            Status::Done => Work::Verified,
            Status::Cancelled => Work::Cancelled,
        }
    }

    /// Mandatory checks that have no result for the version handed in but do
    /// have one for another version: that evidence is no longer valid and the
    /// check is repeated on the current version.
    pub fn stale_checks(&self) -> Vec<String> {
        let Some(current) = self.fingerprint() else {
            return Vec::new();
        };
        self.spec
            .checks
            .iter()
            .filter(|c| c.mandatory)
            .filter(|c| match self.checks.get(&c.id) {
                Some(r) => r.fingerprint != current,
                None => self
                    .other_versions
                    .iter()
                    .any(|o| o.check == c.id && o.record.fingerprint != current),
            })
            .map(|c| c.id.clone())
            .collect()
    }

    /// What the environment lacks (a tool, a plan, a login) when that is why
    /// the ticket was handed to the user.
    pub fn environment_block(&self) -> Option<&str> {
        self.escalation
            .as_ref()?
            .reason
            .strip_prefix(ENVIRONMENT)
            .map(str::trim)
    }

    /// Every mandatory check has a result for the version handed in that
    /// does not hold it back (a pass, or not applicable with its reason).
    fn checks_settled(&self) -> bool {
        let Some(current) = self.fingerprint() else {
            return false;
        };
        self.spec.checks.iter().filter(|c| c.mandatory).all(|c| {
            self.checks.get(&c.id).is_some_and(|r| {
                r.fingerprint == current
                    && (r.outcome == Outcome::Pass
                        || (r.outcome == Outcome::NotApplicable && r.justification.is_some()))
            })
        })
    }
}

/// An unfinished ticket that keeps others from finishing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blocker {
    pub ticket: String,
    /// Unfinished tickets that wait for it, directly or further down.
    pub held_back: usize,
    /// It waits for the user.
    pub needs_user: bool,
}

impl State {
    /// How many unfinished tickets wait for `id`, directly or further down.
    pub fn held_back(&self, id: &str) -> usize {
        crate::orchestration::held_back(
            self.tickets
                .iter()
                .map(|t| (t.id(), t.spec.depends_on.as_slice(), t.status.is_terminal())),
            id,
        )
    }

    /// Unfinished tickets that hold others back, the one that holds back the
    /// most first; among equals the one that waits for the user, then the
    /// order the plan gave them.
    pub fn blockers(&self) -> Vec<Blocker> {
        let mut out: Vec<Blocker> = self
            .tickets
            .iter()
            .filter(|t| !t.status.is_terminal())
            .map(|t| Blocker {
                ticket: t.id().into(),
                held_back: self.held_back(t.id()),
                needs_user: t.escalation.is_some(),
            })
            .filter(|b| b.held_back > 0)
            .collect();
        out.sort_by_key(|b| (std::cmp::Reverse(b.held_back), !b.needs_user));
        out
    }
}
