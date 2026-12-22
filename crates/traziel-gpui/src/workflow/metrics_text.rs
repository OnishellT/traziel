//! The words of the run's "Metrics" section: units on every figure and
//! "not measured" wherever the stored records carry nothing. Pure, so the
//! labels are tested without a window.
use traziel_core::workflow::metrics::{CostPerTicket, Fate, RunMetrics, TicketMetrics, Tokens};

pub(crate) const NOT_MEASURED: &str = "not measured";

/// `75` is "1 min 15 s"; under a minute only seconds; from an hour "1 h 5 min".
pub(crate) fn duration(secs: u64) -> String {
    match secs {
        0 => "0 s".into(),
        s if s < 60 => format!("{s} s"),
        s if s < 3600 => match s % 60 {
            0 => format!("{} min", s / 60),
            r => format!("{} min {r} s", s / 60),
        },
        s => match (s % 3600) / 60 {
            0 => format!("{} h", s / 3600),
            m => format!("{} h {m} min", s / 3600),
        },
    }
}

fn count(n: u64) -> String {
    match n {
        n if n < 1000 => n.to_string(),
        n if n < 1_000_000 => format!("{:.1}k", n as f64 / 1000.),
        n => format!("{:.1}M", n as f64 / 1_000_000.),
    }
}

pub(crate) fn tokens(t: Option<Tokens>, partial: bool) -> String {
    let Some(t) = t else {
        return format!("tokens {NOT_MEASURED}");
    };
    format!(
        "tokens in {} \u{b7} out {} \u{b7} cache read {}{}",
        count(t.input),
        count(t.output),
        count(t.cache_read),
        if partial { " (partly measured)" } else { "" }
    )
}

fn usd(value: f64) -> String {
    format!("US$ {value:.2}")
}

fn cost(t: &TicketMetrics) -> String {
    match t.cost.usd {
        None => format!("cost {NOT_MEASURED}"),
        Some(v) if t.cost.partial() => format!(
            "cost {} (partial: {} of {} chats measured)",
            usd(v),
            t.cost.measured,
            t.cost.sessions
        ),
        Some(v) => format!("cost {}", usd(v)),
    }
}

fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// What the collapsed section says.
pub(crate) fn summary(m: &RunMetrics) -> String {
    let mut parts = vec![format!(
        "{} verified \u{b7} {} abandoned \u{b7} {} open",
        m.verified, m.abandoned, m.open
    )];
    parts.push(duration(m.elapsed_secs));
    parts.push(match m.cost_per_verified() {
        Some(c) => per_ticket(&c),
        None => format!("cost {NOT_MEASURED}"),
    });
    parts.join(" \u{b7} ")
}

fn per_ticket(c: &CostPerTicket) -> String {
    format!(
        "{} per verified ticket{}",
        usd(c.per_ticket_usd),
        if c.partial {
            format!(" (partial: {} of {} measured)", c.measured, c.tickets)
        } else {
            String::new()
        }
    )
}

/// The head of a ticket's card: who and how it ended.
pub(crate) fn head(t: &TicketMetrics) -> String {
    format!("{} \u{b7} {}", t.ticket, t.fate.label())
}

/// The facts of a ticket, one line each, with their units.
pub(crate) fn facts(t: &TicketMetrics) -> Vec<String> {
    vec![
        format!(
            "{} in total: {} working, {} waiting (queued, blocked or paused), {} in review",
            duration(t.elapsed_secs),
            duration(t.running_secs),
            duration(t.waiting_secs),
            duration(t.review_secs)
        ),
        format!(
            "{} \u{b7} {} \u{b7} {}",
            plural(u64::from(t.attempts), "attempt", "attempts"),
            plural(u64::from(t.reopenings), "reopening", "reopenings"),
            if t.check_runs == 0 {
                "no check runs recorded".to_string()
            } else {
                format!("{} of {} check runs reused", t.reused_checks, t.check_runs)
            }
        ),
        format!(
            "{} in {} \u{b7} {}",
            match t.turns {
                Some(n) => plural(u64::from(n), "turn", "turns"),
                None => format!("turns {NOT_MEASURED}"),
            },
            plural(t.sessions as u64, "chat", "chats"),
            tokens(t.tokens, t.tokens_partial)
        ),
        cost(t),
    ]
}

