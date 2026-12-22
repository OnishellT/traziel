use super::engine::{Impact, State};
use super::engine_tests::{engine, fp, implement, no_docs, pass_all, spec};
use super::log::{EventLog, MemoryLog};
use super::metrics::*;
use crate::agent::TurnMetrics;
use std::collections::BTreeMap;

fn reported(input: u64) -> Option<TurnMetrics> {
    Some(TurnMetrics {
        input_tokens: input,
        output_tokens: input / 10,
        cache_read_tokens: input * 2,
        ..TurnMetrics::default()
    })
}

fn used(turns: u32, with_tokens: u32, input: u64, cost: Option<f64>) -> SessionUse {
    SessionUse {
        turns: Some(turns),
        turns_with_tokens: with_tokens,
        tokens: (with_tokens > 0).then_some(Tokens {
            input,
            output: input / 10,
            cache_read: input * 2,
            cache_write: 0,
        }),
        cost_usd: cost,
    }
}

/// `a` is verified, `b` is cancelled and `c` is still open. Times are seconds.
fn run() -> (MemoryLog, State) {
    let log = MemoryLog::default();
    let mut e = engine(
        &log,
        no_docs(),
        &[
            spec("a", "src/a", &[]),
            spec("b", "src/b", &[]),
            spec("c", "src/c", &[]),
        ],
    );
    implement(&mut e, "a", "7", "v1");
    pass_all(&mut e, "a", "review:9");
    e.close_ticket("a", 40).unwrap();
    e.cancel("b", "no longer needed", 50).unwrap();
    let state = e.state().clone();
    (log, state)
}

fn all(log: &MemoryLog) -> Vec<super::log::Stored> {
    log.load("run1").unwrap()
}

#[test]
fn time_is_split_between_running_waiting_and_review_and_open_work_runs_to_now() {
    let (log, state) = run();
    let m = aggregate(&all(&log), &state, &BTreeMap::new(), &BTreeMap::new(), 100);
    let a = &m.tickets[0];
    // Created at 16, dispatched at 20, handed in at 22, closed at 40.
    assert_eq!(
        (
            a.waiting_secs,
            a.running_secs,
            a.review_secs,
            a.elapsed_secs
        ),
        (4, 2, 18, 24)
    );
    assert_eq!(a.fate, Fate::Verified);
    let c = &m.tickets[2];
    assert_eq!(c.fate, Fate::Open);
    assert_eq!(
        c.elapsed_secs,
        100 - 16,
        "an open ticket is measured to now"
    );
    assert_eq!((m.verified, m.abandoned, m.open), (1, 1, 1));
}

#[test]
fn millisecond_times_read_like_seconds() {
    assert_eq!(secs(1_700_000_000), 1_700_000_000);
    assert_eq!(secs(1_700_000_000_123), 1_700_000_000);
}

#[test]
fn what_the_records_do_not_carry_is_not_measured_not_zero() {
    let (log, state) = run();
    let m = aggregate(&all(&log), &state, &BTreeMap::new(), &BTreeMap::new(), 100);
    let a = &m.tickets[0];
    assert_eq!(a.sessions, 1, "the implementer's chat");
    assert_eq!((a.turns, a.tokens, a.cost.usd), (None, None, None));
    assert!(!a.tokens_partial && !a.cost.partial());
    assert_eq!(m.cost_per_verified(), None);
    assert_eq!(m.abandoned_cost(), None);
}

#[test]
fn tokens_and_turns_are_summed_where_reported_and_flagged_when_some_are_missing() {
    let (log, state) = run();
    let mut usage = BTreeMap::new();
    // Three turns, only two with token figures.
    usage.insert("7".to_string(), used(3, 2, 1000, None));
    let m = aggregate(&all(&log), &state, &BTreeMap::new(), &usage, 100);
    let a = &m.tickets[0];
    assert_eq!(a.turns, Some(3));
    assert_eq!(
        a.tokens.map(|t| (t.input, t.output, t.cache_read)),
        Some((1000, 100, 2000))
    );
    assert!(a.tokens_partial);
    // No provider reports a cost: the money stays unmeasured.
    assert_eq!(a.cost.usd, None);
}

