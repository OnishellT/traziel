use super::attention::{notice, Announced, Kind};
use super::engine::Config;
use super::engine_tests::{engine, fp, implement, no_docs, pass_all, spec};
use super::flow::SCOPE_GUARD;
use super::log::MemoryLog;
use super::ticket::Outcome;
use super::work::Work;

#[test]
fn a_result_for_another_version_is_marked_and_repeating_on_the_current_one_clears_it() {
    let mut e = engine(MemoryLog::default(), no_docs(), &[spec("a", "src/a", &[])]);
    implement(&mut e, "a", "7", "v1");
    let old = e.stamp("a", 23).unwrap();
    // The agent handed in a new version while the checks of v1 were running.
    e.submit("a", fp("v2"), 25).unwrap();
    e.record_check(
        &old,
        "unit",
        Outcome::Pass,
        None,
        Some("ev/old.log"),
        None,
        26,
    )
    .unwrap();
    let t = e.state().ticket("a").unwrap();
    assert_eq!(t.stale_checks(), ["unit"]);
    assert_eq!(t.work(), Work::OtherVersion);
    assert_eq!(t.work().label(), "Another version was checked");
    let items = e.state().attention();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].kind, Kind::OtherVersion);
    assert_eq!(items[0].kind.action(), "Repeat on current");
    assert!(items[0].brief.contains("unit"));

    let now = e.stamp("a", 27).unwrap();
    e.record_check(
        &now,
        "unit",
        Outcome::Pass,
        None,
        Some("ev/now.log"),
        None,
        28,
    )
    .unwrap();
    let t = e.state().ticket("a").unwrap();
    assert!(t.stale_checks().is_empty());
    assert_eq!(t.work(), Work::InReview);
    assert!(e.state().attention().is_empty());
}

#[test]
fn an_environment_block_says_what_is_missing_and_is_not_a_plain_decision() {
    let mut e = engine(MemoryLog::default(), no_docs(), &[spec("a", "src/a", &[])]);
    implement(&mut e, "a", "7", "v1");
    e.environment_blocked("a", "node is not installed", 30)
        .unwrap();
    let t = e.state().ticket("a").unwrap();
    assert_eq!(t.environment_block(), Some("node is not installed"));
    let items = e.state().attention();
    assert_eq!(
        (items[0].kind, items[0].brief.as_str()),
        (Kind::Environment, "node is not installed")
    );
    assert_eq!(
        e.state().delegation("a").unwrap().blocker.as_deref(),
        Some("Blocked \u{b7} node is not installed")
    );
    // Retries running out is a decision, not an environment block.
    let config = Config {
        max_retries: 0,
        ..no_docs()
    };
    let mut e = engine(MemoryLog::default(), config, &[spec("a", "src/a", &[])]);
    implement(&mut e, "a", "7", "v1");
    e.fail_attempt("a", "boom", 30).unwrap();
    assert_eq!(e.state().attention()[0].kind, Kind::Decision);
}

#[test]
fn an_edit_outside_the_scope_and_a_blocked_check_join_the_same_list() {
    let mut e = engine(MemoryLog::default(), no_docs(), &[spec("a", "src/a", &[])]);
    implement(&mut e, "a", "7", "v1");
    e.raise_finding(
        Some("a"),
        "Edited outside the declared scope: src/other.rs.",
        true,
        SCOPE_GUARD,
        24,
    )
    .unwrap();
    // A review finding of a person is not the scope guard's.
    e.raise_finding(Some("a"), "Rename it", true, "review:9", 24)
        .unwrap();
    let blocked = e.stamp("a", 25).unwrap();
    e.record_check(
        &blocked,
        "unit",
        Outcome::Blocked,
        None,
        Some("ev/unit.log"),
        Some("unit: stopped at the time limit"),
        26,
    )
    .unwrap();
    let kinds: Vec<Kind> = e.state().attention().iter().map(|i| i.kind).collect();
    assert_eq!(kinds, [Kind::OutOfScope, Kind::CheckBlocked]);
}

