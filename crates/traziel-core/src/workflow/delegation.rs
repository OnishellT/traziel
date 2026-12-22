//! A ticket handed to another chat: what was delegated, who works on it and
//! what holds it back. Everything is read from the replayed event log, so the
//! link to the chat and the reason survive a restart.
use super::engine::State;
use super::ticket::{Status, Ticket};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delegation {
    pub ticket: String,
    /// What was delegated.
    pub title: String,
    /// The chat that received it, once made (the last one if an attempt failed).
    pub session: Option<i64>,
    pub role: &'static str,
    pub harness: String,
    pub model: Option<String>,
    pub attempt: u32,
    /// When the chat was made.
    pub since: Option<u64>,
    /// Unfinished dependencies, as `<id> <title>`.
    pub waiting_on: Vec<String>,
    /// The first thing that holds it back, in words.
    pub blocker: Option<String>,
    /// When the ticket was handed to the user (retries exhausted, environment
    /// blocker): their decision is due. It names the escalation they answer.
    pub escalation: Option<u64>,
    /// Failures of its attempts, oldest first.
    pub errors: Vec<String>,
}

impl State {
    /// The delegation of ticket `id`; `None` for an unknown ticket.
    pub fn delegation(&self, id: &str) -> Option<Delegation> {
        let ticket = self.ticket(id)?;
        let waiting_on: Vec<String> = self
            .waiting_on(id)
            .into_iter()
            .map(|dep| match self.ticket(&dep) {
                Some(t) => format!("{dep} {}", t.spec.title),
                None => dep,
            })
            .collect();
        Some(Delegation {
            ticket: id.into(),
            title: ticket.spec.title.clone(),
            // The running chat, or the last one while no attempt runs.
            session: ticket
                .session
                .as_deref()
                .or(ticket.last_session.as_deref())
                .and_then(|s| s.parse().ok()),
            role: ticket.role.label(),
            harness: ticket.harness.clone(),
            model: ticket.model.clone(),
            attempt: ticket.attempts,
            since: ticket.delegated_at,
            blocker: blocker(ticket, &waiting_on),
            escalation: ticket.escalation.as_ref().map(|e| e.at),
            errors: ticket.errors.clone(),
            waiting_on,
        })
    }
}

/// A reason is a line, not a log: the first line, 160 characters at most.
fn brief(reason: &str) -> String {
    let line = reason.lines().next().unwrap_or_default().trim();
    let mut out: String = line.chars().take(160).collect();
    if out.chars().count() < line.chars().count() {
        out.push('…');
    }
    out
}

pub(super) fn blocker(ticket: &Ticket, waiting_on: &[String]) -> Option<String> {
    if matches!(ticket.status, Status::Done | Status::Cancelled) {
        return None;
    }
    // What is missing, not who must act: the user sees it as blocked.
    if let Some(missing) = ticket.environment_block() {
        return Some(brief(&format!("Blocked \u{b7} {missing}")));
    }
    if let Some(escalation) = &ticket.escalation {
        return Some(brief(&format!("Needs you: {}", escalation.reason)));
    }
    if let Some(reason) = &ticket.blocked {
        return Some(brief(reason));
    }
    if ticket.paused.is_some() {
        return Some(brief(ticket.paused_why.as_deref().unwrap_or("Paused")));
    }
    if let Some(first) = waiting_on.first() {
        let id = first.split_once(' ').map_or(first.as_str(), |(id, _)| id);
        return Some(match waiting_on.len() {
            1 => format!("Waiting for {id}"),
            n => format!("Waiting for {id} +{}", n - 1),
        });
    }
    ticket
        .wait
        .as_ref()
        .map(|(_, why)| format!("Waiting to {why}"))
}

#[cfg(test)]
mod tests {
    use super::super::engine::{Config, Engine, Intent, IntentState};
    use super::super::engine_tests::{engine_with, spec};
    use super::super::settings::RoleAssignment;
    use super::super::spec::{Level, Profile};
    use crate::store::Store;

