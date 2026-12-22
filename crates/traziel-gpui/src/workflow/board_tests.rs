use super::*;
use gpui::{AppContext, TestAppContext, VisualTestContext, WindowHandle};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use traziel_core::{
    store::Store,
    workflow::{settings::Project, store as wstore, ticket::Status},
};

const PROJECT: &str = "/missing/board-project";
const JIRA: &str = include_str!("../../tests/fixtures/engineering-workflow/jira.json");
const MINUTE: u64 = 60_000;

struct Rig {
    window: WindowHandle<TaskBoard>,
    jira: Arc<Simulated>,
    store: Database,
    clock: Arc<AtomicU64>,
}

fn rig(cx: &mut TestAppContext, link_jira: bool) -> Rig {
    rig_with(cx, link_jira, false)
}

fn rig_with(cx: &mut TestAppContext, link_jira: bool, offline: bool) -> Rig {
    let store = Store::open(std::path::Path::new(":memory:")).unwrap();
    if link_jira {
        let project = Project {
            jira_project: Some("PRJ".into()),
            ..Project::default()
        };
        wstore::save_project(&store, std::path::Path::new(PROJECT), &project).unwrap();
    }
    let store: Database = Arc::new(Mutex::new(store));
    let jira = Arc::new(Simulated::parse(JIRA).unwrap());
    jira.set_offline(offline);
    let clock = Arc::new(AtomicU64::new(10_000 * MINUTE));
    let window = cx.update(|cx| {
        crate::input::bind(cx);
        let (store, jira, clock) = (store.clone(), jira.clone(), clock.clone());
        cx.open_window(Default::default(), |_, cx| {
            cx.new(|cx| {
                let source: Arc<dyn Source> = jira.clone();
                let mut view =
                    TaskBoard::with_source(store, PROJECT.into(), source, Some(jira), cx);
                view.set_clock(Arc::new(move || clock.load(Ordering::SeqCst)));
                view
            })
        })
        .unwrap()
    });
    cx.run_until_parked();
    Rig {
        window,
        jira,
        store,
        clock,
    }
}

fn events(rig: &Rig, cx: &mut TestAppContext) -> Rc<RefCell<Vec<String>>> {
    let log = Rc::new(RefCell::new(Vec::new()));
    let seen = log.clone();
    let view = rig.window.root(cx).unwrap();
    cx.update(|cx| {
        cx.subscribe(&view, move |_, event: &Event, _| {
            seen.borrow_mut().push(match event {
                Event::Close => "close".to_owned(),
                Event::OpenSession(id) => format!("open:{id}"),
                Event::RunChanged(run) => format!("changed:{run}"),
                Event::ReviewAgain(run) => format!("again:{run}"),
                Event::Resolve(run, ticket, at, decision) => {
                    format!("resolve:{run}:{ticket}:{at}:{decision:?}")
                }
            })
        })
        .detach()
    });
    log
}

fn ids(rig: &Rig, cx: &mut VisualTestContext) -> Vec<String> {
    rig.window
        .update(cx, |board, _, _| {
            board.cards.iter().map(|c| c.id.clone()).collect()
        })
        .unwrap()
}

#[gpui::test]
fn the_board_draws_five_columns_and_jira_cards_keep_their_own_status(cx: &mut TestAppContext) {
    let rig = rig(cx, true);
    let mut cx = VisualTestContext::from_window(rig.window.into(), cx);
    cx.run_until_parked();
    for column in 0..5 {
        assert!(
            cx.debug_bounds(Box::leak(format!("board-column-{column}").into_boxed_str()))
                .is_some(),
            "column {column}"
        );
    }
    let cards = ids(&rig, &mut cx);
    // Jira's own project only; the issue of another project is not read in.
    assert!(cards.contains(&"jira:PRJ-1".to_owned()));
    assert!(!cards.iter().any(|c| c.contains("OTHER")));
    rig.window
        .update(&mut cx, |board, _, _| {
            let review = board.card("jira:PRJ-2").unwrap();
            assert_eq!(review.status, "Code Review", "Jira's word is kept");
            assert_eq!(
                review.column,
                traziel_core::workflow::board::Column::InProgress
            );
            assert_eq!(
                board.card("jira:PRJ-1").unwrap().blocker.as_deref(),
                Some("Blocked by PRJ-3")
            );
        })
        .unwrap();
    assert!(cx.debug_bounds("board-card-jira:PRJ-1").is_some());
    assert!(cx.debug_bounds("board-banner").is_some());
}

