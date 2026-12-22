use super::board::*;
use super::ticket::{JiraRef, Status, Ticket, TicketSpec};
use crate::store::Store;
use std::path::Path;
use std::sync::Mutex;

const JIRA: &str = r#"{"issues":[
 {"key":"PRJ-1","title":"Export report","status":"To Do","category":"new","assignee":"Ana","updated":"2026-12-19T10:00:00.000+00:00","url":"https://x.atlassian.net/browse/PRJ-1","labels":["csv"],
  "links":[{"relation":"is blocked by","key":"PRJ-3","title":"Schema","status":"In Progress","done":false,"blocks_this":true}],
  "description":"Export as CSV","comments":[{"author":"Bo","body":"Please include headers","created":"2026-12-19T11:00:00.000+00:00"}]},
 {"key":"PRJ-2","title":"Fix login","status":"Code Review","category":"indeterminate","assignee":null,"updated":"2026-12-20T09:00:00.000+00:00","url":"u","links":[],"description":"","comments":[]},
 {"key":"PRJ-3","title":"Schema","status":"In Progress","category":"indeterminate","assignee":"Ana","updated":"2026-12-18T09:00:00.000+00:00","url":"u","links":[],"description":"","comments":[]},
 {"key":"PRJ-4","title":"Done thing","status":"Closed","category":"done","assignee":"Bo","updated":"2026-12-17T09:00:00.000+00:00","url":"u","links":[],"description":"","comments":[]},
 {"key":"OTHER-1","title":"Elsewhere","status":"To Do","category":"new","assignee":null,"updated":"x","url":"u","links":[],"description":"","comments":[]}
]}"#;

fn store() -> Mutex<Store> {
    Mutex::new(Store::open(Path::new(":memory:")).unwrap())
}
fn input(title: &str) -> TaskInput {
    TaskInput {
        title: title.into(),
        ..TaskInput::default()
    }
}
fn cache_of(source: &Simulated, now: u64) -> Cache {
    Cache {
        project_key: "PRJ".into(),
        fetched_at: Some(now),
        issues: source.issues("PRJ").unwrap(),
        ..Cache::default()
    }
}

#[test]
fn local_tickets_and_jira_categories_map_to_the_five_columns() {
    use Column::*;
    for (status, column) in [
        (Status::Pending, Some(Pending)),
        (Status::InProgress, Some(InProgress)),
        (Status::InReview, Some(InReview)),
        (Status::Blocked, Some(Blocked)),
        (Status::Done, Some(Done)),
        (Status::Cancelled, None),
    ] {
        assert_eq!(Column::of_status(status), column, "{status:?}");
    }
    assert_eq!(Column::of_jira_category("new"), Pending);
    assert_eq!(Column::of_jira_category("indeterminate"), InProgress);
    assert_eq!(Column::of_jira_category("done"), Done);
    // An unknown category does not invent a state.
    assert_eq!(Column::of_jira_category(""), Pending);
    assert_eq!(
        Column::ALL.map(Column::label),
        ["Pending", "In progress", "In review", "Blocked", "Done"]
    );
}

#[test]
fn jira_cards_keep_their_original_status_assignee_and_blocker() {
    let source = Simulated::parse(JIRA).unwrap();
    let cards = build(&Tasks::default(), &[], &cache_of(&source, 1));
    // Only the project's own key is read.
    assert_eq!(cards.len(), 4);
    let review = cards.iter().find(|c| c.badge == "PRJ-2").unwrap();
    // "Code Review" is Jira's word; the column only follows its category.
    assert_eq!(
        (review.status.as_str(), review.column),
        ("Code Review", Column::InProgress)
    );
    let first = cards.iter().find(|c| c.badge == "PRJ-1").unwrap();
    assert_eq!(first.assignee.as_deref(), Some("Ana"));
    assert_eq!(first.blocker.as_deref(), Some("Blocked by PRJ-3"));
    assert_eq!(first.origin, Origin::Jira);
    assert_eq!(first.detail.links.len(), 1);
    // A finished issue shows no blocker even if a link says so.
    assert!(cards
        .iter()
        .find(|c| c.badge == "PRJ-4")
        .unwrap()
        .blocker
        .is_none());
}