#[test]
fn a_ticket_whose_sessions_are_not_all_measured_is_partial() {
    let log = MemoryLog::default();
    let mut e = engine(&log, no_docs(), &[spec("a", "src/a", &[])]);
    implement(&mut e, "a", "7", "v1");
    // A second chat did the verification.
    e.request_verification("a", 23).unwrap();
    e.complete_intent(
        &e.state()
            .pending_intents()
            .iter()
            .find(|i| matches!(i, super::engine::Intent::Verify { .. }))
            .unwrap()
            .key(),
        Some("9"),
        24,
    )
    .unwrap();
    let state = e.state().clone();
    let mut usage = BTreeMap::new();
    usage.insert("7".to_string(), used(2, 2, 500, Some(0.25)));
    // Chat 9 has no receipts at all.
    let m = aggregate(&all(&log), &state, &BTreeMap::new(), &usage, 100);
    let a = &m.tickets[0];
    assert_eq!(a.sessions, 2);
    assert_eq!(a.cost.usd, Some(0.25));
    assert_eq!((a.cost.measured, a.cost.sessions), (1, 2));
    assert!(a.cost.partial(), "the total leaves one chat out");
    assert!(a.tokens_partial);
}

#[test]
fn cost_per_verified_ticket_is_flagged_partial_and_abandoned_tickets_are_reported() {
    let (log, state) = run();
    let mut usage = BTreeMap::new();
    usage.insert("7".to_string(), used(2, 2, 500, Some(0.40)));
    let m = aggregate(&all(&log), &state, &BTreeMap::new(), &usage, 100);
    let per = m.cost_per_verified().unwrap();
    assert_eq!((per.total_usd, per.tickets, per.measured), (0.40, 1, 1));
    assert!(!per.partial, "its only session was measured");
    // `b` was cancelled and has no chat: it is counted, with nothing measured.
    assert_eq!(m.abandoned, 1);
    assert_eq!(m.abandoned_cost(), None);
    assert_eq!(m.tickets[1].fate, Fate::Abandoned);

    // A verified ticket without a measured cost makes the figure partial.
    let log = MemoryLog::default();
    let mut e = engine(
        &log,
        no_docs(),
        &[spec("a", "src/a", &[]), spec("b", "src/b", &[])],
    );
    implement(&mut e, "a", "7", "v1");
    implement(&mut e, "b", "8", "v1");
    for id in ["a", "b"] {
        pass_all(&mut e, id, "review:9");
        e.close_ticket(id, 40).unwrap();
    }
    let state = e.state().clone();
    let mut usage = BTreeMap::new();
    usage.insert("7".to_string(), used(1, 1, 100, Some(1.0)));
    usage.insert("8".to_string(), used(1, 1, 100, None));
    let m = aggregate(&all(&log), &state, &BTreeMap::new(), &usage, 100);
    let per = m.cost_per_verified().unwrap();
    assert_eq!((per.tickets, per.measured), (2, 1));
    assert!(per.partial);
}

#[test]
fn a_cancelled_run_counts_its_unfinished_tickets_as_abandoned() {
    let log = MemoryLog::default();
    let mut e = engine(
        &log,
        no_docs(),
        &[spec("a", "src/a", &[]), spec("b", "src/b", &[])],
    );
    implement(&mut e, "a", "7", "v1");
    e.cancel_run("the user stopped it", 60).unwrap();
    let state = e.state().clone();
    let m = aggregate(&all(&log), &state, &BTreeMap::new(), &BTreeMap::new(), 500);
    assert_eq!((m.verified, m.abandoned, m.open), (0, 2, 0));
    // Their time stops where the run stopped, not at "now".
    assert!(
        m.tickets.iter().all(|t| t.elapsed_secs <= 60 - 16 + 1),
        "{:?}",
        m.tickets
    );
}