#[gpui::test]
fn without_a_linked_jira_key_the_board_still_works_and_says_so(cx: &mut TestAppContext) {
    let rig = rig(cx, false);
    let mut cx = VisualTestContext::from_window(rig.window.into(), cx);
    assert!(ids(&rig, &mut cx).is_empty());
    assert!(rig.jira.reads().is_empty(), "nothing is asked of Jira");
    assert!(cx.debug_bounds("board-banner").is_some());
}

#[gpui::test]
fn local_tasks_are_created_edited_moved_and_commented_without_touching_jira(
    cx: &mut TestAppContext,
) {
    let rig = rig(cx, true);
    let mut cx = VisualTestContext::from_window(rig.window.into(), cx);
    let before = rig.jira.reads();
    rig.window
        .update(&mut cx, |board, window, cx| {
            board.new_task(window, cx);
            board
                .title
                .update(cx, |i, cx| i.set_text("  Write the guide ".into(), cx));
            board
                .assignee
                .update(cx, |i, cx| i.set_text("Ana".into(), cx));
            board
                .files
                .update(cx, |i, cx| i.set_text("docs/guide.md, src/a.rs".into(), cx));
            board.save(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    rig.window
        .update(&mut cx, |board, _, _| {
            let card = board.card("local:L1").expect("the task is on the board");
            assert_eq!(card.title, "Write the guide");
            assert_eq!(card.column, traziel_core::workflow::board::Column::Pending);
            assert_eq!(card.detail.files, ["docs/guide.md", "src/a.rs"]);
            assert!(matches!(board.mode, Mode::Detail(ref id) if id == "local:L1"));
        })
        .unwrap();
    // A task without a title is refused with the reason, and nothing is saved.
    rig.window
        .update(&mut cx, |board, window, cx| {
            board.new_task(window, cx);
            board.save(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    rig.window
        .update(&mut cx, |board, _, _| {
            let Mode::Edit(editor) = &board.mode else {
                panic!("still editing")
            };
            assert!(editor.error.as_deref().unwrap().contains("title"));
            assert_eq!(board.tasks.tasks.len(), 1);
        })
        .unwrap();
    // Move and comment from the detail, edit from the form.
    rig.window
        .update(&mut cx, |board, window, cx| {
            board.back(window, cx);
            board.move_task("local:L1", Status::Done, cx);
        })
        .unwrap();
    cx.run_until_parked();
    rig.window
        .update(&mut cx, |board, window, cx| {
            assert_eq!(
                board.card("local:L1").unwrap().column,
                traziel_core::workflow::board::Column::Done
            );
            board
                .comment
                .update(cx, |i, cx| i.set_text("Shipped".into(), cx));
            board.add_comment("local:L1", cx);
            board.edit("local:L1", window, cx);
            board
                .title
                .update(cx, |i, cx| i.set_text("Write the full guide".into(), cx));
            board.save(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    rig.window
        .update(&mut cx, |board, _, _| {
            let card = board.card("local:L1").unwrap();
            assert_eq!(card.title, "Write the full guide");
            assert_eq!(
                card.detail.comments,
                [("You".to_owned(), "Shipped".to_owned())]
            );
        })
        .unwrap();
    // Everything is in the store, and none of it asked Jira for more than reads.
    let saved = traziel_core::workflow::board::load_tasks(
        &locked(&rig.store).unwrap(),
        std::path::Path::new(PROJECT),
    )
    .unwrap();
    assert_eq!(saved.tasks.len(), 1);
    let after = rig.jira.reads();
    assert!(
        after
            .iter()
            .all(|r| r.starts_with("issues:") || r.starts_with("detail:")),
        "{after:?}"
    );
    assert_eq!(
        before.len(),
        after.len(),
        "editing local tasks reads nothing more"
    );
}

#[gpui::test]
fn search_and_filters_narrow_the_columns_and_clear(cx: &mut TestAppContext) {
    let rig = rig(cx, true);
    let mut cx = VisualTestContext::from_window(rig.window.into(), cx);
    let shown = |rig: &Rig, cx: &mut VisualTestContext| -> usize {
        rig.window
            .update(cx, |board, _, _| {
                traziel_core::workflow::board::Column::ALL
                    .iter()
                    .map(|c| {
                        traziel_core::workflow::board::column_cards(&board.cards, *c, &board.filter)
                            .len()
                    })
                    .sum()
            })
            .unwrap()
    };
    let all = shown(&rig, &mut cx);
    assert_eq!(all, 7, "seven PRJ issues");
    rig.window
        .update(&mut cx, |board, _, cx| {
            board
                .search
                .update(cx, |i, cx| i.set_text("report".into(), cx));
        })
        .unwrap();
    cx.run_until_parked();
    let narrowed = shown(&rig, &mut cx);
    assert!(narrowed > 0 && narrowed < all, "{narrowed}");
    rig.window
        .update(&mut cx, |board, _, cx| {
            board.filter.blocked_only = true;
            board.keep_selection_visible();
            cx.notify();
        })
        .unwrap();
    assert_eq!(shown(&rig, &mut cx), 1, "report + blocked: PRJ-1");
    // The selection never points at a card the filter hides.
    rig.window
        .update(&mut cx, |board, _, _| {
            assert_eq!(board.selected.as_deref(), Some("jira:PRJ-1"));
        })
        .unwrap();
}

#[gpui::test]
fn opening_a_card_keeps_the_board_as_it_was_and_back_returns_to_it(cx: &mut TestAppContext) {
    let rig = rig(cx, true);
    let mut cx = VisualTestContext::from_window(rig.window.into(), cx);
    // A short window, so the Pending column overflows and can scroll.
    cx.simulate_resize(gpui::size(px(900.), px(260.)));
    cx.run_until_parked();
    rig.window
        .update(&mut cx, |board, window, cx| {
            board.search.update(cx, |i, cx| i.set_text("o".into(), cx));
            board.filter.origin = traziel_core::workflow::board::OriginFilter::Jira;
            board.selected = Some("jira:PRJ-3".into());
            board.scrolls[1].set_offset(gpui::point(gpui::px(0.), gpui::px(-12.)));
            board.open("jira:PRJ-3", window, cx);
            assert!(matches!(board.mode, Mode::Detail(_)));
        })
        .unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("board-detail-body").is_some());
    assert!(
        cx.debug_bounds("board-columns").is_none(),
        "the detail replaces the board in place"
    );
    rig.window
        .update(&mut cx, |board, window, cx| board.back(window, cx))
        .unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("board-columns").is_some());
    rig.window
        .update(&mut cx, |board, _, cx| {
            assert_eq!(board.filter.query, "o");
            assert_eq!(
                board.filter.origin,
                traziel_core::workflow::board::OriginFilter::Jira
            );
            assert_eq!(board.selected.as_deref(), Some("jira:PRJ-3"));
            assert_eq!(board.search.read(cx).content.to_string(), "o");
            assert_eq!(
                board.scrolls[1].offset().y,
                gpui::px(-12.),
                "scroll is kept"
            );
        })
        .unwrap();
}

#[gpui::test]
fn the_keyboard_walks_columns_and_cards_opens_and_goes_back(cx: &mut TestAppContext) {
    let rig = rig(cx, true);
    let mut cx = VisualTestContext::from_window(rig.window.into(), cx);
    rig.window
        .update(&mut cx, |board, window, cx| window.focus(&board.focus, cx))
        .unwrap();
    let selected = |rig: &Rig, cx: &mut VisualTestContext| {
        rig.window
            .update(cx, |board, _, _| board.selected.clone())
            .unwrap()
    };
    // Jira fills Pending (PRJ-1, PRJ-5), In progress (PRJ-2, PRJ-3, PRJ-6) and Done (PRJ-4, PRJ-7).
    assert_eq!(selected(&rig, &mut cx).as_deref(), Some("jira:PRJ-1"));
    cx.simulate_keystrokes("down");
    assert_eq!(selected(&rig, &mut cx).as_deref(), Some("jira:PRJ-5"));
    cx.simulate_keystrokes("right");
    assert_eq!(selected(&rig, &mut cx).as_deref(), Some("jira:PRJ-3"));
    cx.simulate_keystrokes("right");
    assert_eq!(
        selected(&rig, &mut cx).as_deref(),
        Some("jira:PRJ-7"),
        "empty columns are skipped"
    );
    cx.simulate_keystrokes("left left");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    rig.window
        .update(&mut cx, |board, _, _| {
            assert!(matches!(&board.mode, Mode::Detail(id) if id.starts_with("jira:")));
        })
        .unwrap();
    cx.simulate_keystrokes("escape");
    rig.window
        .update(&mut cx, |board, _, _| {
            assert!(matches!(board.mode, Mode::Board))
        })
        .unwrap();
}

#[gpui::test]
fn a_jira_detail_shows_description_dependencies_and_comments_read_on_demand(
    cx: &mut TestAppContext,
) {
    let rig = rig(cx, true);
    let mut cx = VisualTestContext::from_window(rig.window.into(), cx);
    assert!(
        !rig.jira.reads().iter().any(|r| r.starts_with("detail:")),
        "not read until opened"
    );
    rig.window
        .update(&mut cx, |board, window, cx| {
            board.open("jira:PRJ-1", window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    rig.window
        .update(&mut cx, |board, _, _| {
            let card = board.card("jira:PRJ-1").unwrap();
            assert!(card.detail.description.contains("monthly report"));
            assert_eq!(card.detail.comments.len(), 2);
            assert!(
                card.detail
                    .depends_on
                    .iter()
                    .any(|d| d.contains("is blocked by PRJ-3"))
            );
            assert!(card.detail.detail_at.is_some());
        })
        .unwrap();
    assert!(rig.jira.reads().contains(&"detail:PRJ-1".to_owned()));
}

#[gpui::test]
fn a_linked_chat_opens_the_right_session_and_a_linked_task_is_not_a_second_card(
    cx: &mut TestAppContext,
) {
    let rig = rig(cx, true);
    let log = events(&rig, cx);
    let mut cx = VisualTestContext::from_window(rig.window.into(), cx);
    {
        let store = locked(&rig.store).unwrap();
        traziel_core::workflow::board::edit_tasks(&store, std::path::Path::new(PROJECT), |tasks| {
            let own = tasks.create(
                &traziel_core::workflow::board::TaskInput {
                    title: "Mine".into(),
                    ..Default::default()
                },
                1,
            )?;
            tasks.link_session(&own, 41);
            let linked = tasks.create(
                &traziel_core::workflow::board::TaskInput {
                    title: "Local notes for PRJ-2".into(),
                    jira: Some("PRJ-2".into()),
                    ..Default::default()
                },
                2,
            )?;
            tasks.link_session(&linked, 42);
            Ok(())
        })
        .unwrap();
    }
    rig.window
        .update(&mut cx, |board, _, cx| board.reload(false, cx))
        .unwrap();
    cx.run_until_parked();
    let cards = ids(&rig, &mut cx);
    assert!(
        !cards.contains(&"local:L2".to_owned()),
        "folded into the Jira card"
    );
    for (card, session) in [("local:L1", "open:41"), ("jira:PRJ-2", "open:42")] {
        rig.window
            .update(&mut cx, |board, window, cx| board.open(card, window, cx))
            .unwrap();
        cx.run_until_parked();
        let button = cx
            .debug_bounds("board-open-chat")
            .expect("the chat is linked");
        cx.simulate_click(button.center(), Default::default());
        assert_eq!(log.borrow().last().map(String::as_str), Some(session));
        rig.window
            .update(&mut cx, |board, window, cx| board.back(window, cx))
            .unwrap();
    }
}

#[gpui::test]
fn offline_keeps_the_cached_cards_and_says_how_old_they_are(cx: &mut TestAppContext) {
    let rig = rig(cx, true);
    let mut cx = VisualTestContext::from_window(rig.window.into(), cx);
    use traziel_core::workflow::board::Freshness;
    rig.window
        .update(&mut cx, |board, _, _| {
            assert!(matches!(board.freshness(), Freshness::Fresh { age_ms: 0 }));
        })
        .unwrap();
    let cards = ids(&rig, &mut cx);
    // Two hours pass, Jira goes away: the same cards, an error, and their age.
    rig.clock.fetch_add(120 * MINUTE, Ordering::SeqCst);
    rig.window
        .update(&mut cx, |board, _, _| {
            assert!(
                matches!(board.freshness(), Freshness::Stale { .. }),
                "old data is stale"
            );
        })
        .unwrap();
    rig.jira.set_offline(true);
    rig.window
        .update(&mut cx, |board, _, cx| board.refresh_jira(cx))
        .unwrap();
    cx.run_until_parked();
    rig.window
        .update(&mut cx, |board, _, _| match board.freshness() {
            Freshness::Offline { age_ms, error } => {
                assert_eq!(age_ms, Some(120 * MINUTE));
                assert_eq!(error, "Could not reach Jira");
            }
            other => panic!("{other:?}"),
        })
        .unwrap();
    assert_eq!(ids(&rig, &mut cx), cards, "the cached cards stay");
    // Back online: fresh again, with the current time.
    rig.jira.set_offline(false);
    rig.window
        .update(&mut cx, |board, _, cx| board.refresh_jira(cx))
        .unwrap();
    cx.run_until_parked();
    rig.window
        .update(&mut cx, |board, _, _| {
            assert!(matches!(board.freshness(), Freshness::Fresh { age_ms: 0 }));
        })
        .unwrap();
}

#[gpui::test]
fn a_jira_that_was_never_read_and_cannot_be_reached_has_nothing_to_show_but_the_error(
    cx: &mut TestAppContext,
) {
    let rig = rig_with(cx, true, true);
    let mut cx = VisualTestContext::from_window(rig.window.into(), cx);
    rig.window
        .update(&mut cx, |board, _, _| {
            assert!(board.cards.is_empty());
            assert!(matches!(
                board.freshness(),
                traziel_core::workflow::board::Freshness::Offline { age_ms: None, .. }
            ));
        })
        .unwrap();
    assert!(cx.debug_bounds("board-banner").is_some());
    // Local work is still there to be made while Jira is down.
    rig.window
        .update(&mut cx, |board, window, cx| {
            board.new_task(window, cx);
            board
                .title
                .update(cx, |i, cx| i.set_text("Offline task".into(), cx));
            board.save(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(ids(&rig, &mut cx), ["local:L1"]);
}

#[gpui::test]
fn the_shells_escape_action_steps_back_one_level_before_it_closes_anything(
    cx: &mut TestAppContext,
) {
    let rig = rig(cx, true);
    let mut cx = VisualTestContext::from_window(rig.window.into(), cx);
    let closed = Arc::new(AtomicBool::new(false));
    let seen = closed.clone();
    let board = rig.window.root(&mut cx).unwrap();
    let _closing = cx.update(|_, cx| {
        cx.subscribe(&board, move |_, event: &Event, _| {
            if matches!(event, Event::Close) {
                seen.store(true, Ordering::SeqCst);
            }
        })
    });
    rig.window
        .update(&mut cx, |board, window, cx| {
            board.open("jira:PRJ-1", window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    cx.dispatch_action(crate::shell::DismissMenu);
    rig.window
        .update(&mut cx, |board, _, _| {
            assert!(matches!(board.mode, Mode::Board))
        })
        .unwrap();
    assert!(
        !closed.load(Ordering::SeqCst),
        "Escape in a detail only goes back"
    );
    cx.dispatch_action(crate::shell::DismissMenu);
    assert!(
        closed.load(Ordering::SeqCst),
        "Escape on the board closes it"
    );
}

#[gpui::test]
fn a_board_wider_than_the_window_scrolls_to_the_column_the_keyboard_reaches(
    cx: &mut TestAppContext,
) {
    let rig = rig(cx, true);
    let mut cx = VisualTestContext::from_window(rig.window.into(), cx);
    cx.simulate_resize(gpui::size(px(700.), px(600.)));
    cx.run_until_parked();
    rig.window
        .update(&mut cx, |board, window, cx| window.focus(&board.focus, cx))
        .unwrap();
    cx.simulate_keystrokes("right right");
    cx.run_until_parked();
    rig.window
        .update(&mut cx, |board, _, _| {
            assert_eq!(board.selected.as_deref(), Some("jira:PRJ-4"));
            assert!(
                board.columns_scroll.offset().x < px(0.),
                "the Done column was scrolled into view"
            );
        })
        .unwrap();
}

#[test]
fn a_jira_timestamp_is_not_shown_raw_and_keeps_its_exact_value_for_the_tooltip() {
    let sent = "2026-12-20T09:00:00.000+00:00";
    let at = traziel_core::inbox::timestamp_ms(sent) as u64;
    let (shown, exact) = updated_fact(sent, at + 3 * 3_600_000);
    assert_eq!(shown, "3 h ago");
    let exact = exact.expect("a readable timestamp has a tooltip");
    assert!(
        exact.contains("2026") && exact.ends_with(&format!("({sent})")),
        "{exact}"
    );
    let (shown, _) = updated_fact(sent, at + 40 * 86_400_000);
    assert!(!shown.contains('T') && shown.contains("2026"), "{shown}");
    // Something that is not a timestamp is shown as it came, without a tooltip.
    assert_eq!(updated_fact("x", at), ("x".to_owned(), None));
}

#[gpui::test]
fn an_escalated_ticket_offers_its_answers_in_the_detail_and_each_goes_to_the_shell(
    cx: &mut TestAppContext,
) {
    use traziel_core::workflow::ticket::Decision;
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "traziel-board-escalated-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let mut db = Store::open(std::path::Path::new(":memory:")).unwrap();
    let run =
        crate::workflow_fixture::seed_escalated(&mut db, &dir, "codex", &mut Vec::new()).unwrap();
    let project = dir.join("escalated").canonicalize().unwrap();
    let store: Database = Arc::new(Mutex::new(db));
    let jira = Arc::new(Simulated::parse(JIRA).unwrap());
    let window = cx.update(|cx| {
        crate::input::bind(cx);
        let (store, jira) = (store.clone(), jira.clone());
        let project = project.to_string_lossy().to_string();
        cx.open_window(Default::default(), |_, cx| {
            cx.new(|cx| {
                let source: Arc<dyn Source> = jira.clone();
                TaskBoard::with_source(store, project, source, Some(jira), cx)
            })
        })
        .unwrap()
    });
    cx.run_until_parked();
    let rig = Rig {
        window,
        jira: jira.clone(),
        store,
        clock: Arc::new(AtomicU64::new(0)),
    };
    let log = events(&rig, cx);
    let mut cx = VisualTestContext::from_window(rig.window.into(), cx);
    let card = format!("ticket:{run}:greet");
    let at = rig
        .window
        .update(&mut cx, |board, window, cx| {
            let found = board
                .card(&card)
                .expect("the ticket is on the board")
                .clone();
            assert_eq!(found.column, Column::Blocked);
            board.open(&card, window, cx);
            found.escalation.expect("it waits for the user")
        })
        .unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("board-decision").is_some());
    for (id, decision) in [
        ("board-decision-retry", Decision::Retry),
        ("board-decision-resolved", Decision::Verify),
        ("board-decision-cancel", Decision::Cancel),
    ] {
        let button = cx.debug_bounds(id).unwrap_or_else(|| panic!("{id}"));
        cx.simulate_click(button.center(), Default::default());
        assert_eq!(
            log.borrow().last().map(String::as_str),
            Some(format!("resolve:{run}:greet:{at}:{decision:?}").as_str())
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// F6: the card of a workflow ticket draws its work state (from
/// `Ticket::work`).
#[gpui::test]
fn the_card_of_a_workflow_ticket_draws_its_work_state(cx: &mut TestAppContext) {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "traziel-board-state-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let mut db = Store::open(std::path::Path::new(":memory:")).unwrap();
    let run =
        crate::workflow_fixture::seed_escalated(&mut db, &dir, "codex", &mut Vec::new()).unwrap();
    let project = dir.join("escalated").canonicalize().unwrap();
    let store: Database = Arc::new(Mutex::new(db));
    let jira = Arc::new(Simulated::parse(JIRA).unwrap());
    let window = cx.update(|cx| {
        crate::input::bind(cx);
        let (store, jira) = (store.clone(), jira.clone());
        let project = project.to_string_lossy().to_string();
        cx.open_window(Default::default(), |_, cx| {
            cx.new(|cx| {
                let source: Arc<dyn Source> = jira.clone();
                TaskBoard::with_source(store, project, source, Some(jira), cx)
            })
        })
        .unwrap()
    });
    cx.run_until_parked();
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    let card = format!("ticket:{run}:greet");
    let status = window
        .update(&mut cx, |board, _, _| {
            board.card(&card).expect("on the board").status.clone()
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(status, "Needs you", "the shared work state, not the column");
    assert!(
        cx.debug_bounds(Box::leak(
            format!("board-card-status-{card}").into_boxed_str()
        ))
        .is_some(),
        "the card draws the work state"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// F7: an open delivery/review view reads its run again when a run-level
/// change reaches the board (the Librarian finished, a ticket closed), instead
/// of keeping what it showed until it is reopened.
#[gpui::test]
fn an_open_review_view_reads_the_run_again_when_the_run_changes(cx: &mut TestAppContext) {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "traziel-board-review-refresh-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let mut db = Store::open(std::path::Path::new(":memory:")).unwrap();
    let run =
        crate::workflow_fixture::seed_escalated(&mut db, &dir, "codex", &mut Vec::new()).unwrap();
    let project = dir.join("escalated").canonicalize().unwrap();
    let store: Database = Arc::new(Mutex::new(db));
    let jira = Arc::new(Simulated::parse(JIRA).unwrap());
    let window = cx.update(|cx| {
        crate::input::bind(cx);
        let (store, jira) = (store.clone(), jira.clone());
        let project = project.to_string_lossy().to_string();
        cx.open_window(Default::default(), |_, cx| {
            cx.new(|cx| {
                let source: Arc<dyn Source> = jira.clone();
                TaskBoard::with_source(store, project, source, Some(jira), cx)
            })
        })
        .unwrap()
    });
    cx.run_until_parked();
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    let reads = |window: &WindowHandle<TaskBoard>, cx: &mut VisualTestContext| {
        window
            .update(cx, |board, _, cx| {
                board.reviews[run.as_str()].read(cx).reads()
            })
            .unwrap()
    };
    window
        .update(&mut cx, |board, _, cx| board.open_review(&run, cx))
        .unwrap();
    cx.run_until_parked();
    let before = reads(&window, &mut cx);
    assert!(before >= 1);
    window
        .update(&mut cx, |board, _, cx| board.reload(false, cx))
        .unwrap();
    cx.run_until_parked();
    assert!(
        reads(&window, &mut cx) > before,
        "the open review view was not read again"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Work that sits only in the last column of a narrow window is seen.
#[gpui::test]
fn finished_work_is_in_view_in_a_narrow_window_and_the_rest_is_named(cx: &mut TestAppContext) {
    let rig = rig(cx, true);
    let mut cx = VisualTestContext::from_window(rig.window.into(), cx);
    cx.simulate_resize(gpui::size(px(560.), px(600.)));
    cx.run_until_parked();
    rig.window
        .update(&mut cx, |board, _, cx| {
            let done: Vec<Card> = board::column_cards(&board.cards, Column::Done, &board.filter)
                .into_iter()
                .cloned()
                .collect();
            assert!(!done.is_empty(), "the fixture has finished work");
            board.cards = done;
            board.columns_scroll.set_offset(gpui::point(px(0.), px(0.)));
            board.revealed = false;
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    let done = Column::ALL.iter().position(|c| *c == Column::Done).unwrap();
    rig.window
        .update(&mut cx, |board, _, _| {
            assert!(
                !board.unseen_columns().iter().any(|(ix, _)| *ix == done),
                "its cards are on screen"
            );
            // Moved away by the reader, it is named and can be reached.
            board.columns_scroll.set_offset(gpui::point(px(0.), px(0.)));
            if board.unseen_columns().iter().any(|(ix, _)| *ix == done) {
                board.reveal_column(done);
                assert!(board.unseen_columns().is_empty());
            }
        })
        .unwrap();
}

#[gpui::test]
fn enter_adds_a_comment_and_a_failed_one_stays_in_the_field(cx: &mut TestAppContext) {
    let rig = rig(cx, false);
    let mut cx = VisualTestContext::from_window(rig.window.into(), cx);
    rig.window
        .update(&mut cx, |board, _, cx| {
            board
                .comment
                .update(cx, |i, cx| i.set_text("Kept".into(), cx));
            board.add_comment("local:L9", cx);
        })
        .unwrap();
    cx.run_until_parked();
    rig.window
        .update(&mut cx, |board, window, cx| {
            assert_eq!(board.comment.read(cx).content, "Kept");
            assert!(board.load_error.is_some());
            board.new_task(window, cx);
            board
                .title
                .update(cx, |i, cx| i.set_text("Write it".into(), cx));
            board.save(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    rig.window
        .update(&mut cx, |board, _, cx| {
            board.mode = Mode::Detail("local:L1".into());
            board.comment.update(cx, |_, cx| cx.emit(input::Submitted));
        })
        .unwrap();
    cx.run_until_parked();
    rig.window
        .update(&mut cx, |board, _, cx| {
            assert_eq!(board.card("local:L1").unwrap().detail.comments.len(), 1);
            assert_eq!(board.comment.read(cx).content, "");
        })
        .unwrap();
}

#[gpui::test]
fn a_jira_read_of_the_project_left_behind_is_dropped(cx: &mut TestAppContext) {
    let rig = rig(cx, true);
    let mut cx = VisualTestContext::from_window(rig.window.into(), cx);
    rig.window
        .update(&mut cx, |board, _, cx| {
            board.refresh_jira(cx);
            board.set_project("/missing/other-project", cx);
        })
        .unwrap();
    cx.run_until_parked();
    rig.window
        .update(&mut cx, |board, _, _| {
            assert!(board.cache.fetched_at.is_none(), "{:?}", board.cache);
            assert!(board.cards.is_empty() && !board.jira_loading);
        })
        .unwrap();
}