#[test]
fn the_item_that_holds_back_the_most_comes_first() {
    let mut e = engine(
        MemoryLog::default(),
        no_docs(),
        &[
            spec("d", "src/d", &[]),
            spec("a", "src/a", &[]),
            spec("b", "src/b", &["a"]),
            spec("c", "src/c", &["a"]),
        ],
    );
    e.schedule(20).unwrap();
    e.environment_blocked("d", "no network", 30).unwrap();
    e.environment_blocked("a", "no plan", 31).unwrap();
    let items = e.state().attention();
    let order: Vec<(&str, usize)> = items
        .iter()
        .map(|i| (i.ticket.as_str(), i.held_back))
        .collect();
    assert_eq!(order, [("a", 2), ("d", 0)]);
}

#[test]
fn a_finished_ticket_needs_nothing() {
    let mut e = engine(MemoryLog::default(), no_docs(), &[spec("a", "src/a", &[])]);
    implement(&mut e, "a", "7", "v1");
    pass_all(&mut e, "a", "review:9");
    e.close_ticket("a", 30).unwrap();
    assert!(e.state().attention().is_empty());
}

#[test]
fn each_new_decision_is_announced_once_and_a_start_announces_nothing() {
    let mut e = engine(
        MemoryLog::default(),
        no_docs(),
        &[spec("a", "src/a", &[]), spec("b", "src/b", &[])],
    );
    e.schedule(20).unwrap();
    let mut seen = Announced::default();
    // Opening a project that already has something waiting is not news.
    e.environment_blocked("a", "no plan", 30).unwrap();
    assert!(seen.fresh(&e.state().attention()).is_empty());
    // The same thing again, with progress elsewhere, is still not news.
    assert!(seen.fresh(&e.state().attention()).is_empty());
    // A new decision is announced once, with one line.
    e.environment_blocked("b", "no network", 40).unwrap();
    let items = e.state().attention();
    let fresh = seen.fresh(&items);
    assert_eq!(fresh.len(), 1);
    assert_eq!(notice(&fresh).unwrap(), "b: no network");
    assert!(seen.fresh(&items).is_empty());
    assert_eq!(notice(&[]), None);
}

#[test]
fn progress_never_notifies_and_a_stale_result_notifies_once_for_its_version() {
    let mut e = engine(MemoryLog::default(), no_docs(), &[spec("a", "src/a", &[])]);
    let mut seen = Announced::default();
    assert!(seen.fresh(&e.state().attention()).is_empty());
    // The agent works, hands in, the checks pass, the verifier answers, the
    // ticket closes: five state changes, no notification.
    implement(&mut e, "a", "7", "v1");
    assert!(seen.fresh(&e.state().attention()).is_empty());
    let old = e.stamp("a", 23).unwrap();
    e.record_check(
        &old,
        "unit",
        Outcome::Pass,
        None,
        Some("ev/old.log"),
        None,
        24,
    )
    .unwrap();
    assert!(seen.fresh(&e.state().attention()).is_empty());
    // A new version makes that result stale: that is news, once.
    e.submit("a", fp("v2"), 25).unwrap();
    let items = e.state().attention();
    assert_eq!(seen.fresh(&items).len(), 1);
    assert!(seen.fresh(&items).is_empty());
    assert!(seen.fresh(&e.state().attention()).is_empty());
    // Repeating on the current version clears it; another version later is
    // a new decision.
    let now = e.stamp("a", 26).unwrap();
    e.record_check(
        &now,
        "unit",
        Outcome::Pass,
        None,
        Some("ev/now.log"),
        None,
        27,
    )
    .unwrap();
    assert!(seen.fresh(&e.state().attention()).is_empty());
    e.submit("a", fp("v3"), 30).unwrap();
    assert_eq!(seen.fresh(&e.state().attention()).len(), 1);
}