#[test]
fn a_local_task_that_refers_to_a_jira_issue_is_folded_into_it() {
    let source = Simulated::parse(JIRA).unwrap();
    let mut tasks = Tasks::default();
    let mut linked = input("Do PRJ-1 locally");
    linked.jira = Some("prj-1".into());
    let id = tasks.create(&linked, 5).unwrap();
    tasks.link_session(&id, 42);
    tasks.create(&input("Own task"), 6).unwrap();
    let cards = build(&tasks, &[], &cache_of(&source, 1));
    // One card per issue: the local task is not listed twice.
    assert_eq!(
        cards
            .iter()
            .filter(|c| c.title.contains("PRJ-1") || c.badge == "PRJ-1")
            .count(),
        1
    );
    let jira = cards.iter().find(|c| c.badge == "PRJ-1").unwrap();
    assert_eq!(
        jira.session,
        Some(42),
        "the linked chat opens from the Jira card"
    );
    assert_eq!(
        jira.detail.linked_local,
        vec!["L1 Do PRJ-1 locally".to_string()]
    );
    assert!(cards
        .iter()
        .any(|c| c.title == "Own task" && c.origin == Origin::Local));
    // Offline with nothing cached the local task still shows, with its Jira key.
    let cards = build(&tasks, &[], &Cache::default());
    let local = cards
        .iter()
        .find(|c| c.title == "Do PRJ-1 locally")
        .unwrap();
    assert_eq!(local.jira.as_deref(), Some("PRJ-1"));
}

#[test]
fn run_tickets_show_their_status_role_and_what_they_wait_for() {
    let spec = |id: &str, deps: &[&str]| TicketSpec {
        id: id.into(),
        title: format!("Ticket {id}"),
        depends_on: deps.iter().map(|d| (*d).to_owned()).collect(),
        ..TicketSpec::default()
    };
    let mut first = Ticket::new(spec("T1", &[]), "claude".into());
    first.status = Status::InReview;
    first.session = Some("7".into());
    let second = Ticket::new(spec("T2", &["T1"]), "claude".into());
    let mut cancelled = Ticket::new(spec("T3", &[]), "claude".into());
    cancelled.status = Status::Cancelled;
    let mut linked = Ticket::new(spec("T4", &[]), "claude".into());
    linked.jira = Some(JiraRef {
        origin: "https://x.atlassian.net".into(),
        key: "PRJ-2".into(),
    });
    linked.session = Some("9".into());
    let runs = vec![("run1".to_string(), vec![first, second, cancelled, linked])];
    let source = Simulated::parse(JIRA).unwrap();
    let cards = build(&Tasks::default(), &runs, &cache_of(&source, 1));
    let t1 = cards.iter().find(|c| c.title == "Ticket T1").unwrap();
    assert_eq!((t1.column, t1.session), (Column::InReview, Some(7)));
    assert_eq!(t1.assignee.as_deref(), Some("Implement"));
    assert_eq!(
        t1.worker,
        Some(("claude".to_string(), None)),
        "who works on it, once a chat has it"
    );
    let t2 = cards.iter().find(|c| c.title == "Ticket T2").unwrap();
    assert_eq!(t2.blocker.as_deref(), Some("Waiting for T1"));
    assert_eq!(t2.worker, None, "no chat yet");
    assert!(
        !cards.iter().any(|c| c.title == "Ticket T3"),
        "cancelled leaves the board"
    );
    assert!(
        !cards.iter().any(|c| c.title == "Ticket T4"),
        "folded into PRJ-2"
    );
    assert_eq!(
        cards.iter().find(|c| c.badge == "PRJ-2").unwrap().session,
        Some(9)
    );
}

#[test]
fn an_escalated_ticket_is_marked_on_its_card_with_the_escalation_it_asks_about() {
    use super::ticket::Escalation;
    let mut ticket = Ticket::new(
        TicketSpec {
            id: "T1".into(),
            title: "Ticket T1".into(),
            ..TicketSpec::default()
        },
        "claude".into(),
    );
    ticket.status = Status::Blocked;
    ticket.escalation = Some(Escalation {
        reason: "retries exhausted after 3 attempts: unit failed".into(),
        at: 77,
    });
    let source = Simulated::parse(JIRA).unwrap();
    let cards = build(
        &Tasks::default(),
        &[("run1".to_string(), vec![ticket])],
        &cache_of(&source, 1),
    );
    let card = cards.iter().find(|c| c.title == "Ticket T1").unwrap();
    assert_eq!((card.column, card.escalation), (Column::Blocked, Some(77)));
    assert!(card.blocker.as_deref().unwrap().starts_with("Needs you:"));
    assert!(cards.iter().filter(|c| c.escalation.is_some()).count() == 1);
}