    fn config() -> Config {
        Config {
            implement: RoleAssignment {
                harness: "claude".into(),
                model: Some("sonnet".into()),
            },
            ..Config::default()
        }
    }

    #[test]
    fn a_delegation_says_what_who_and_why_and_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("native.sqlite3");
        let (before_a, before_b);
        {
            let store = Store::open(&db).unwrap();
            let mut e = engine_with(
                &store,
                config(),
                &[spec("a", "src/a", &[]), spec("b", "src/b", &["a"])],
                Profile::Medium,
                Level::Low,
            );
            let intents = e.schedule(20).unwrap();
            assert!(
                matches!(intents.as_slice(), [Intent::Dispatch { ticket, .. }] if ticket == "a")
            );
            // Not handed over yet: no chat, and the ticket says why it waits.
            let a = e.state().delegation("a").unwrap();
            assert_eq!((a.session, a.since), (None, None));
            let b = e.state().delegation("b").unwrap();
            assert_eq!(b.session, None);
            assert_eq!(b.blocker.as_deref(), Some("Waiting for a"));
            assert_eq!(b.waiting_on, ["a Ticket a"]);

            e.complete_intent("dispatch:a:1", Some("7"), 21).unwrap();
            let a = e.state().delegation("a").unwrap();
            assert_eq!(a.session, Some(7));
            assert_eq!(a.since, Some(21));
            assert_eq!(a.title, "Ticket a");
            assert_eq!((a.role, a.harness.as_str()), ("Implement", "claude"));
            assert_eq!(a.model.as_deref(), Some("sonnet"));
            assert_eq!((a.attempt, a.blocker), (1, None));
            before_a = e.state().delegation("a").unwrap();
            before_b = e.state().delegation("b").unwrap();
        }
        // The link is derived from stored events only.
        let store = Store::open(&db).unwrap();
        let e = Engine::open(&store, config(), "run1").unwrap();
        assert_eq!(e.state().delegation("a").unwrap(), before_a);
        assert_eq!(e.state().delegation("b").unwrap(), before_b);
        assert!(e.state().delegation("nope").is_none());
        assert!(matches!(
            e.state().intents["dispatch:a:1"].state,
            IntentState::Done { .. }
        ));
    }

    #[test]
    fn what_holds_a_ticket_back_is_the_users_decision_first() {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let mut e = engine_with(
            &store,
            config(),
            &[spec("a", "src/a", &[]), spec("b", "src/b", &["a"])],
            Profile::Medium,
            Level::Low,
        );
        e.schedule(20).unwrap();
        e.complete_intent("dispatch:a:1", Some("7"), 21).unwrap();
        e.environment_blocked("a", "quota reached", 22).unwrap();
        let a = e.state().delegation("a").unwrap();
        let why = a.blocker.unwrap();
        assert_eq!(why, "Blocked \u{b7} quota reached");
        assert!(why.chars().count() <= 161, "a reason is a line, not a log");
        // A dependency that is not done still reads as a wait for the other.
        assert_eq!(
            e.state().delegation("b").unwrap().blocker.as_deref(),
            Some("Waiting for a")
        );
    }

    #[test]
    fn a_failed_attempt_keeps_the_link_to_the_chat_that_had_the_ticket() {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let mut e = engine_with(
            &store,
            config(),
            &[spec("a", "src/a", &[])],
            Profile::Small,
            Level::Low,
        );
        e.schedule(20).unwrap();
        e.complete_intent("dispatch:a:1", Some("7"), 21).unwrap();
        e.fail_attempt("a", "the harness is missing", 22).unwrap();
        let t = e.state().ticket("a").unwrap();
        assert_eq!(t.session, None, "no attempt is running");
        let d = e.state().delegation("a").unwrap();
        assert_eq!((d.session, d.since), (Some(7), None));
        // The next attempt's chat replaces it.
        e.schedule(30).unwrap();
        e.complete_intent("dispatch:a:2", Some("9"), 31).unwrap();
        assert_eq!(e.state().delegation("a").unwrap().session, Some(9));
    }
}
