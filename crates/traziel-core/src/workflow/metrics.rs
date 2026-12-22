//! Local measures of a run, per ticket and for the run: how long it took and
//! where the time went, how many attempts, reopenings and reused checks, and
//! what the sessions that worked on it used. Everything is derived from data
//! the app already keeps (the run's events, `checks.json` and the turn
//! receipts of each chat); nothing is sent anywhere, no conversation is copied
//! and no number is estimated.
//!
//! * A figure the existing records do not carry is `None` ("not measured"),
//!   never zero and never a guess. Today the turn receipts carry tokens in,
//!   out and cache; no provider reports a cost there, so cost is not measured
//!   until one does ([`SessionUse::cost_usd`]).
//! * "Cost per verified ticket" sums the measured costs of the sessions of
//!   that ticket and says so when some of its sessions were not measured
//!   ([`Cost::partial`]).
//! * Tickets that were cancelled, or left unfinished when the run was
//!   cancelled, are counted beside the verified ones, so leaving the failures
//!   out cannot improve the picture.
//!
//! Event times come from the caller of the engine: seconds in the core tests
//! and fixtures, milliseconds in the app. [`secs`] reads both.
use super::checks::Registry;
use super::engine::{Event, Intent, IntentState, State};
use super::log::{EventLog, Stored};
use super::ticket::Status;
use crate::store::Store;
use std::collections::BTreeMap;
use std::path::Path;

/// What happened to a ticket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    /// The engine closed it: checks, evidence and an independent verdict.
    Verified,
    /// Cancelled, or still unfinished when the run was cancelled.
    Abandoned,
    /// Still going, waiting or blocked.
    Open,
}
impl Fate {
    pub fn label(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Abandoned => "abandoned",
            Self::Open => "open",
        }
    }
}

/// Tokens a provider reported for turns. Each part may be absent: a provider
/// that reports no cache figures leaves them out, they are not zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}
impl Tokens {
    fn add(&mut self, other: Tokens) {
        self.input += other.input;
        self.output += other.output;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
    }
}

/// What the stored turn receipts of one chat say it used.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SessionUse {
    /// Turns (provider runs) the chat made; `None` when it has no receipts.
    pub turns: Option<u32>,
    /// Turns that carried token figures.
    pub turns_with_tokens: u32,
    /// Sum over the turns that carried figures; `None` when none did.
    pub tokens: Option<Tokens>,
    /// A cost the provider reported for the chat. No receipt carries one yet,
    /// so this stays `None` for every chat the app reads today.
    pub cost_usd: Option<f64>,
}
impl SessionUse {
    /// Some turns reported tokens and some did not.
    pub fn tokens_partial(&self) -> bool {
        self.turns.is_some_and(|t| self.turns_with_tokens < t) && self.turns_with_tokens > 0
    }
}