#[test]
fn a_jira_timestamp_reads_like_the_other_dates_and_keeps_what_it_cannot_read() {
    let day = 86_400_000_u64;
    let at = crate::inbox::timestamp_ms("2026-12-20T09:00:00.000+00:00") as u64;
    assert_eq!(
        updated_label("2026-12-20T09:00:00.000+00:00", at + 90_000),
        "1 min ago"
    );
    assert_eq!(
        updated_label("2026-12-20T09:00:00.000+00:00", at + 3 * 3_600_000),
        "3 h ago"
    );
    assert_eq!(
        updated_label("2026-12-20T09:00:00.000+00:00", at + 3 * day),
        "3 d ago"
    );
    let old = updated_label("2026-12-20T09:00:00.000+00:00", at + 30 * day);
    assert!(
        old.contains("2026") && !old.contains('T') && !old.contains("+00"),
        "{old}"
    );
    // Not an ISO timestamp: shown as it came, never blank or invented.
    assert_eq!(updated_label("x", at), "x");
    assert_eq!(updated_label("", at), "");
    let exact = exact_label("2026-12-20T09:00:00.000+00:00").unwrap();
    assert!(exact.contains("2026") && exact.contains(':'), "{exact}");
    assert_eq!(exact_label("x"), None);
}

#[test]
fn search_and_filters_narrow_the_cards_and_say_when_they_are_active() {
    let source = Simulated::parse(JIRA).unwrap();
    let mut tasks = Tasks::default();
    let mut own = input("Write docs");
    own.assignee = "Ana".into();
    tasks.create(&own, 1).unwrap();
    let cards = build(&tasks, &[], &cache_of(&source, 1));
    let titles = |filter: &Filter| -> Vec<String> {
        Column::ALL
            .iter()
            .flat_map(|c| column_cards(&cards, *c, filter))
            .map(|c| c.title.clone())
            .collect()
    };
    assert_eq!(titles(&Filter::default()).len(), 5);
    assert!(!Filter::default().is_active());
    let q = |query: &str| Filter {
        query: query.into(),
        ..Filter::default()
    };
    assert_eq!(titles(&q("EXPORT")), ["Export report"]);
    assert_eq!(titles(&q("prj-2")), ["Fix login"], "by key");
    assert_eq!(
        titles(&q("code review")),
        ["Fix login"],
        "by Jira's own status"
    );
    assert_eq!(titles(&q("ana")).len(), 3, "by assignee");
    let jira_only = Filter {
        origin: OriginFilter::Jira,
        ..Filter::default()
    };
    assert_eq!(titles(&jira_only).len(), 4);
    let local_only = Filter {
        origin: OriginFilter::Local,
        ..Filter::default()
    };
    assert_eq!(titles(&local_only), ["Write docs"]);
    let blocked = Filter {
        blocked_only: true,
        ..Filter::default()
    };
    assert_eq!(titles(&blocked), ["Export report"]);
    let by_person = Filter {
        assignee: Some("Bo".into()),
        ..Filter::default()
    };
    assert_eq!(titles(&by_person), ["Done thing"]);
    assert!(by_person.is_active() && jira_only.is_active() && q("x").is_active());
    assert_eq!(assignees(&cards), ["Ana", "Bo"]);
    // Own work comes first in a column; Jira follows by latest activity.
    let pending = column_cards(&cards, Column::Pending, &Filter::default());
    assert_eq!(pending[0].title, "Write docs");
    let progress: Vec<&str> = column_cards(&cards, Column::InProgress, &Filter::default())
        .iter()
        .map(|c| c.badge.as_str())
        .collect();
    assert_eq!(progress, ["PRJ-2", "PRJ-3"]);
}

