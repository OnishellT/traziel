//! Step 2 and the failed spec review. A question exists because the request
//! is really ambiguous; it offers a recommended answer and is closed by the
//! user's answer, kept verbatim, or by an explicit assumption. While one is
//! open the spec cannot be drafted or approved.
use super::{valid_id, Engine, Event, EventLog, Intent, Phase, State};
use crate::workflow::contract::{ApprovalLog, Contract};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Resolution {
    /// The user's words, exactly as written.
    Answered { answer: String, by: String, at: u64 },
    /// Made explicit instead of asked; it is listed in the spec's
    /// assumptions and cannot stay the source of an approved requirement.
    Assumed {
        assumption: String,
        by: String,
        at: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub id: String,
    pub text: String,
    pub recommended: String,
    pub asked_by: String,
    pub asked_at: u64,
    pub resolution: Option<Resolution>,
}

impl State {
    pub fn open_questions(&self) -> Vec<&Question> {
        self.questions
            .iter()
            .filter(|q| q.resolution.is_none())
            .collect()
    }

    pub fn assumptions(&self) -> Vec<&str> {
        self.questions
            .iter()
            .filter_map(|q| match &q.resolution {
                Some(Resolution::Assumed { assumption, .. }) => Some(assumption.as_str()),
                _ => None,
            })
            .collect()
    }

    pub(super) fn apply_discovery(&mut self, event: &Event) {
        match event {
            Event::QuestionAsked {
                id,
                text,
                recommended,
                by,
                at,
            } => self.questions.push(Question {
                id: id.clone(),
                text: text.clone(),
                recommended: recommended.clone(),
                asked_by: by.clone(),
                asked_at: *at,
                resolution: None,
            }),
            Event::QuestionAnswered { id, answer, by, at } => {
                self.resolve(id, |_| Resolution::Answered {
                    answer: answer.clone(),
                    by: by.clone(),
                    at: *at,
                })
            }
            Event::QuestionAssumed {
                id,
                assumption,
                by,
                at,
            } => self.resolve(id, |_| Resolution::Assumed {
                assumption: assumption.clone(),
                by: by.clone(),
                at: *at,
            }),
            Event::ContractRejected { hash, .. } => self.rejected.push(hash.clone()),
            _ => {}
        }
    }

    fn resolve(&mut self, id: &str, how: impl FnOnce(&Question) -> Resolution) {
        if let Some(q) = self.questions.iter_mut().find(|q| q.id == id) {
            q.resolution = Some(how(q));
        }
    }
}

impl<L: EventLog> Engine<L> {
    /// Blocks drafting or approving while a real ambiguity is unresolved.
    pub(super) fn questions_gate(&self) -> Result<(), String> {
        let open: Vec<&str> = self
            .state
            .open_questions()
            .iter()
            .map(|q| q.id.as_str())
            .collect();
        if open.is_empty() {
            return Ok(());
        }
        Err(format!(
            "Open questions block the spec until they are answered or explicitly assumed: {}.",
            open.join(", ")
        ))
    }

    fn open_question(&self, id: &str) -> Result<(), String> {
        let phase = self.live()?;
        if phase > Phase::Approval {
            return Err("Questions belong before the contract is approved.".into());
        }
        match self.state.questions.iter().find(|q| q.id == id) {
            None => Err(format!("Unknown question {id}.")),
            Some(q) if q.resolution.is_some() => Err(format!(
                "Question {id} is already closed; its answer is frozen."
            )),
            Some(_) => Ok(()),
        }
    }

    /// Records a real ambiguity, with the answer the asker recommends.
    pub fn ask(
        &mut self,
        id: &str,
        text: &str,
        recommended: &str,
        by: &str,
        at: u64,
    ) -> Result<(), String> {
        let phase = self.live()?;
        if phase > Phase::Approval {
            return Err("Questions belong before the contract is approved.".into());
        }
        if !valid_id(id) || self.state.questions.iter().any(|q| q.id == id) {
            return Err(format!("Question id `{id}` is invalid or already used."));
        }
        if text.trim().is_empty() || recommended.trim().is_empty() || by.trim().is_empty() {
            return Err("A question needs its text, a recommended answer and who asks.".into());
        }
        self.emit(Event::QuestionAsked {
            id: id.into(),
            text: text.into(),
            recommended: recommended.into(),
            by: by.into(),
            at,
        })?;
        Ok(())
    }

    /// The user answers; the text is stored exactly as given.
    pub fn answer(&mut self, id: &str, answer: &str, by: &str, at: u64) -> Result<(), String> {
        self.open_question(id)?;
        if !by.starts_with("user:") {
            return Err("Only the user answers a question; otherwise assume it explicitly.".into());
        }
        if answer.trim().is_empty() {
            return Err("An answer cannot be empty.".into());
        }
        self.emit(Event::QuestionAnswered {
            id: id.into(),
            answer: answer.into(),
            by: by.into(),
            at,
        })?;
        Ok(())
    }

    /// Closes the question with a stated assumption instead of an answer.
    pub fn assume(&mut self, id: &str, assumption: &str, by: &str, at: u64) -> Result<(), String> {
        self.open_question(id)?;
        if assumption.trim().is_empty() || by.trim().is_empty() {
            return Err("An assumption needs its text and who makes it.".into());
        }
        self.emit(Event::QuestionAssumed {
            id: id.into(),
            assumption: assumption.into(),
            by: by.into(),
            at,
        })?;
        Ok(())
    }

    /// A reviewer failed this version: it can never be approved and the run
    /// goes back to the spec for a corrected version and a new review.
    pub fn reject_contract(
        &mut self,
        contract: &Contract,
        approvals: &ApprovalLog,
        at: u64,
    ) -> Result<(), String> {
        let phase = self.live()?;
        if contract.request_id() != self.state.request_id {
            return Err("The contract belongs to another request.".into());
        }
        if !approvals.is_rejected(contract) {
            return Err("No reviewer failed this version.".into());
        }
        if self.state.rejected.iter().any(|h| h == contract.hash()) {
            return Ok(());
        }
        self.emit(Event::ContractRejected {
            hash: contract.hash().into(),
            at,
        })?;
        if matches!(phase, Phase::SpecReview | Phase::Approval) {
            self.emit(Event::PhaseChanged {
                to: Phase::Spec,
                at,
            })?;
        }
        Ok(())
    }
    /// Asks for the independent review of `contract`. Once per version: the
    /// key is the hash, so a restart or a second call returns `None`.
    pub fn request_review(
        &mut self,
        contract: &Contract,
        at: u64,
    ) -> Result<Option<Intent>, String> {
        let phase = self.live()?;
        if phase != Phase::SpecReview {
            return Err("A review belongs to the spec review step.".into());
        }
        if contract.request_id() != self.state.request_id {
            return Err("The contract belongs to another request.".into());
        }
        let role = self.config.review.clone();
        let intent = Intent::Review {
            hash: contract.hash().into(),
            harness: role.harness,
            model: role.model,
        };
        Ok(self.request(intent.clone(), at)?.then_some(intent))
    }

    /// Asks for the ticket plan of the approved contract; who plans follows
    /// the approved profile. Once per contract.
    pub fn request_plan(&mut self, at: u64) -> Result<Option<Intent>, String> {
        let phase = self.live()?;
        let Some(hash) = self.state.approved_hash.clone() else {
            return Err("Planning needs an approved contract.".into());
        };
        if phase != Phase::Planning {
            return Err("The plan is asked for in the planning step.".into());
        }
        let separate = self.state.planner() == Some(super::spec::Planner::Orchestrator);
        let role = self.config.design.clone();
        let intent = Intent::Plan {
            hash,
            separate,
            harness: role.harness,
            model: role.model,
        };
        Ok(self.request(intent.clone(), at)?.then_some(intent))
    }
}