#[test]
fn attempts_reopenings_and_reused_checks_are_counted() {
    let log = MemoryLog::default();
    let mut e = engine(&log, no_docs(), &[spec("a", "src/a", &[])]);
    implement(&mut e, "a", "7", "v1");
    e.fail_attempt("a", "a compile error", 25).unwrap();
    e.schedule(40).unwrap();
    let key = e
        .state()
        .pending_intents()
        .into_iter()
        .find(|i| matches!(i, super::engine::Intent::Dispatch { .. }))
        .unwrap()
        .key();
    e.complete_intent(&key, Some("8"), 41).unwrap();
    e.submit("a", fp("v2"), 42).unwrap();
    pass_all(&mut e, "a", "review:9");
    e.close_ticket("a", 50).unwrap();
    // The code changed after it was closed: it lost its verification.
    e.invalidate(
        Impact::Ticket {
            id: "a".into(),
            fingerprints: fp("v3"),
        },
        60,
    )
    .unwrap();
    let state = e.state().clone();
    let mut reuse = BTreeMap::new();
    reuse.insert(super::checks::key("a", "unit"), (5, 2));
    // The same check id of another ticket is not this ticket's.
    reuse.insert(super::checks::key("other-ticket", "unit"), (9, 9));
    reuse.insert("unit".to_string(), (7, 7));
    let m = aggregate(&all(&log), &state, &reuse, &BTreeMap::new(), 100);
    let a = &m.tickets[0];
    assert_eq!(a.attempts, 2);
    assert_eq!(a.reopenings, 1);
    assert_eq!(
        (a.check_runs, a.reused_checks),
        (5, 2),
        "only its own checks"
    );
    assert_eq!(a.fate, Fate::Open, "it is open again");
}

#[test]
fn receipts_become_figures_and_a_chat_without_receipts_is_not_measured() {
    let none = use_of(std::iter::empty());
    assert_eq!((none.turns, none.tokens), (None, None));
    let some = use_of([reported(100), None, reported(50)].into_iter());
    assert_eq!(some.turns, Some(3));
    assert_eq!(some.turns_with_tokens, 2);
    assert_eq!(some.tokens.map(|t| t.input), Some(150));
    assert!(some.tokens_partial());
    // A turn whose provider reported nothing is not a zero-token turn.
    let silent = use_of([Some(TurnMetrics::default())].into_iter());
    assert_eq!((silent.turns, silent.tokens), (Some(1), None));
}

/// F1: reuse counts come from the ticket's own attempts: a ticket that
/// declares the same check id as another is not credited with its runs.
#[test]
fn reuse_counts_are_exact_per_ticket_even_for_a_shared_check_id() {
    use super::checks::{key, CaseState, HistoryEntry, ProcessEnd, Registry, Scope};
    let entry = |ticket: &str, attempt: u32, reused: bool| HistoryEntry {
        check: "unit".into(),
        ticket: ticket.into(),
        attempt,
        scope: Scope::All,
        state: CaseState::Pass,
        reused,
        ended: ProcessEnd::Exited,
        incomplete: None,
        evidence: "e".into(),
        at: 1,
        failed: vec![],
        passed: 1,
        total: 1,
    };
    let registry = Registry {
        checks: Default::default(),
        history: vec![
            entry("a", 1, false),
            entry("a", 2, true),
            entry("b", 1, false),
            entry("b", 2, true),
            entry("b", 3, true),
        ],
    };
    let reuse = reuse_of(&registry);
    assert_eq!(reuse[&key("a", "unit")], (2, 1));
    assert_eq!(reuse[&key("b", "unit")], (3, 2));
    let log = MemoryLog::default();
    let e = engine(
        &log,
        no_docs(),
        &[spec("a", "src/a", &[]), spec("b", "src/b", &[])],
    );
    let m = aggregate(&all(&log), e.state(), &reuse, &BTreeMap::new(), 100);
    let get = |t: &str| {
        let t = m.tickets.iter().find(|x| x.ticket == t).unwrap();
        (t.check_runs, t.reused_checks)
    };
    assert_eq!((get("a"), get("b")), ((2, 1), (3, 2)));
}