#[test]
fn refreshing_caches_what_jira_returned_and_offline_keeps_it_with_the_error() {
    let store = store();
    let project = Path::new("/p");
    let source = Simulated::parse(JIRA).unwrap();
    let fetched = refresh(&store, &source, project, "PRJ", 1_000).unwrap();
    assert_eq!(fetched.error, None);
    assert_eq!(fetched.cache.issues.len(), 4);
    assert_eq!(fetched.cache.fetched_at, Some(1_000));
    // The detail is read on demand and cached with its time.
    let with_detail = refresh_detail(&store, &source, project, "PRJ", "PRJ-1", 2_000).unwrap();
    assert_eq!(with_detail.cache.details["PRJ-1"].0, 2_000);
    // Offline: the cache is shown as it was, with the error and its age intact.
    source.set_offline(true);
    let offline = refresh(&store, &source, project, "PRJ", 9_000_000).unwrap();
    assert_eq!(offline.error.as_deref(), Some("Could not reach Jira"));
    assert_eq!(offline.cache.fetched_at, Some(1_000));
    assert_eq!(offline.cache.issues.len(), 4);
    assert_eq!(offline.cache.details.len(), 1);
    let loaded = load_cache(&store.lock().unwrap(), project, "PRJ").unwrap();
    assert_eq!(
        loaded.fetched_at,
        Some(1_000),
        "a failed read does not touch the cache"
    );
    let detail = refresh_detail(&store, &source, project, "PRJ", "PRJ-1", 9_000_000).unwrap();
    assert!(detail.error.is_some() && detail.cache.details["PRJ-1"].0 == 2_000);
    // Back online: fresh again, and an issue Jira dropped leaves with its detail.
    source.set_offline(false);
    let back = refresh(&store, &source, project, "PRJ", 10_000_000).unwrap();
    assert_eq!(
        (back.error, back.cache.fetched_at),
        (None, Some(10_000_000))
    );
    // Another project's cache is separate.
    assert!(load_cache(&store.lock().unwrap(), Path::new("/q"), "PRJ")
        .unwrap()
        .issues
        .is_empty());
}

#[test]
fn staleness_is_by_age_and_an_error_always_says_offline() {
    let minute = 60_000;
    assert_eq!(freshness(None, 5, None), Freshness::Never);
    assert_eq!(
        freshness(Some(0), 3 * minute, None),
        Freshness::Fresh { age_ms: 3 * minute }
    );
    assert_eq!(
        freshness(Some(0), STALE_AFTER_MS + 1, None),
        Freshness::Stale {
            age_ms: STALE_AFTER_MS + 1
        }
    );
    assert_eq!(
        freshness(Some(0), minute, Some("Could not reach Jira")),
        Freshness::Offline {
            age_ms: Some(minute),
            error: "Could not reach Jira".into()
        }
    );
    assert_eq!(
        freshness(None, minute, Some("e")),
        Freshness::Offline {
            age_ms: None,
            error: "e".into()
        }
    );
    assert_eq!(age_label(10_000), "just now");
    assert_eq!(age_label(5 * minute), "5 min ago");
    assert_eq!(age_label(125 * minute), "2 h ago");
    assert_eq!(age_label(3 * 1440 * minute), "3 d ago");
}

#[test]
fn the_board_only_ever_reads_jira() {
    // Everything the board asks of Jira goes through `Source`, which has no
    // write: reading, refreshing and building cards serve reads and nothing else.
    let store = store();
    let source = Simulated::parse(JIRA).unwrap();
    refresh(&store, &source, Path::new("/p"), "PRJ", 1).unwrap();
    refresh_detail(&store, &source, Path::new("/p"), "PRJ", "PRJ-1", 2).unwrap();
    let mut tasks = Tasks::default();
    let mut linked = input("Mine");
    linked.jira = Some("PRJ-1".into());
    let id = tasks.create(&linked, 3).unwrap();
    tasks.update(&id, &input("Mine, edited"), 4).unwrap();
    tasks.comment(&id, "note", 5).unwrap();
    edit_tasks(&store.lock().unwrap(), Path::new("/p"), |t| {
        t.create(&input("Saved"), 6).map(|_| ())
    })
    .unwrap();
    assert_eq!(source.reads(), ["issues:PRJ", "detail:PRJ-1"]);
    // Editing or moving a local task that links an issue leaves the issue as Jira had it.
    let cards = build(
        &tasks,
        &[],
        &load_cache(&store.lock().unwrap(), Path::new("/p"), "PRJ").unwrap(),
    );
    let issue = cards.iter().find(|c| c.badge == "PRJ-1").unwrap();
    assert_eq!(
        (issue.status.as_str(), issue.column),
        ("To Do", Column::Pending)
    );
    // The code that reads Jira for the board has no call that writes to it.
    for (name, text) in [
        ("board.rs", include_str!("board.rs")),
        ("jira.rs", include_str!("../inbox/jira.rs")),
    ] {
        let board = if name == "board.rs" {
            text.split("#[cfg(test)]").next().unwrap()
        } else {
            // The board's own entry points in the adapter.
            text.split("pub fn jira_project_issues")
                .nth(1)
                .unwrap()
                .split("pub fn jira_issue_comment")
                .next()
                .unwrap()
        };
        for write in [
            "jira_issue_comment",
            "jira_set_config",
            ".put(",
            ".delete(",
            "transitions",
        ] {
            assert!(!board.contains(write), "{name} mentions {write}");
        }
    }
}

