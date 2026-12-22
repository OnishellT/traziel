//! User control over running tickets and escalation: pause and resume (the
//! chat stops but the session, the attempt and the scope are kept), per-ticket
//! budgets, environment blockers and the state the UI shows when a ticket
//! needs the user.
use super::{Engine, Event, EventLog, Intent, State};
use crate::workflow::ticket::{Decision, Escalation, Status, TicketBudget};

impl State {
    /// Tickets waiting for the user's decision: `(ticket, why)`.
    pub fn needs_user(&self) -> Vec<(&str, &str)> {
        self.tickets
            .iter()
            .filter_map(|t| Some((t.id(), t.escalation.as_ref()?.reason.as_str())))
            .collect()
    }

    /// Dependencies of `id` that are not done yet, i.e. what holds it back.
    pub fn waiting_on(&self, id: &str) -> Vec<String> {
        self.ticket(id)
            .map(|t| {
                t.spec
                    .depends_on
                    .iter()
                    .filter(|d| self.ticket(d).is_none_or(|d| d.status != Status::Done))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(super) fn apply_control(&mut self, event: &Event) {
        self.apply_discovery(event);
        match event {
            Event::TicketBudgeted { id, budget, .. } => {
                if let Some(t) = self.ticket_mut(id) {
                    t.budget = *budget;
                }
            }
            Event::TicketPaused { id, reason, at } => {
                if let Some(t) = self.ticket_mut(id) {
                    t.paused = Some(*at);
                    t.paused_why = reason.clone();
                    t.pauses += 1;
                }
            }
            Event::TicketResumed { id, at } => {
                if let Some(t) = self.ticket_mut(id) {
                    // Paused time does not count against the ticket's time limit.
                    if let (Some(since), Some(start)) = (t.paused, t.started_at) {
                        t.started_at = Some(start + at.saturating_sub(since));
                    }
                    t.paused = None;
                    t.paused_why = None;
                }
            }
            Event::EnvironmentBlocked { id, reason, .. } => {
                if let Some(t) = self.ticket_mut(id) {
                    t.errors.push(format!("environment: {reason}"));
                    t.status = Status::Blocked;
                    t.blocked = Some(format!("environment blocker, not retried: {reason}"));
                    t.session = None;
                    t.started_at = None;
                    t.paused = None;
                }
            }
            Event::Escalated { id, reason, at } => {
                if let Some(t) = self.ticket_mut(id) {
                    t.escalation = Some(Escalation {
                        reason: reason.clone(),
                        at: *at,
                    });
                }
            }
            Event::EscalationResolved {
                id,
                key,
                decision,
                grant,
                at,
            } => {
                self.decisions.insert(key.clone(), (*decision, *at));
                if let Some(t) = self.ticket_mut(id) {
                    t.escalation = None;
                    // The user decided to go on: the next failure is compared
                    // with nothing that came before the decision.
                    t.last_failure = None;
                    match decision {
                        Decision::Retry => {
                            t.status = Status::Pending;
                            t.blocked = None;
                            t.wait = None;
                            t.budget.retries = grant.or(t.budget.retries);
                        }
                        Decision::Verify => {
                            t.status = Status::InReview;
                            t.blocked = None;
                            t.wait = None;
                            t.verdict = None;
                            t.checks.clear();
                            // Requests made before the decision are for a
                            // check that no longer counts.
                            for intent in self.intents.values_mut() {
                                if matches!(&intent.intent, Intent::Verify { ticket, .. } if ticket == id)
                                {
                                    intent.superseded = true;
                                }
                            }
                        }
                        // The cancellation itself is its own event.
                        Decision::Cancel => {}
                    }
                }
            }
            _ => {}
        }
    }
}

/// What a resolved escalation asks for next.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resolved {
    /// The decision was already recorded: nothing was done again.
    pub repeated: bool,
    /// Chats to start (a retry dispatches the ticket again).
    pub next: Vec<Intent>,
    /// Chats to stop (a cancelled ticket's).
    pub stops: Vec<Intent>,
}

/// Key of the escalation a decision answers.
pub fn escalation_key(ticket: &str, escalated_at: u64) -> String {
    format!("{ticket}@{escalated_at}")
}

impl<L: EventLog> Engine<L> {
    /// Hands the ticket to the user: an explicit state, never a silent block.
    pub(in crate::workflow) fn escalate(
        &mut self,
        id: &str,
        reason: &str,
        at: u64,
    ) -> Result<(), String> {
        self.emit(Event::Escalated {
            id: id.into(),
            reason: reason.into(),
            at,
        })?;
        Ok(())
    }

    /// Sets what the ticket may spend; empty fields use the run's limits.
    pub fn set_budget(&mut self, id: &str, budget: TicketBudget, at: u64) -> Result<(), String> {
        self.live()?;
        let ticket = self.ticket(id)?;
        if ticket.status.is_terminal() {
            return Err(format!("Ticket {id} is {}.", ticket.status.column()));
        }
        self.emit(Event::TicketBudgeted {
            id: id.into(),
            budget,
            at,
        })?;
        Ok(())
    }

    /// The user answers an escalation: more attempts, "the cause is fixed,
    /// check it again" or cancel. Appended as an event keyed by the escalation
    /// it answers, so repeating it (a second click, a restart) changes
    /// nothing. For [`Decision::Verify`] the caller hands in the version on
    /// disk next and runs the mandatory checks.
    pub fn resolve_escalation(
        &mut self,
        id: &str,
        escalated_at: u64,
        decision: Decision,
        at: u64,
    ) -> Result<Resolved, String> {
        self.live()?;
        let key = escalation_key(id, escalated_at);
        if self.state.decisions.contains_key(&key) {
            return Ok(Resolved {
                repeated: true,
                ..Resolved::default()
            });
        }
        let ticket = self.ticket(id)?;
        match &ticket.escalation {
            Some(e) if e.at == escalated_at => {}
            _ => {
                return Err(format!(
                    "Ticket {id} no longer waits for that decision; its state changed."
                ));
            }
        }
        if ticket.status != Status::Blocked {
            return Err(format!(
                "Ticket {id} is {}; only a blocked ticket can be resolved.",
                ticket.status.column()
            ));
        }
        let mut done = Resolved::default();
        match decision {
            Decision::Retry => {
                let base = ticket.budget.retries.unwrap_or(self.config.max_retries);
                // A new budget of the same size, counted from the attempts made.
                let grant = Some(ticket.attempts + base);
                self.emit(Event::EscalationResolved {
                    id: id.into(),
                    key,
                    decision,
                    grant,
                    at,
                })?;
                done.next = self.schedule(at)?;
            }
            Decision::Verify => {
                self.emit(Event::EscalationResolved {
                    id: id.into(),
                    key,
                    decision,
                    grant: None,
                    at,
                })?;
            }
            Decision::Cancel => {
                done.stops = self.cancel(id, "cancelled by the user after it needed them", at)?;
                self.emit(Event::EscalationResolved {
                    id: id.into(),
                    key,
                    decision,
                    grant: None,
                    at,
                })?;
            }
        }
        Ok(done)
    }

    /// An environment blocker (quota, plan limit, missing tool, auth) is
    /// reported at once and goes to the user; it is never retried.
    pub fn environment_blocked(
        &mut self,
        id: &str,
        reason: &str,
        at: u64,
    ) -> Result<Vec<Intent>, String> {
        self.live()?;
        let ticket = self.ticket(id)?.clone();
        if ticket.status.is_terminal() {
            return Err(format!("Ticket {id} is {}.", ticket.status.column()));
        }
        let mut stops = Vec::new();
        if let (Status::InProgress, Some(session)) = (ticket.status, ticket.session) {
            let stop = Intent::Stop {
                ticket: id.into(),
                session,
            };
            if self.request(stop.clone(), at)? {
                stops.push(stop);
            }
        }
        self.emit(Event::EnvironmentBlocked {
            id: id.into(),
            reason: reason.into(),
            at,
        })?;
        self.escalate(
            id,
            &format!("{}{reason}", crate::workflow::work::ENVIRONMENT),
            at,
        )?;
        Ok(stops)
    }

    /// The user interrupts a running ticket without cancelling it.
    pub fn pause(&mut self, id: &str, at: u64) -> Result<Intent, String> {
        self.pause_because(id, None, at)
    }

    /// [`Self::pause`], for something other than the user: `reason` is shown.
    pub fn pause_because(
        &mut self,
        id: &str,
        reason: Option<&str>,
        at: u64,
    ) -> Result<Intent, String> {
        self.live()?;
        let ticket = self.ticket(id)?;
        let session = match (&ticket.status, &ticket.session) {
            (Status::InProgress, Some(s)) => s.clone(),
            _ => return Err(format!("Ticket {id} has no running chat to pause.")),
        };
        if ticket.paused.is_some() {
            return Err(format!("Ticket {id} is already paused."));
        }
        let intent = Intent::Pause {
            ticket: id.into(),
            session,
            round: ticket.pauses + 1,
        };
        self.request(intent.clone(), at)?;
        self.emit(Event::TicketPaused {
            id: id.into(),
            reason: reason.map(Into::into),
            at,
        })?;
        Ok(intent)
    }

    /// Continues the paused chat in its own session.
    pub fn resume(&mut self, id: &str, at: u64) -> Result<Intent, String> {
        self.live()?;
        let ticket = self.ticket(id)?;
        let (Some(_), Some(session)) = (ticket.paused, ticket.session.clone()) else {
            return Err(format!("Ticket {id} is not paused."));
        };
        let intent = Intent::Resume {
            ticket: id.into(),
            session,
            round: ticket.pauses,
        };
        self.request(intent.clone(), at)?;
        self.emit(Event::TicketResumed { id: id.into(), at })?;
        Ok(intent)
    }
}