/// The sum of the measured costs of a ticket's sessions.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cost {
    /// `None`: no session of the ticket reported a cost.
    pub usd: Option<f64>,
    /// Sessions of the ticket that reported one, out of `sessions`.
    pub measured: usize,
    pub sessions: usize,
}
impl Cost {
    /// The total leaves out sessions that were not measured.
    pub fn partial(&self) -> bool {
        self.usd.is_some() && self.measured < self.sessions
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TicketMetrics {
    pub ticket: String,
    pub title: String,
    pub fate: Fate,
    /// First appearance to its end (or to now while open), in seconds.
    pub elapsed_secs: u64,
    /// With a chat working on it.
    pub running_secs: u64,
    /// Queued, waiting for a dependency or a retry, paused or blocked.
    pub waiting_secs: u64,
    /// Handed in, until its checks and verifier closed it.
    pub review_secs: u64,
    /// Dispatches, the first one included.
    pub attempts: u32,
    /// Times it lost its verification after it had been closed.
    pub reopenings: u32,
    /// Runs of its checks answered from an earlier pass, and runs of them.
    pub reused_checks: u32,
    pub check_runs: u32,
    /// Chats that implemented or verified it.
    pub sessions: usize,
    /// Turns of those chats; `None` when none of them has receipts.
    pub turns: Option<u32>,
    pub tokens: Option<Tokens>,
    /// Some chats (or turns) of the ticket have no token figures.
    pub tokens_partial: bool,
    pub cost: Cost,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunMetrics {
    pub tickets: Vec<TicketMetrics>,
    pub verified: usize,
    pub abandoned: usize,
    pub open: usize,
    /// Run start to acceptance (or to now), in seconds.
    pub elapsed_secs: u64,
    /// Chats that served the run, not one ticket (contract review, plan,
    /// documents): not attributed to any ticket's cost.
    pub shared_sessions: usize,
    pub shared_turns: Option<u32>,
    pub shared_tokens: Option<Tokens>,
}
impl RunMetrics {
    /// Measured cost of the verified tickets and how many of them it covers:
    /// `(sum, tickets with a measured cost, verified tickets, partial)`.
    /// Abandoned tickets are listed in [`Self::abandoned_cost`] instead of
    /// being dropped from the picture.
    pub fn cost_per_verified(&self) -> Option<CostPerTicket> {
        self.cost_of(Fate::Verified)
    }
    pub fn abandoned_cost(&self) -> Option<CostPerTicket> {
        self.cost_of(Fate::Abandoned)
    }
    fn cost_of(&self, fate: Fate) -> Option<CostPerTicket> {
        let tickets: Vec<&TicketMetrics> = self.tickets.iter().filter(|t| t.fate == fate).collect();
        let measured: Vec<f64> = tickets.iter().filter_map(|t| t.cost.usd).collect();
        if measured.is_empty() {
            return None;
        }
        let total: f64 = measured.iter().sum();
        Some(CostPerTicket {
            total_usd: total,
            per_ticket_usd: total / measured.len() as f64,
            tickets: tickets.len(),
            measured: measured.len(),
            // A ticket whose own total leaves sessions out makes it partial.
            partial: measured.len() < tickets.len() || tickets.iter().any(|t| t.cost.partial()),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CostPerTicket {
    pub total_usd: f64,
    /// The total over the tickets that have a measured cost.
    pub per_ticket_usd: f64,
    pub tickets: usize,
    pub measured: usize,
    pub partial: bool,
}

/// Seconds from an event time that may be in seconds or in milliseconds.
pub fn secs(at: u64) -> u64 {
    // Seconds reach 10^11 in the year 5138; milliseconds passed it in 1973.
    if at >= 100_000_000_000 {
        at / 1000
    } else {
        at
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Waiting,
    Running,
    Review,
    Done,
    Cancelled,
}

#[derive(Clone)]
struct Clock {
    phase: Phase,
    since: u64,
    created: u64,
    ended: Option<u64>,
    running: u64,
    waiting: u64,
    review: u64,
    reopenings: u32,
}
impl Clock {
    fn to(&mut self, phase: Phase, at: u64) {
        // A closed ticket only moves again when it is reopened.
        match self.phase {
            Phase::Cancelled => return,
            Phase::Done if phase != Phase::Review => return,
            _ => {}
        }
        let spent = at.saturating_sub(self.since);
        match self.phase {
            Phase::Waiting => self.waiting += spent,
            Phase::Running => self.running += spent,
            Phase::Review => self.review += spent,
            Phase::Done | Phase::Cancelled => {}
        }
        if matches!(phase, Phase::Done | Phase::Cancelled) {
            self.ended = Some(at);
        } else {
            self.ended = None;
        }
        self.phase = phase;
        self.since = at;
    }
}

/// Pure: `events` are the run's stored events in order, `state` their replay,
/// `reuse` maps a ticket's check ([`super::checks::key`]) to `(runs, reused runs)` from `checks.json`, `usage`
/// maps a chat id to what its receipts say, and `now` closes what is open.
pub fn aggregate(
    events: &[Stored],
    state: &State,
    reuse: &BTreeMap<String, (u32, u32)>,
    usage: &BTreeMap<String, SessionUse>,
    now: u64,
) -> RunMetrics {
    let now = secs(now);
    let mut clocks: BTreeMap<String, Clock> = BTreeMap::new();
    let mut cancelled_at: Option<u64> = None;
    for stored in events {
        match &stored.event {
            Event::TicketCreated { spec, at, .. } => {
                let at = secs(*at);
                clocks.entry(spec.id.clone()).or_insert(Clock {
                    phase: Phase::Waiting,
                    since: at,
                    created: at,
                    ended: None,
                    running: 0,
                    waiting: 0,
                    review: 0,
                    reopenings: 0,
                });
            }
            Event::IntentRequested {
                intent: Intent::Dispatch { ticket, .. },
                at,
                ..
            } => move_to(&mut clocks, ticket, Phase::Running, *at),
            Event::TicketResumed { id, at } => move_to(&mut clocks, id, Phase::Running, *at),
            Event::AttemptFailed { id, at, .. }
            | Event::TicketPaused { id, at, .. }
            | Event::EnvironmentBlocked { id, at, .. }
            | Event::TicketBlocked { id, at, .. }
            | Event::TicketUnblocked { id, at } => {
                move_to(&mut clocks, id, Phase::Waiting, *at);
            }
            Event::Submitted { id, at, .. } => move_to(&mut clocks, id, Phase::Review, *at),
            Event::EscalationResolved {
                id, decision, at, ..
            } => {
                use super::ticket::Decision;
                match decision {
                    Decision::Retry => move_to(&mut clocks, id, Phase::Waiting, *at),
                    Decision::Verify => move_to(&mut clocks, id, Phase::Review, *at),
                    Decision::Cancel => {}
                }
            }
            Event::TicketClosed { id, at, .. } => move_to(&mut clocks, id, Phase::Done, *at),
            Event::TicketCancelled { id, at, .. } => {
                move_to(&mut clocks, id, Phase::Cancelled, *at)
            }
            Event::Invalidated { tickets, at } => {
                for inv in tickets {
                    if let Some(c) = clocks.get_mut(&inv.ticket) {
                        if c.phase == Phase::Done {
                            c.reopenings += 1;
                            c.to(Phase::Review, secs(*at));
                        }
                    }
                }
            }
            Event::RunCancelled { at, .. } => cancelled_at = Some(secs(*at)),
            _ => {}
        }
    }

    // Sessions: the chats made for each ticket, and those made for the run.
    let mut by_ticket: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut shared: Vec<&str> = Vec::new();
    for record in state.intents.values() {
        let IntentState::Done {
            session: Some(session),
        } = &record.state
        else {
            continue;
        };
        match &record.intent {
            Intent::Dispatch { ticket, .. } | Intent::Verify { ticket, .. } => {
                by_ticket.entry(ticket).or_default().push(session);
            }
            Intent::Review { .. }
            | Intent::Reconcile { .. }
            | Intent::Plan { .. }
            | Intent::Audit { .. } => shared.push(session),
            _ => {}
        }
    }
    let totals = |sessions: &[&str]| -> (Option<u32>, Option<Tokens>, bool, Cost) {
        let mut turns: Option<u32> = None;
        let mut tokens: Option<Tokens> = None;
        let mut partial = false;
        let mut cost = Cost {
            sessions: sessions.len(),
            ..Cost::default()
        };
        for session in sessions {
            let Some(used) = usage.get(*session) else {
                partial = true;
                continue;
            };
            match used.turns {
                Some(t) => turns = Some(turns.unwrap_or(0) + t),
                None => partial = true,
            }
            match used.tokens {
                Some(t) => tokens.get_or_insert_with(Tokens::default).add(t),
                None => partial = true,
            }
            partial |= used.tokens_partial();
            if let Some(usd) = used.cost_usd {
                cost.usd = Some(cost.usd.unwrap_or(0.) + usd);
                cost.measured += 1;
            }
        }
        (turns, tokens, partial && tokens.is_some(), cost)
    };

    let mut out = RunMetrics {
        elapsed_secs: state
            .accepted_at
            .map(secs)
            .unwrap_or(now)
            .saturating_sub(secs(state.started_at)),
        ..RunMetrics::default()
    };
    for ticket in &state.tickets {
        let id = ticket.id();
        let mut clock = clocks.get(id).cloned().unwrap_or(Clock {
            phase: Phase::Waiting,
            since: now,
            created: now,
            ended: None,
            running: 0,
            waiting: 0,
            review: 0,
            reopenings: 0,
        });
        let fate = match (ticket.status, cancelled_at) {
            (Status::Done, _) => Fate::Verified,
            (Status::Cancelled, _) => Fate::Abandoned,
            (_, Some(_)) => Fate::Abandoned,
            _ => Fate::Open,
        };
        // Open time runs to now, or to the cancellation of the run.
        let end = match (clock.ended, fate) {
            (Some(at), _) => at,
            (None, Fate::Abandoned) => cancelled_at.unwrap_or(now),
            _ => now,
        };
        if clock.ended.is_none() {
            let phase = clock.phase;
            clock.to(phase, end);
        }
        let sessions: Vec<&str> = by_ticket.get(id).cloned().unwrap_or_default();
        let (turns, tokens, tokens_partial, cost) = totals(&sessions);
        // Results are kept per ticket (`checks::key`), so these are the
        // ticket's own runs and the ones it reused, exactly.
        let (check_runs, reused_checks) = ticket
            .spec
            .checks
            .iter()
            .filter_map(|c| reuse.get(&super::checks::key(id, &c.id)))
            .fold((0, 0), |(runs, reused), (r, u)| (runs + r, reused + u));
        let metrics = TicketMetrics {
            ticket: id.into(),
            title: ticket.spec.title.clone(),
            fate,
            elapsed_secs: end.saturating_sub(clock.created),
            running_secs: clock.running,
            waiting_secs: clock.waiting,
            review_secs: clock.review,
            attempts: ticket.attempts,
            reopenings: clock.reopenings,
            reused_checks,
            check_runs,
            sessions: sessions.len(),
            turns,
            tokens,
            tokens_partial,
            cost,
        };
        match fate {
            Fate::Verified => out.verified += 1,
            Fate::Abandoned => out.abandoned += 1,
            Fate::Open => out.open += 1,
        }
        out.tickets.push(metrics);
    }
    let (turns, tokens, _, _) = totals(&shared);
    out.shared_sessions = shared.len();
    out.shared_turns = turns;
    out.shared_tokens = tokens;
    out
}

fn move_to(clocks: &mut BTreeMap<String, Clock>, id: &str, phase: Phase, at: u64) {
    if let Some(c) = clocks.get_mut(id) {
        c.to(phase, secs(at));
    }
}

/// `(runs, reused runs)` per ticket and check ([`super::checks::key`]), from
/// the run's `checks.json`.
pub fn reuse_of(registry: &Registry) -> BTreeMap<String, (u32, u32)> {
    let mut out: BTreeMap<String, (u32, u32)> = BTreeMap::new();
    for entry in &registry.history {
        let slot = out
            .entry(super::checks::key(&entry.ticket, &entry.check))
            .or_default();
        slot.0 += 1;
        slot.1 += u32::from(entry.reused);
    }
    out
}

/// What the stored turn receipts of chat `session` say. The existing record
/// of use, read as it is: a chat without receipts is not measured.
pub fn session_use(store: &Store, session: &str) -> SessionUse {
    let Ok(id) = session.parse::<i64>() else {
        return SessionUse::default();
    };
    let Ok(Some(settings)) = store.agent_settings(id) else {
        return SessionUse::default();
    };
    use_of(settings.turns.values().map(|t| t.metrics))
}

/// The receipts as figures: one item per turn, with its metrics when the
/// provider reported any.
pub fn use_of(turns: impl Iterator<Item = Option<crate::agent::TurnMetrics>>) -> SessionUse {
    let mut out = SessionUse::default();
    let mut count = 0u32;
    for metrics in turns {
        count += 1;
        if let Some(m) = metrics.filter(|m| m.reported()) {
            out.turns_with_tokens += 1;
            out.tokens.get_or_insert_with(Tokens::default).add(Tokens {
                input: m.input_tokens,
                output: m.output_tokens,
                cache_read: m.cache_read_tokens,
                cache_write: m.cache_write_tokens,
            });
        }
    }
    out.turns = (count > 0).then_some(count);
    out
}

/// Blocking store and file I/O: the metrics of one run.
pub fn load(store: &Store, data_dir: &Path, run: &str, now: u64) -> Result<RunMetrics, String> {
    let events = EventLog::load(store, run)?;
    let state = State::replay(run, &events);
    let registry = super::checks::load_registry(data_dir, run).unwrap_or_default();
    let mut usage = BTreeMap::new();
    for record in state.intents.values() {
        if let IntentState::Done {
            session: Some(session),
        } = &record.state
        {
            usage
                .entry(session.clone())
                .or_insert_with(|| session_use(store, session));
        }
    }
    Ok(aggregate(
        &events,
        &state,
        &reuse_of(&registry),
        &usage,
        now,
    ))
}