#[test]
fn local_tasks_are_validated_edited_commented_and_kept() {
    let mut tasks = Tasks::default();
    assert!(tasks.create(&input("  "), 1).is_err());
    assert!(tasks.create(&input(&"x".repeat(201)), 1).is_err());
    for bad in ["/etc/passwd", "../x"] {
        let mut bad_input = input("t");
        bad_input.files = vec![bad.into()];
        assert!(tasks.create(&bad_input, 1).is_err(), "{bad}");
    }
    let mut bad_key = input("t");
    bad_key.jira = Some("not a key".into());
    assert!(tasks.create(&bad_key, 1).is_err());
    let mut full = input(" Title ");
    full.status = Some(Status::InProgress);
    full.files = vec!["src/a.rs".into(), " ".into()];
    full.depends_on = vec!["L9".into()];
    assert!(tasks.create(&full, 10).unwrap_err().contains("L9"));
    full.depends_on = Vec::new();
    let id = tasks.create(&full, 10).unwrap();
    let again = tasks.create(&input("Second"), 11).unwrap();
    assert_eq!((id.as_str(), again.as_str()), ("L1", "L2"));
    let task = tasks.get("L1").unwrap();
    assert_eq!(
        (task.title.as_str(), task.status),
        ("Title", Some(Status::InProgress))
    );
    assert_eq!(task.files, ["src/a.rs"]);
    tasks.link_session("L1", 5);
    tasks.comment("L1", " first ", 12).unwrap();
    assert!(tasks.comment("L1", " ", 12).is_err());
    let mut edit = input("Renamed");
    edit.status = Some(Status::Done);
    tasks.update("L1", &edit, 13).unwrap();
    let task = tasks.get("L1").unwrap();
    assert_eq!(
        (task.title.as_str(), task.session, task.comments.len()),
        ("Renamed", Some(5), 1)
    );
    assert_eq!((task.created_at, task.updated_at), (10, 13));
    assert!(tasks.update("L7", &edit, 14).is_err());
    // Ids are not reused, and everything survives the store.
    let store = Store::open(Path::new(":memory:")).unwrap();
    save_tasks(&store, Path::new("/p"), &tasks).unwrap();
    let mut loaded = load_tasks(&store, Path::new("/p")).unwrap();
    assert_eq!(loaded, tasks);
    assert_eq!(loaded.create(&input("Third"), 15).unwrap(), "L3");
    assert!(load_tasks(&store, Path::new("/q"))
        .unwrap()
        .tasks
        .is_empty());
    assert!(
        valid_key("PRJ-12")
            && valid_key("A_B-1")
            && !valid_key("PRJ")
            && !valid_key("1A-2")
            && !valid_key("A-")
    );
}

#[test]
fn arrow_keys_move_between_columns_and_cards_and_skip_empty_columns() {
    let source = Simulated::parse(JIRA).unwrap();
    let cards = build(&Tasks::default(), &[], &cache_of(&source, 1));
    let f = Filter::default();
    // Pending: PRJ-1. In progress: PRJ-2, PRJ-3. In review and Blocked are empty. Done: PRJ-4.
    assert_eq!(step(&cards, &f, None, 0, 0).as_deref(), Some("jira:PRJ-1"));
    assert_eq!(
        step(&cards, &f, Some("jira:PRJ-1"), 1, 0).as_deref(),
        Some("jira:PRJ-2")
    );
    assert_eq!(
        step(&cards, &f, Some("jira:PRJ-3"), 1, 0).as_deref(),
        Some("jira:PRJ-4"),
        "skips empty columns"
    );
    assert_eq!(
        step(&cards, &f, Some("jira:PRJ-2"), 0, 1).as_deref(),
        Some("jira:PRJ-3")
    );
    assert_eq!(
        step(&cards, &f, Some("jira:PRJ-3"), 0, 1).as_deref(),
        Some("jira:PRJ-3"),
        "stays at the end"
    );
    assert_eq!(
        step(&cards, &f, Some("jira:PRJ-4"), 1, 0).as_deref(),
        Some("jira:PRJ-4"),
        "no column beyond"
    );
    assert_eq!(
        step(&cards, &f, Some("jira:PRJ-4"), -1, 0).as_deref(),
        Some("jira:PRJ-2")
    );
    // A filter that hides the selection falls back to the first card shown.
    let only = Filter {
        query: "schema".into(),
        ..Filter::default()
    };
    assert_eq!(
        step(&cards, &only, Some("jira:PRJ-1"), 0, 0).as_deref(),
        Some("jira:PRJ-3")
    );
    let none = Filter {
        query: "zzz".into(),
        ..Filter::default()
    };
    assert_eq!(step(&cards, &none, None, 1, 0), None);
}