/// The run's totals, below the tickets: what the per-ticket cost covers and
/// the work that never finished, which is counted rather than left out.
pub(crate) fn totals(m: &RunMetrics) -> Vec<String> {
    let mut out = Vec::new();
    out.push(match m.cost_per_verified() {
        Some(c) => {
            format!(
                "Cost per verified ticket: {} from {} of {} verified tickets",
                usd(c.per_ticket_usd),
                c.measured,
                c.tickets
            ) + if c.partial { " (partial)" } else { "" }
        }
        None => format!("Cost per verified ticket: {NOT_MEASURED}"),
    });
    let abandoned: Vec<&TicketMetrics> = m
        .tickets
        .iter()
        .filter(|t| t.fate == Fate::Abandoned)
        .collect();
    out.push(format!(
        "{} abandoned or cancelled, counted here: {}",
        abandoned.len(),
        if abandoned.is_empty() {
            "none".to_string()
        } else {
            match m.abandoned_cost() {
                Some(c) => format!("they cost {}", usd(c.total_usd)),
                None => format!(
                    "{} spent {NOT_MEASURED}, {} working",
                    abandoned
                        .iter()
                        .map(|t| t.ticket.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                    duration(abandoned.iter().map(|t| t.running_secs).sum())
                ),
            }
        }
    ));
    if m.shared_sessions > 0 {
        out.push(format!(
            "{} for the contract, plan and documents, not charged to any ticket \u{b7} {}",
            plural(m.shared_sessions as u64, "chat", "chats"),
            tokens(m.shared_tokens, false)
        ));
    }
    out.push(
        "Only what the chats' records carry is shown: no provider reports a cost there yet, and nothing is estimated."
            .into(),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use traziel_core::workflow::metrics::Cost;

    fn ticket(fate: Fate) -> TicketMetrics {
        TicketMetrics {
            ticket: "floor".into(),
            title: "Floor".into(),
            fate,
            elapsed_secs: 250,
            running_secs: 120,
            waiting_secs: 30,
            review_secs: 100,
            attempts: 2,
            reopenings: 1,
            reused_checks: 1,
            check_runs: 4,
            sessions: 2,
            turns: Some(5),
            tokens: Some(Tokens {
                input: 12_300,
                output: 1_200,
                cache_read: 40_000,
                cache_write: 0,
            }),
            tokens_partial: true,
            cost: Cost {
                usd: None,
                measured: 0,
                sessions: 2,
            },
        }
    }

    #[test]
    fn durations_read_in_the_largest_units() {
        assert_eq!(duration(0), "0 s");
        assert_eq!(duration(45), "45 s");
        assert_eq!(duration(75), "1 min 15 s");
        assert_eq!(duration(3600), "1 h");
        assert_eq!(duration(3900), "1 h 5 min");
    }

    #[test]
    fn what_is_not_in_the_records_says_not_measured_with_its_units_beside_the_rest() {
        let lines = facts(&ticket(Fate::Verified));
        assert_eq!(
            lines[0],
            "4 min 10 s in total: 2 min working, 30 s waiting (queued, blocked or paused), 1 min 40 s in review"
        );
        assert_eq!(
            lines[1],
            "2 attempts \u{b7} 1 reopening \u{b7} 1 of 4 check runs reused"
        );
        assert_eq!(
            lines[2],
            "5 turns in 2 chats \u{b7} tokens in 12.3k \u{b7} out 1.2k \u{b7} cache read 40.0k (partly measured)"
        );
        assert_eq!(lines[3], "cost not measured");
        let mut bare = ticket(Fate::Open);
        bare.turns = None;
        bare.tokens = None;
        assert!(facts(&bare)[2].starts_with("turns not measured in 2 chats"));
        assert!(facts(&bare)[2].ends_with("tokens not measured"));
    }

    #[test]
    fn a_cost_that_leaves_chats_out_says_so() {
        let mut t = ticket(Fate::Verified);
        t.cost = Cost {
            usd: Some(0.4),
            measured: 1,
            sessions: 2,
        };
        assert_eq!(
            facts(&t)[3],
            "cost US$ 0.40 (partial: 1 of 2 chats measured)"
        );
    }

    #[test]
    fn the_totals_count_the_abandoned_tickets_and_never_invent_a_cost() {
        let m = RunMetrics {
            tickets: vec![ticket(Fate::Verified), ticket(Fate::Abandoned)],
            verified: 1,
            abandoned: 1,
            elapsed_secs: 600,
            ..RunMetrics::default()
        };
        assert_eq!(
            summary(&m),
            "1 verified \u{b7} 1 abandoned \u{b7} 0 open \u{b7} 10 min \u{b7} cost not measured"
        );
        let lines = totals(&m);
        assert_eq!(lines[0], "Cost per verified ticket: not measured");
        assert!(
            lines[1]
                .starts_with("1 abandoned or cancelled, counted here: floor spent not measured"),
            "{}",
            lines[1]
        );
    }
}
