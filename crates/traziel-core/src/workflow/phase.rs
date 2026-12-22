//! The 16 protocol steps of a request and the transitions between them.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Request,
    Discovery,
    Spec,
    SpecReview,
    Approval,
    Planning,
    Tickets,
    Implementation,
    Checks,
    Verification,
    Integration,
    Documentation,
    Relint,
    Acceptance,
    Report,
    Publication,
}

impl Phase {
    pub const ALL: [Self; 16] = [
        Self::Request,
        Self::Discovery,
        Self::Spec,
        Self::SpecReview,
        Self::Approval,
        Self::Planning,
        Self::Tickets,
        Self::Implementation,
        Self::Checks,
        Self::Verification,
        Self::Integration,
        Self::Documentation,
        Self::Relint,
        Self::Acceptance,
        Self::Report,
        Self::Publication,
    ];

    /// Protocol step number, 1–16.
    pub fn step(self) -> u8 {
        Self::ALL.iter().position(|p| *p == self).unwrap_or(0) as u8 + 1
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Request => "Request",
            Self::Discovery => "Discovery",
            Self::Spec => "Spec",
            Self::SpecReview => "Spec review",
            Self::Approval => "Approval",
            Self::Planning => "Planning",
            Self::Tickets => "Tickets",
            Self::Implementation => "Implementation",
            Self::Checks => "Checks",
            Self::Verification => "Verification",
            Self::Integration => "Integration",
            Self::Documentation => "Documentation",
            Self::Relint => "Re-lint",
            Self::Acceptance => "Acceptance",
            Self::Report => "Report",
            Self::Publication => "Publication",
        }
    }

    fn next(self) -> Option<Self> {
        Self::ALL.get(self.step() as usize).copied()
    }

    /// Whether the protocol allows moving from `self` to `to`. Gates (approval,
    /// acceptance) are checked by the engine on top of this table.
    pub fn can_transition(self, to: Self) -> bool {
        use Phase::*;
        if self.next() == Some(to) {
            return true;
        }
        matches!(
            (self, to),
            // Discovery only when the request is ambiguous.
            (Request, Spec)
            // A failed spec review or a rule change sends the spec back.
            | (SpecReview, Spec)
            | (Approval, Spec)
            // Steps 8–10 repeat per ticket.
            | (Checks, Implementation)
            | (Verification, Implementation)
            | (Verification, Checks)
            // Integration and documentation are optional.
            | (Verification, Documentation)
            | (Verification, Relint)
            | (Verification, Acceptance)
            | (Integration, Implementation)
            | (Integration, Relint)
            | (Integration, Acceptance)
            | (Documentation, Acceptance)
            | (Relint, Documentation)
            // An invalidation reopens verification.
            | (Integration, Verification)
            | (Documentation, Verification)
            | (Relint, Verification)
            | (Acceptance, Verification)
            | (Report, Verification)
        )
    }
}