#[test]
fn the_board_lists_what_holds_back_the_most_first_and_says_what_a_hand_in_is() {
    let spec = |id: &str, deps: &[&str]| TicketSpec {
        id: id.into(),
        title: format!("Ticket {id}"),
        depends_on: deps.iter().map(|d| (*d).to_owned()).collect(),
        ..TicketSpec::default()
    };
    // T1 holds back nothing; T2 holds back T4 and T5; T3 holds back T6.
    let mut tickets = vec![
        Ticket::new(spec("T1", &[]), "claude".into()),
        Ticket::new(spec("T2", &[]), "claude".into()),
        Ticket::new(spec("T3", &[]), "claude".into()),
        Ticket::new(spec("T4", &["T2"]), "claude".into()),
        Ticket::new(spec("T5", &["T4"]), "claude".into()),
        Ticket::new(spec("T6", &["T3"]), "claude".into()),
    ];
    // T1 was handed in by its agent: not done, not even checked.
    tickets[0].status = Status::InReview;
    let source = Simulated::parse(JIRA).unwrap();
    let cards = build(
        &Tasks::default(),
        &[("run1".to_string(), tickets)],
        &cache_of(&source, 1),
    );
    let titles = |column| {
        column_cards(&cards, column, &Filter::default())
            .iter()
            .filter(|c| c.origin != Origin::Jira)
            .map(|c| c.title.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        titles(Column::Pending),
        [
            "Ticket T2",
            "Ticket T3",
            "Ticket T4",
            "Ticket T5",
            "Ticket T6"
        ],
        "T2 holds back two; T3 and T4 one each, in the plan's order; the rest none"
    );
    let held = |t: &str| cards.iter().find(|c| c.title == t).unwrap().held_back;
    assert_eq!(
        (held("Ticket T2"), held("Ticket T3"), held("Ticket T5")),
        (2, 1, 0)
    );
    // The same word everywhere: a hand-in is "Checks pending", never "Done".
    let t1 = cards.iter().find(|c| c.title == "Ticket T1").unwrap();
    assert_eq!(
        (t1.column, t1.status.as_str()),
        (Column::InReview, "Checks pending")
    );
}

/// The records are kept under the real path. A project moved elsewhere, with a
/// link left in its old place, is still opened by the old path in its chats.
#[cfg(unix)]
#[test]
fn a_project_that_moved_and_left_a_link_keeps_its_records() {
    use super::store;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (old, new) = (root.join("old"), root.join("new"));
    std::fs::create_dir(&old).unwrap();
    let db = Store::open(Path::new(":memory:")).unwrap();
    edit_tasks(&db, &old, |tasks| tasks.create(&input("Before"), 1)).unwrap();
    store::save_seen(&db, &old, 7).unwrap();
    std::fs::rename(&old, &new).unwrap();
    std::os::unix::fs::symlink(&new, &old).unwrap();

    assert_eq!(load_tasks(&db, &old).unwrap().tasks.len(), 1);
    assert_eq!(store::seen(&db, &old).unwrap(), Some(7));
    edit_tasks(&db, &old, |tasks| tasks.create(&input("After"), 2)).unwrap();
    assert_eq!(load_tasks(&db, &new).unwrap().tasks.len(), 2);
}

/// Jira as it answers slowly: a later read is saved while this one waits.
struct Slow<'a>(&'a Mutex<Store>, Simulated);
impl Source for Slow<'_> {
    fn issues(&self, key: &str) -> Result<Vec<Issue>, String> {
        refresh(self.0, &self.1, Path::new("/p"), key, 2_000)?;
        Ok(Vec::new())
    }
    fn detail(&self, key: &str) -> Result<IssueDetail, String> {
        self.1.detail(key)
    }
}

#[test]
fn a_slow_jira_read_does_not_overwrite_a_later_one() {
    let store = store();
    let slow = Slow(&store, Simulated::parse(JIRA).unwrap());
    let fetched = refresh(&store, &slow, Path::new("/p"), "PRJ", 1_000).unwrap();
    assert_eq!(fetched.cache.fetched_at, Some(2_000));
    assert_eq!(fetched.cache.issues.len(), 4);
}
