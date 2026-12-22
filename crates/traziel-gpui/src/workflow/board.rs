//! The task board of one project: five columns of the project's own work
//! (tasks made here and the tickets of its workflow runs) and the Jira
//! issues of the project's linked key. Opening a card shows its detail in
//! place and returning leaves the board as it was (filters, selection and
//! scroll). Jira is read only: the board has no call that writes to it, its
//! status is shown as Jira says it, and what was read is cached with the time
//! it was read so an offline board still shows something and says how old it
//! is. All reads and writes run off the UI thread.
use super::{
    controls,
    review::{self, ReviewPanel},
    test_grid::{self, TestGrid},
    test_runs::TestRuns,
};
use crate::{
    input::{self, Input},
    runtime::{Database, locked},
    theme::*,
};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, Global, Role, ScrollHandle,
    SharedString, Subscription, Window, div, prelude::*, px, rgb,
};
use std::{collections::HashMap, path::Path, sync::Arc};
use traziel_core::workflow::{
    board::{
        self, Cache, Card, Column, Filter, Freshness, Live, Origin, Simulated, Source, TaskInput,
        Tasks,
    },
    flow,
    ticket::{Decision, Status, Ticket},
};

pub(crate) enum Event {
    Close,
    /// The chat linked to a card.
    OpenSession(i64),
    /// A run's review changed what is due next (a ticket closed, integration
    /// verified): the app may need to start a chat for it.
    RunChanged(String),
    /// Another independent review of a run's whole result.
    ReviewAgain(String),
    /// The user's answer to a ticket that was handed to them:
    /// `(run, ticket, escalated at, decision)`.
    Resolve(
        String,
        String,
        u64,
        traziel_core::workflow::ticket::Decision,
    ),
}
impl EventEmitter<Event> for TaskBoard {}

/// What "Updated in Jira" shows and, when the timestamp could be read, the
/// exact moment for its tooltip (local time, then the value Jira sent).
pub(crate) fn updated_fact(updated: &str, now: u64) -> (String, Option<String>) {
    (
        board::updated_label(updated, now),
        board::exact_label(updated).map(|exact| format!("{exact} ({updated})")),
    )
}

/// Where Jira's data comes from, set once at start-up: the real connection,
/// or (only in the isolated `--fixture` mode) a canned one.
#[derive(Clone)]
pub(crate) struct BoardSource {
    pub source: Arc<dyn Source>,
    /// The canned source, so the fixture can switch it offline.
    pub simulated: Option<Arc<Simulated>>,
}
impl Global for BoardSource {}

pub(crate) fn set_simulated_source(source: Arc<Simulated>, cx: &mut App) {
    cx.set_global(BoardSource {
        source: source.clone(),
        simulated: Some(source),
    });
}

enum Mode {
    Board,
    /// The review and delivery of this workflow run.
    Review(String),
    Detail(String),
    Edit(Editor),
}

struct Editor {
    /// `None`: a new task.
    id: Option<String>,
    status: Status,
    error: Option<String>,
    /// Where Esc and Cancel return to.
    from: Option<String>,
}

pub(crate) struct TaskBoard {
    store: Database,
    project: String,
    jira_key: Option<String>,
    source: Arc<dyn Source>,
    simulated: Option<Arc<Simulated>>,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    focus: FocusHandle,
    tasks: Tasks,
    runs: Vec<(String, Vec<Ticket>)>,
    cache: Cache,
    cards: Vec<Card>,
    /// Why the last read of Jira failed; the cache stays on screen.
    jira_error: Option<String>,
    load_error: Option<String>,
    loading: bool,
    jira_loading: bool,
    detail_loading: bool,
    /// The raw identifiers (chat and run numbers) of the open card are folded
    /// away until asked for.
    ids_open: bool,
    generation: u64,
    filter: Filter,
    search: Entity<Input>,
    selected: Option<String>,
    /// The live tests of the tickets opened so far, kept so a ticket's grid
    /// (selection, cursor) is as it was when you come back.
    grids: HashMap<String, Entity<TestGrid>>,
    /// The review views opened so far, by run: what was open stays open.
    reviews: HashMap<String, Entity<ReviewPanel>>,
    /// Where the focus goes at the next frame, after a change of view.
    refocus: Option<FocusHandle>,
    /// A card to open as soon as the cards are read (from the strip).
    pending_open: Option<String>,
    mode: Mode,
    scrolls: [ScrollHandle; 5],
    columns_scroll: ScrollHandle,
    /// The board was scrolled to its work once.
    revealed: bool,
    detail_scroll: ScrollHandle,
    title: Entity<Input>,
    body: Entity<Input>,
    assignee: Entity<Input>,
    files: Entity<Input>,
    depends: Entity<Input>,
    jira_input: Entity<Input>,
    comment: Entity<Input>,
    /// A Jira read in this window counts as the first one: not repeated on
    /// every return to the board.
    asked_jira: bool,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for TaskBoard {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

const COLUMN_MIN: f32 = 172.;
/// An empty column keeps its name and its count and leaves the room to the
/// columns with work.
const COLUMN_EMPTY: f32 = 112.;
const COLUMN_GAP: f32 = 8.;
const BOARD_PAD: f32 = 16.;

/// A `file://` address the system can open.
fn file_url(path: &Path) -> String {
    let text = path.to_string_lossy();
    format!(
        "file://{}",
        text.replace('%', "%25")
            .replace(' ', "%20")
            .replace('#', "%23")
            .replace('?', "%3F")
    )
}

fn amber() -> gpui::Hsla {
    if is_light() {
        rgb(0xb45309).into()
    } else {
        rgb(0xfbbf24).into()
    }
}
fn red() -> gpui::Hsla {
    if is_light() {
        rgb(0xb91c1c).into()
    } else {
        rgb(0xf87171).into()
    }
}
fn jira_blue() -> gpui::Hsla {
    if is_light() {
        rgb(0x1d4ed8).into()
    } else {
        rgb(0x7aa7ff).into()
    }
}

impl TaskBoard {
    pub(crate) fn new(store: Database, project: String, cx: &mut Context<Self>) -> Self {
        let (source, simulated) = match cx.try_global::<BoardSource>() {
            Some(set) => (set.source.clone(), set.simulated.clone()),
            None => {
                let dir = locked(&store)
                    .ok()
                    .and_then(|s| s.data_dir().map(Path::to_path_buf))
                    .unwrap_or_else(|| std::path::PathBuf::from(&project));
                (Arc::new(Live { data_dir: dir }) as Arc<dyn Source>, None)
            }
        };
        Self::with_source(store, project, source, simulated, cx)
    }

    pub(crate) fn with_source(
        store: Database,
        project: String,
        source: Arc<dyn Source>,
        simulated: Option<Arc<Simulated>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = |label: &'static str, hint: &'static str, cx: &mut Context<Self>| {
            cx.new(|cx| Input::field(label, hint, content(0.35), cx))
        };
        let search = field("Filter tasks", "Filter tasks", cx);
        let title = field("Title", "What needs doing", cx);
        let assignee = field("Assignee", "Who is on it", cx);
        let files = field("Files", "src/a.rs, docs/b.md", cx);
        let depends = field("Depends on", "L1, L2", cx);
        let jira_input = field("Jira issue", "PROJ-12 (optional)", cx);
        let comment = field("Comment", "Add a note", cx);
        let body =
            cx.new(|cx| Input::multiline_field("Description", "Details, how to check it", cx));
        let mut subscriptions = Vec::new();
        subscriptions.push(
            cx.subscribe(&search, |this, input, _: &input::Changed, cx| {
                this.filter.query = input.read(cx).content.to_string();
                this.keep_selection_visible();
                cx.notify();
            }),
        );
        subscriptions.push(cx.subscribe(&comment, |this, _, _: &input::Submitted, cx| {
            if let Mode::Detail(id) = &this.mode {
                let id = id.clone();
                this.add_comment(&id, cx);
            }
        }));
        let mut view = Self {
            store,
            project,
            jira_key: None,
            source,
            simulated,
            clock: Arc::new(traziel_core::time::now_ms),
            focus: cx.focus_handle(),
            tasks: Tasks::default(),
            runs: Vec::new(),
            cache: Cache::default(),
            cards: Vec::new(),
            jira_error: None,
            load_error: None,
            loading: true,
            jira_loading: false,
            detail_loading: false,
            ids_open: false,
            generation: 0,
            filter: Filter::default(),
            search,
            selected: None,
            grids: HashMap::new(),
            reviews: HashMap::new(),
            refocus: None,
            pending_open: None,
            mode: Mode::Board,
            scrolls: Default::default(),
            columns_scroll: ScrollHandle::new(),
            revealed: false,
            detail_scroll: ScrollHandle::new(),
            title,
            body,
            assignee,
            files,
            depends,
            jira_input,
            comment,
            asked_jira: false,
            _subscriptions: subscriptions,
        };
        view.reload(true, cx);
        view
    }

    #[cfg(test)]
    pub(crate) fn set_clock(&mut self, clock: Arc<dyn Fn() -> u64 + Send + Sync>) {
        self.clock = clock;
    }

    fn now(&self) -> u64 {
        (self.clock)()
    }

    /// The project this board shows; a different one starts over.
    pub(crate) fn set_project(&mut self, project: &str, cx: &mut Context<Self>) {
        if self.project == project {
            return;
        }
        self.project = project.to_owned();
        self.jira_key = None;
        self.tasks = Tasks::default();
        self.runs.clear();
        self.cache = Cache::default();
        self.cards.clear();
        self.jira_error = None;
        // Reads still running belong to the project left behind.
        self.jira_loading = false;
        self.detail_loading = false;
        self.filter = Filter::default();
        self.search
            .update(cx, |input, cx| input.set_text(String::new(), cx));
        self.selected = None;
        self.grids.clear();
        self.reviews.clear();
        self.revealed = false;
        self.mode = Mode::Board;
        self.asked_jira = false;
        self.reload(true, cx);
    }

    // ----- reading --------------------------------------------------------------

    /// Reads the local data and the cached Jira off the UI thread; with
    /// `ask_jira`, then asks Jira once.
    pub(crate) fn reload(&mut self, ask_jira: bool, cx: &mut Context<Self>) {
        // A run-level change (the Librarian finished, a ticket closed) reaches
        // the board here: an open delivery and review view shows the same
        // run, so it reads it again instead of keeping what it showed.
        for view in self.reviews.values() {
            view.update(cx, |view, cx| view.reload(cx));
        }
        self.generation += 1;
        let generation = self.generation;
        self.loading = true;
        let (store, project) = (self.store.clone(), self.project.clone());
        let work = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            let path = Path::new(&project);
            let key = flow::resolved(&store, path)?.jira_project;
            let tasks = board::load_tasks(&store, path)?;
            // The run history is a nicety: a store without it still has a board.
            let runs = board::run_tickets(&store, &project).unwrap_or_default();
            let cache = match &key {
                Some(key) => board::load_cache(&store, path, key)?,
                None => Cache::default(),
            };
            Ok::<_, String>((key, tasks, runs, cache))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.loading = false;
                match result {
                    Ok((key, tasks, runs, cache)) => {
                        this.load_error = None;
                        this.jira_key = key;
                        this.tasks = tasks;
                        this.runs = runs;
                        this.cache = cache;
                        this.rebuild();
                        if let Some(id) = this.pending_open.take()
                            && let Some(card) = this.card(&id).cloned()
                        {
                            this.enter(&card, cx);
                        }
                        if ask_jira && this.jira_key.is_some() && !this.asked_jira {
                            this.refresh_jira(cx);
                        }
                    }
                    Err(error) => this.load_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Asks Jira for the project's issues; the cache stays if it cannot answer.
    pub(crate) fn refresh_jira(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.jira_key.clone() else {
            return;
        };
        self.asked_jira = true;
        self.jira_loading = true;
        let (store, project, source, now) = (
            self.store.clone(),
            self.project.clone(),
            self.source.clone(),
            self.now(),
        );
        let asked = project.clone();
        let work = cx
            .background_executor()
            .spawn(async move { board::refresh(&store, &*source, Path::new(&project), &key, now) });
        cx.spawn(async move |this, cx| {
            let fetched = work.await;
            let _ = this.update(cx, |this, cx| {
                // Another project's board by now.
                if this.project != asked {
                    return;
                }
                this.jira_loading = false;
                match fetched {
                    Ok(fetched) => {
                        this.cache = fetched.cache;
                        this.jira_error = fetched.error;
                        this.rebuild();
                    }
                    Err(error) => this.jira_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_detail(&mut self, key: String, cx: &mut Context<Self>) {
        let Some(project_key) = self.jira_key.clone() else {
            return;
        };
        self.detail_loading = true;
        let (store, project, source, now) = (
            self.store.clone(),
            self.project.clone(),
            self.source.clone(),
            self.now(),
        );
        let asked = project.clone();
        let work = cx.background_executor().spawn(async move {
            board::refresh_detail(
                &store,
                &*source,
                Path::new(&project),
                &project_key,
                &key,
                now,
            )
        });
        cx.spawn(async move |this, cx| {
            let fetched = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.project != asked {
                    return;
                }
                this.detail_loading = false;
                match fetched {
                    Ok(fetched) => {
                        this.cache = fetched.cache;
                        this.jira_error = fetched.error;
                        this.rebuild();
                    }
                    Err(error) => this.jira_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn rebuild(&mut self) {
        self.cards = board::build(&self.tasks, &self.runs, &self.cache);
        if let Some(selected) = &self.selected
            && !self.cards.iter().any(|c| &c.id == selected)
        {
            self.selected = None;
        }
        self.keep_selection_visible();
    }

    /// A selection a filter hides moves to the first card still shown.
    fn keep_selection_visible(&mut self) {
        let shown = self.selected.as_ref().is_some_and(|id| {
            self.cards
                .iter()
                .any(|c| &c.id == id && self.filter.matches(c))
        });
        if !shown {
            self.selected = board::step(&self.cards, &self.filter, None, 0, 0);
        }
    }

    fn card(&self, id: &str) -> Option<&Card> {
        self.cards.iter().find(|c| c.id == id)
    }

    fn freshness(&self) -> Freshness {
        board::freshness(
            self.cache.fetched_at,
            self.now(),
            self.jira_error.as_deref(),
        )
    }

    // ----- moving about ---------------------------------------------------------------

    pub(crate) fn open(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.card(id).cloned() else {
            return;
        };
        self.enter(&card, cx);
        window.focus(&self.focus, cx);
    }

    /// The card whose detail is open, and whether it shows tests.
    #[cfg(test)]
    pub(crate) fn detail_card(&self) -> Option<(&str, bool)> {
        match &self.mode {
            Mode::Detail(id) => Some((id.as_str(), self.grids.contains_key(id))),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn grid_of(&self, id: &str) -> Option<Entity<TestGrid>> {
        self.grids.get(id).cloned()
    }

    fn enter(&mut self, card: &Card, cx: &mut Context<Self>) {
        self.selected = Some(card.id.clone());
        self.mode = Mode::Detail(card.id.clone());
        self.ids_open = false;
        self.detail_scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.comment
            .update(cx, |input, cx| input.set_text(String::new(), cx));
        if card.origin == Origin::Jira {
            self.refresh_detail(card.badge.clone(), cx);
        }
        self.ensure_grid(card, cx);
        cx.notify();
    }

    /// A workflow ticket's detail, with its tests: now when the board knows
    /// the ticket, else once it has been read.
    pub(crate) fn open_ticket(
        &mut self,
        run: &str,
        ticket: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = format!("ticket:{run}:{ticket}");
        if self.card(&id).is_some() {
            self.open(&id, window, cx);
        } else {
            self.pending_open = Some(id);
            self.mode = Mode::Board;
            self.reload(false, cx);
            window.focus(&self.focus, cx);
        }
    }

    /// A workflow ticket shows its tests: the grid is made on first open.
    fn ensure_grid(&mut self, card: &Card, cx: &mut Context<Self>) {
        let Origin::Ticket { run } = &card.origin else {
            return;
        };
        if self.grids.contains_key(&card.id) {
            return;
        }
        let Some(ticket) = card.id.strip_prefix(&format!("ticket:{run}:")) else {
            return;
        };
        let key = (run.clone(), ticket.to_owned());
        let runs = TestRuns::shared(&self.store, cx);
        let view = cx.new(|cx| TestGrid::new(runs, key, cx));
        self._subscriptions.push(
            cx.subscribe(&view, |this, _, event: &test_grid::Event, cx| match event {
                test_grid::Event::OpenFile(path) => cx.open_url(&file_url(path)),
                test_grid::Event::OpenReview(run) => {
                    let run = run.clone();
                    this.open_review(&run, cx);
                }
            }),
        );
        self.grids.insert(card.id.clone(), view);
    }

    /// The review and delivery of a workflow run, made on first open. The
    /// focus moves at the next frame, so this needs no window.
    pub(crate) fn open_review(&mut self, run: &str, cx: &mut Context<Self>) {
        if !self.reviews.contains_key(run) {
            let store = self.store.clone();
            let project = self.project.clone();
            let id = run.to_owned();
            let view = cx.new(|cx| ReviewPanel::new(store, project, id, cx));
            self._subscriptions
                .push(
                    cx.subscribe(&view, |this, _, event: &review::Event, cx| match event {
                        review::Event::Back => {
                            this.mode = Mode::Board;
                            this.refocus = Some(this.focus.clone());
                            cx.notify();
                        }
                        review::Event::OpenFile(path) => cx.open_url(&file_url(path)),
                        review::Event::Changed(run) => cx.emit(Event::RunChanged(run.clone())),
                        review::Event::ReviewAgain(run) => cx.emit(Event::ReviewAgain(run.clone())),
                        review::Event::OpenSession(id) => cx.emit(Event::OpenSession(*id)),
                        review::Event::OpenTests(key) => {
                            this.pending_open = Some(format!("ticket:{}:{}", key.0, key.1));
                            this.mode = Mode::Board;
                            this.reload(false, cx);
                        }
                    }),
                );
            self.reviews.insert(run.to_owned(), view);
        } else if let Some(view) = self.reviews.get(run) {
            view.update(cx, |view, cx| view.reload(cx));
        }
        self.mode = Mode::Review(run.to_owned());
        self.refocus = self.reviews.get(run).map(|view| view.focus_handle(cx));
        cx.notify();
    }

    /// Back to the board exactly as it was left.
    pub(crate) fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.mode = Mode::Board;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn reveal(&self, id: &str) {
        for (col, column) in Column::ALL.iter().enumerate() {
            let list = board::column_cards(&self.cards, *column, &self.filter);
            if let Some(row) = list.iter().position(|c| c.id == id) {
                self.scrolls[col].scroll_to_item(row);
                self.reveal_column(col);
            }
        }
    }

    /// How many cards each column shows now.
    fn counts(&self) -> [usize; 5] {
        Column::ALL.map(|c| board::column_cards(&self.cards, c, &self.filter).len())
    }

    /// The least width of each column. A board with nothing at all keeps them
    /// equal.
    fn column_mins(counts: &[usize; 5]) -> [f32; 5] {
        let empty = counts.iter().all(|n| *n == 0);
        counts.map(|n| {
            if n > 0 || empty {
                COLUMN_MIN
            } else {
                COLUMN_EMPTY
            }
        })
    }

    /// Where each column starts and ends inside the board, `viewport` wide.
    fn column_spans(counts: &[usize; 5], viewport: f32) -> [(f32, f32); 5] {
        let mins = Self::column_mins(counts);
        let gaps = COLUMN_GAP * (mins.len() as f32 - 1.);
        let spare = (viewport - 2. * BOARD_PAD - gaps - mins.iter().sum::<f32>()).max(0.);
        let growing = mins.iter().filter(|m| **m == COLUMN_MIN).count().max(1) as f32;
        let mut x = BOARD_PAD;
        mins.map(|min| {
            let width = min
                + if min == COLUMN_MIN {
                    spare / growing
                } else {
                    0.
                };
            let span = (x, x + width);
            x += width + COLUMN_GAP;
            span
        })
    }

    /// Columns with work that are out of sight, to name them and reach them.
    fn unseen_columns(&self) -> Vec<(usize, usize)> {
        let viewport = f32::from(self.columns_scroll.bounds().size.width);
        if viewport <= 0. {
            return Vec::new();
        }
        let counts = self.counts();
        let left = -f32::from(self.columns_scroll.offset().x);
        Self::column_spans(&counts, viewport)
            .iter()
            .enumerate()
            .filter(|(ix, (start, end))| {
                let seen = end.min(left + viewport) - start.max(left);
                counts[*ix] > 0 && seen < (end - start) / 2.
            })
            .map(|(ix, _)| (ix, counts[ix]))
            .collect()
    }

    /// The first time a project's cards are shown, some of its work is in view.
    fn reveal_work(&mut self) {
        let viewport = f32::from(self.columns_scroll.bounds().size.width);
        if self.revealed || self.loading || viewport <= 0. {
            return;
        }
        self.revealed = true;
        let counts = self.counts();
        let with_work = counts.iter().filter(|n| **n > 0).count();
        if with_work > 0
            && self.unseen_columns().len() == with_work
            && let Some(first) = counts.iter().position(|n| *n > 0)
        {
            self.reveal_column(first);
        }
    }

    /// Brings a column into view when the board is wider than the window.
    fn reveal_column(&self, col: usize) {
        let viewport = f32::from(self.columns_scroll.bounds().size.width);
        if viewport <= 0. {
            return;
        }
        let (from, to) = Self::column_spans(&self.counts(), viewport)[col];
        let (start, end) = (from - BOARD_PAD, to + BOARD_PAD);
        let offset = self.columns_scroll.offset();
        let current = -f32::from(offset.x);
        let target = if start < current {
            start
        } else if end > current + viewport {
            end - viewport
        } else {
            return;
        };
        self.columns_scroll
            .set_offset(gpui::point(px(-target.max(0.)), offset.y));
    }

    fn step(&mut self, columns: i32, rows: i32, cx: &mut Context<Self>) {
        if let Some(next) = board::step(
            &self.cards,
            &self.filter,
            self.selected.as_deref(),
            columns,
            rows,
        ) {
            self.reveal(&next);
            self.selected = Some(next);
            cx.notify();
        }
    }

    /// Escape: leave the search box, else the form or the detail, else the board.
    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.mode {
            Mode::Board => {
                if self.search.focus_handle(cx).is_focused(window) {
                    window.focus(&self.focus, cx);
                } else {
                    cx.emit(Event::Close);
                }
            }
            Mode::Detail(_) | Mode::Review(_) => self.back(window, cx),
            Mode::Edit(_) => self.cancel_edit(window, cx),
        }
    }

    fn on_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.focus.is_focused(window) {
            return false;
        }
        match (&self.mode, key) {
            (Mode::Board, "left") => self.step(-1, 0, cx),
            (Mode::Board, "right") => self.step(1, 0, cx),
            (Mode::Board, "up") => self.step(0, -1, cx),
            (Mode::Board, "down") => self.step(0, 1, cx),
            (Mode::Board, "enter") => {
                if let Some(id) = self.selected.clone() {
                    self.open(&id, window, cx);
                }
            }
            (Mode::Board, "n") => self.new_task(window, cx),
            (Mode::Board, "r") => self.refresh_jira(cx),
            (Mode::Board, "/") => window.focus(&self.search.focus_handle(cx), cx),
            (Mode::Board, "escape") => cx.emit(Event::Close),
            (Mode::Detail(_) | Mode::Review(_), "escape" | "backspace") => self.back(window, cx),
            (Mode::Detail(id), "e") => {
                let id = id.clone();
                self.edit(&id, window, cx)
            }
            // Into the tests of a ticket, where the arrow keys pick a test.
            (Mode::Detail(id), "t") => match self.grids.get(id) {
                Some(grid) => window.focus(&grid.focus_handle(cx), cx),
                None => return false,
            },
            (Mode::Edit(_), "escape") => self.cancel_edit(window, cx),
            _ => return false,
        }
        true
    }

    // ----- making and editing local tasks ------------------------------------------------

    fn set_inputs(&mut self, input: &TaskInput, cx: &mut Context<Self>) {
        let set = |entity: &Entity<Input>, text: String, cx: &mut Context<Self>| {
            entity.update(cx, |input, cx| input.set_text(text, cx))
        };
        set(&self.title, input.title.clone(), cx);
        set(&self.body, input.body.clone(), cx);
        set(&self.assignee, input.assignee.clone(), cx);
        set(&self.files, input.files.join(", "), cx);
        set(&self.depends, input.depends_on.join(", "), cx);
        set(&self.jira_input, input.jira.clone().unwrap_or_default(), cx);
    }

    pub(crate) fn new_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_inputs(&TaskInput::default(), cx);
        let from = match &self.mode {
            Mode::Detail(id) => Some(id.clone()),
            _ => None,
        };
        self.mode = Mode::Edit(Editor {
            id: None,
            status: Status::Pending,
            error: None,
            from,
        });
        window.focus(&self.title.focus_handle(cx), cx);
        cx.notify();
    }

    fn edit(&mut self, card_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(task_id) = card_id.strip_prefix("local:") else {
            return;
        };
        let Some(task) = self.tasks.get(task_id).cloned() else {
            return;
        };
        self.set_inputs(
            &TaskInput {
                title: task.title,
                body: task.body,
                status: task.status,
                assignee: task.assignee,
                depends_on: task.depends_on,
                files: task.files,
                jira: task.jira,
            },
            cx,
        );
        self.mode = Mode::Edit(Editor {
            id: Some(task.id),
            status: task.status.unwrap_or(Status::Pending),
            error: None,
            from: Some(card_id.to_owned()),
        });
        window.focus(&self.title.focus_handle(cx), cx);
        cx.notify();
    }

    fn cancel_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let from = match &self.mode {
            Mode::Edit(editor) => editor.from.clone(),
            _ => None,
        };
        match from {
            Some(id) if self.card(&id).is_some() => self.open_without_fetch(&id, window, cx),
            _ => self.back(window, cx),
        }
    }

    fn open_without_fetch(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(id.to_owned());
        self.mode = Mode::Detail(id.to_owned());
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn form(&self, status: Status, cx: &App) -> TaskInput {
        let text = |entity: &Entity<Input>| entity.read(cx).content.to_string();
        let list = |entity: &Entity<Input>| -> Vec<String> {
            text(entity)
                .split([',', '\n'])
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect()
        };
        TaskInput {
            title: text(&self.title),
            body: text(&self.body),
            status: Some(status),
            assignee: text(&self.assignee),
            depends_on: list(&self.depends),
            files: list(&self.files),
            jira: Some(text(&self.jira_input)).filter(|k| !k.trim().is_empty()),
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Mode::Edit(editor) = &self.mode else {
            return;
        };
        let (id, status) = (editor.id.clone(), editor.status);
        let input = self.form(status, cx);
        let (store, project, now) = (self.store.clone(), self.project.clone(), self.now());
        let work = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            board::edit_tasks(&store, Path::new(&project), |tasks| match id {
                Some(id) => tasks.update(&id, &input, now).map(|()| id),
                None => tasks.create(&input, now),
            })
        });
        cx.spawn_in(window, async move |this, cx| {
            let saved = work.await;
            let _ = this.update_in(cx, |this, window, cx| match saved {
                Ok(id) => {
                    this.reload_then_open(format!("local:{id}"), window, cx);
                }
                Err(error) => {
                    if let Mode::Edit(editor) = &mut this.mode {
                        editor.error = Some(error);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Reads the data again and then shows `id`, so what was just saved is what is shown.
    fn reload_then_open(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.reload(false, cx);
        let (store, project) = (self.store.clone(), self.project.clone());
        let work = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            board::load_tasks(&store, Path::new(&project))
        });
        cx.spawn_in(window, async move |this, cx| {
            let tasks = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Ok(tasks) = tasks {
                    this.tasks = tasks;
                    this.rebuild();
                }
                this.open_without_fetch(&id, window, cx);
            });
        })
        .detach();
    }

    /// Moves a task made on the board to another column. The user's own
    /// decision, kept as it is; nothing is sent anywhere.
    fn move_task(&mut self, card_id: &str, status: Status, cx: &mut Context<Self>) {
        let Some(task_id) = card_id.strip_prefix("local:").map(str::to_owned) else {
            return;
        };
        let Some(task) = self.tasks.get(&task_id).cloned() else {
            return;
        };
        let input = TaskInput {
            title: task.title,
            body: task.body,
            status: Some(status),
            assignee: task.assignee,
            depends_on: task.depends_on,
            files: task.files,
            jira: task.jira,
        };
        self.save_task(task_id, input, cx);
    }

    fn save_task(&mut self, id: String, input: TaskInput, cx: &mut Context<Self>) {
        let (store, project, now) = (self.store.clone(), self.project.clone(), self.now());
        let work = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            board::edit_tasks(&store, Path::new(&project), |tasks| {
                tasks.update(&id, &input, now)
            })
        });
        self.after_save(work, cx);
    }

    fn add_comment(&mut self, card_id: &str, cx: &mut Context<Self>) {
        let Some(task_id) = card_id.strip_prefix("local:").map(str::to_owned) else {
            return;
        };
        let text = self.comment.read(cx).content.to_string();
        if text.trim().is_empty() {
            return;
        }
        let (store, project, now) = (self.store.clone(), self.project.clone(), self.now());
        let sent = text.clone();
        let work = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            board::edit_tasks(&store, Path::new(&project), |tasks| {
                tasks.comment(&task_id, &text, now)
            })
        });
        // The text stays in the field until it is saved.
        let saved = cx.spawn(async move |this, cx| {
            work.await?;
            let _ = this.update(cx, |this, cx| {
                this.comment.update(cx, |input, cx| {
                    if input.content == sent {
                        input.set_text(String::new(), cx);
                    }
                })
            });
            Ok(())
        });
        self.after_save(saved, cx);
    }

    fn after_save(&mut self, work: gpui::Task<Result<(), String>>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let saved = work.await;
            let _ = this.update(cx, |this, cx| {
                match saved {
                    Ok(()) => this.reload(false, cx),
                    Err(error) => this.load_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ----- drawing ---------------------------------------------------------------------

    fn header(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let project = Path::new(&self.project)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| self.project.clone());
        let people = board::assignees(&self.cards);
        let assignee_label = match &self.filter.assignee {
            Some(name) => format!("Assignee: {name}"),
            None => "Anyone".to_owned(),
        };
        let origin_label = format!("Origin: {}", self.filter.origin.label());
        let loading = self.loading || self.jira_loading;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .pt_3()
            .pb_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon("dashboard", 16.).text_color(content(0.6)))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(15.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(content(0.9))
                            .child(format!("Tasks · {project}")),
                    )
                    .child(
                        controls::link(
                            "board-refresh",
                            if loading { "Reading…" } else { "Refresh" },
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.reload(false, cx);
                            this.refresh_jira(cx);
                        })),
                    )
                    .children(self.runs.last().map(|(run, _)| {
                        let run = run.clone();
                        controls::link("board-review", "Review")
                            .on_click(cx.listener(move |this, _, _, cx| this.open_review(&run, cx)))
                    }))
                    .child(
                        controls::button("board-new", "New task", false)
                            .on_click(cx.listener(|this, _, window, cx| this.new_task(window, cx))),
                    )
                    .child(
                        controls::link("board-close", "Close")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Close))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        controls::field(&self.search)
                            .min_w(px(160.))
                            .max_w(px(320.)),
                    )
                    .child(
                        controls::chip(
                            "board-origin",
                            origin_label,
                            self.filter.origin != board::OriginFilter::All,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.filter.origin = this.filter.origin.next();
                            this.keep_selection_visible();
                            cx.notify();
                        })),
                    )
                    .child(
                        controls::chip("board-blocked", "Blocked only", self.filter.blocked_only)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.filter.blocked_only = !this.filter.blocked_only;
                                this.keep_selection_visible();
                                cx.notify();
                            })),
                    )
                    .child(
                        controls::chip(
                            "board-assignee",
                            assignee_label,
                            self.filter.assignee.is_some(),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            // Anyone, then each person in turn.
                            let people = board::assignees(&this.cards);
                            this.filter.assignee = match &this.filter.assignee {
                                None => people.first().cloned(),
                                Some(current) => people
                                    .iter()
                                    .position(|p| p == current)
                                    .and_then(|ix| people.get(ix + 1).cloned()),
                            };
                            this.keep_selection_visible();
                            cx.notify();
                        }))
                        .when(people.is_empty(), |d| d.opacity(0.5)),
                    )
                    .when(self.filter.is_active(), |d| {
                        d.child(controls::link("board-clear", "Clear filters").on_click(
                            cx.listener(|this, _, _, cx| {
                                this.filter = Filter::default();
                                this.search
                                    .update(cx, |input, cx| input.set_text(String::new(), cx));
                                this.keep_selection_visible();
                                cx.notify();
                            }),
                        ))
                    }),
            )
    }

    /// One line about Jira: how old what is shown is, or why it is not fresh.
    fn banner(&mut self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let key = self.jira_key.clone();
        let (text, tone) = match (&key, self.freshness()) {
            (None, _) => (
                "No Jira project is linked to this project. Choose one in Project settings → Engineering workflow."
                    .to_owned(),
                content(0.45),
            ),
            (Some(key), _) if self.jira_loading && self.cache.fetched_at.is_none() => {
                (format!("Reading Jira {key}…"), content(0.55))
            }
            (Some(key), Freshness::Never) => (format!("Jira {key} · not read yet"), content(0.55)),
            (Some(key), Freshness::Fresh { age_ms }) => (
                format!("Jira {key} · read {}", board::age_label(age_ms)),
                content(0.5),
            ),
            (Some(key), Freshness::Stale { age_ms }) => (
                format!(
                    "Jira {key} · read {} · may be out of date",
                    board::age_label(age_ms)
                ),
                amber(),
            ),
            (Some(key), Freshness::Offline { age_ms, error }) => (
                match age_ms {
                    Some(age) => format!(
                        "{error} (Jira {key}). Showing what was read {}.",
                        board::age_label(age)
                    ),
                    None => format!("{error} (Jira {key}). Nothing is cached yet."),
                },
                red(),
            ),
        };
        let simulated = self.simulated.clone();
        let mut row = div()
            .id("board-banner")
            .debug_selector(|| "board-banner".into())
            .role(Role::Status)
            .aria_label(text.clone())
            .px_4()
            .pb_2()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .text_size(px(12.))
            .line_height(px(16.))
            .child(div().min_w_0().flex_1().text_color(tone).child(text));
        if let Some(simulated) = simulated {
            let offline = simulated.offline();
            row = row
                .child(
                    div()
                        .px(px(6.))
                        .rounded_sm()
                        .bg(content(0.08))
                        .text_color(content(0.6))
                        .child("Simulated Jira"),
                )
                .child(
                    controls::link(
                        "board-sim-offline",
                        if offline { "Go online" } else { "Go offline" },
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        simulated.set_offline(!simulated.offline());
                        this.refresh_jira(cx);
                    })),
                );
        }
        Some(row.into_any_element())
    }

    fn column_view(
        &mut self,
        ix: usize,
        column: Column,
        min: f32,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let cards: Vec<Card> = board::column_cards(&self.cards, column, &self.filter)
            .into_iter()
            .cloned()
            .collect();
        let count = cards.len();
        let empty = if self.filter.is_active() {
            "No match"
        } else {
            "Nothing here"
        };
        let selected = self.selected.clone();
        div()
            .id(("board-column", ix))
            .debug_selector(move || format!("board-column-{ix}"))
            .role(Role::Group)
            .aria_label(format!("{}, {count}", column.label()))
            .map(|d| {
                if min == COLUMN_MIN {
                    d.flex_1().min_w(px(min))
                } else {
                    d.flex_none().w(px(min))
                }
            })
            .h_full()
            .min_h_0()
            .flex()
            .flex_col()
            .rounded_lg()
            .border_1()
            .border_color(content(0.08))
            .bg(content(0.025))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_2()
                    .child(
                        div()
                            .flex_1()
                            .whitespace_nowrap()
                            .text_size(px(12.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(content(0.7))
                            .child(column.label()),
                    )
                    .child(
                        div()
                            .px(px(6.))
                            .rounded_full()
                            .bg(content(0.08))
                            .text_size(px(11.))
                            .text_color(content(0.55))
                            .child(count.to_string()),
                    ),
            )
            .child(
                div()
                    .id(("board-list", ix))
                    .min_h_0()
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.scrolls[ix])
                    .px_2()
                    .pb_2()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .children(cards.iter().map(|card| {
                        self.card_view(card, selected.as_deref() == Some(card.id.as_str()), cx)
                    }))
                    .when(cards.is_empty(), |d| {
                        d.child(
                            div()
                                .px_1()
                                .py_2()
                                .text_size(px(12.))
                                .text_color(content(0.35))
                                .child(empty),
                        )
                    }),
            )
            .into_any_element()
    }

    /// A compact card: the title, where it comes from, who has it and
    /// what blocks it. The rest opens in the detail.
    fn card_view(&self, card: &Card, selected: bool, cx: &mut Context<Self>) -> gpui::AnyElement {
        let id = card.id.clone();
        let jira = card.origin == Origin::Jira;
        let mut meta = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(6.))
            .gap_y(px(2.))
            .text_size(px(11.))
            .line_height(px(16.))
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(5.))
                    .rounded_sm()
                    .bg(if jira {
                        jira_blue().opacity(0.14)
                    } else {
                        content(0.08)
                    })
                    .text_color(if jira { jira_blue() } else { content(0.6) })
                    .child(card.badge.clone()),
            );
        // Jira's own status, or the work state a workflow ticket is in
        // (`Ticket::work`): "Checks pending" is not "In review". A task the
        // user made only has its column, which says the same.
        if jira || matches!(card.origin, Origin::Ticket { .. }) {
            meta = meta.child(
                div()
                    .debug_selector({
                        let id = id.clone();
                        move || format!("board-card-status-{id}")
                    })
                    .min_w_0()
                    .max_w(px(104.))
                    .truncate()
                    .text_color(content(0.5))
                    .child(card.status.clone()),
            );
        }
        // Wraps to a second line rather than cutting the assignee off.
        if let Some(who) = &card.assignee {
            meta = meta.child(
                div()
                    .ml_auto()
                    .min_w_0()
                    .max_w(px(120.))
                    .truncate()
                    .text_color(content(0.5))
                    .child(who.clone()),
            );
        }
        if let Some(session) = card.session {
            // The permanent link: it opens the chat, bringing back its tab.
            let mut chat = div()
                .id(SharedString::from(format!("board-card-chat-{}", card.id)))
                .role(Role::Button)
                .aria_label(format!("Open chat: {}", card.title))
                .flex_shrink_0()
                .cursor_pointer()
                .rounded_sm()
                .hover(|s| s.bg(content(0.12)))
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(Event::OpenSession(session))
                }))
                .child(icon("chatting", 12.).text_color(content(0.5)));
            if card.assignee.is_none() {
                chat = chat.ml_auto();
            }
            meta = meta.child(chat);
        }
        let label = format!(
            "{}, {}, {}{}",
            card.title,
            card.badge,
            card.status,
            card.blocker
                .as_ref()
                .map(|b| format!(", {b}"))
                .unwrap_or_default()
        );
        let click_id = id.clone();
        div()
            .id(SharedString::from(format!("board-card-{id}")))
            .debug_selector({
                let id = id.clone();
                move || format!("board-card-{id}")
            })
            .role(Role::Button)
            .aria_label(label)
            .aria_selected(selected)
            .cursor_pointer()
            .child(crate::delegation_motion::anchor(
                crate::delegation_motion::Spot::Card(id.clone()),
            ))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(4.))
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(if selected {
                accent_color()
            } else {
                content(0.1)
            })
            .bg(if selected {
                content(0.09)
            } else {
                content(0.05)
            })
            .hover(|s| s.bg(content(0.09)))
            .child(
                div()
                    // The whole name: a card is as tall as it needs.
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .text_color(content(0.9))
                    .child(card.title.clone()),
            )
            .child(meta)
            .when_some(card.blocker.clone(), |d, blocker| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .text_size(px(11.))
                        .line_height(px(16.))
                        .text_color(amber())
                        .child(icon("alert-circle", 12.).text_color(amber()))
                        .child(div().min_w_0().flex_1().child(blocker)),
                )
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open(&click_id, window, cx);
            }))
            .into_any_element()
    }

    /// What is out of sight, by name, and the way to it.
    fn unseen_row(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let unseen = self.unseen_columns();
        (!unseen.is_empty()).then(|| {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_1()
                .px_4()
                .pb_2()
                .child(controls::hint("Out of view:"))
                .children(unseen.into_iter().map(|(ix, count)| {
                    controls::link(
                        format!("board-reach-{ix}"),
                        format!("{} \u{b7} {count}", Column::ALL[ix].label()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.reveal_column(ix);
                        cx.notify();
                    }))
                }))
        })
    }

    fn board_body(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let mins = Self::column_mins(&self.counts());
        let columns: Vec<gpui::AnyElement> = Column::ALL
            .iter()
            .enumerate()
            .map(|(ix, column)| self.column_view(ix, *column, mins[ix], cx))
            .collect();
        let mut body = div()
            .id("board-columns")
            .debug_selector(|| "board-columns".into())
            .flex_1()
            .min_h_0()
            .overflow_x_scroll()
            .track_scroll(&self.columns_scroll)
            .px_4()
            .pb_4()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .h_full()
                    .w_full()
                    // Wide enough for every column, so a narrow window scrolls
                    // instead of squeezing them.
                    .min_w(px(
                        mins.iter().sum::<f32>() + COLUMN_GAP * (mins.len() as f32 - 1.)
                    ))
                    .children(columns),
            );
        if let Some(error) = self.load_error.clone() {
            body = body.child(controls::error(error));
        }
        body.into_any_element()
    }

    /// A fact whose exact value is in a tooltip.
    fn fact_tip(label: &'static str, value: String, tip: String) -> gpui::AnyElement {
        let tip: SharedString = tip.into();
        div()
            .id(label)
            .tooltip(move |_, cx| cx.new(|_| super::test_grid::Tip(tip.clone())).into())
            .child(Self::fact(label, value))
            .into_any_element()
    }

    fn fact(label: &'static str, value: String) -> gpui::AnyElement {
        div()
            .flex()
            .gap_3()
            .text_size(px(12.))
            .line_height(px(18.))
            .child(
                div()
                    .w(px(96.))
                    .flex_shrink_0()
                    .text_color(content(0.45))
                    .child(label),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .text_color(content(0.85))
                    .child(value),
            )
            .into_any_element()
    }

    fn section(label: &'static str) -> gpui::Div {
        div()
            .pt_3()
            .pb_1()
            .text_size(px(11.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(content(0.45))
            .child(label)
    }

    fn lines(items: &[String]) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(items.iter().map(|line| {
                div()
                    .flex()
                    .gap(px(6.))
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(content(0.8))
                    .child(div().flex_shrink_0().text_color(content(0.4)).child("•"))
                    .child(div().min_w_0().flex_1().child(line.clone()))
            }))
    }

    /// A ticket handed to the user: the ways out, in words they can act on.
    fn decision_section(
        &mut self,
        run: &str,
        card: &str,
        at: u64,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let ticket = card
            .strip_prefix(&format!("ticket:{run}:"))
            .unwrap_or(card)
            .to_owned();
        let on = |decision: Decision| {
            let (run, ticket) = (run.to_owned(), ticket.clone());
            cx.listener(move |_, _, _, cx| {
                cx.emit(Event::Resolve(run.clone(), ticket.clone(), at, decision))
            })
        };
        div()
            .id("board-decision")
            .debug_selector(|| "board-decision".into())
            .mt_2()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(gpui::Hsla::from(rgb(0xfbbf24)).opacity(0.5))
            .bg(gpui::Hsla::from(rgb(0xfbbf24)).opacity(0.08))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb(0xfbbf24))
                    .child("Waiting for your decision"),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(content(0.7))
                    .child(
                        "Retry gives it a new attempt budget. Mark resolved if the cause was outside the work and is fixed: its checks run again and the verifier follows. Cancel gives the ticket up.",
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        controls::button("board-decision-retry", "Retry", false)
                            .on_click(on(Decision::Retry)),
                    )
                    .child(
                        controls::button(
                            "board-decision-resolved",
                            "Mark resolved and check",
                            false,
                        )
                        .on_click(on(Decision::Verify)),
                    )
                    .child(
                        controls::button("board-decision-cancel", "Cancel ticket", true)
                            .on_click(on(Decision::Cancel)),
                    ),
            )
            .into_any_element()
    }

    fn detail_body(&mut self, id: &str, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(card) = self.card(id).cloned() else {
            return div()
                .p_4()
                .text_color(content(0.5))
                .child("This task is no longer on the board.")
                .into_any_element();
        };
        let jira = card.origin == Origin::Jira;
        let local = matches!(card.origin, Origin::Local);
        let freshness = self.freshness();
        let mut facts = vec![
            Self::fact(
                "Status",
                if jira {
                    format!("{} (Jira)", card.status)
                } else {
                    card.status.clone()
                },
            ),
            Self::fact("Column", card.column.label().to_owned()),
            Self::fact(
                if jira { "Assignee" } else { "Assignee / role" },
                card.assignee.clone().unwrap_or_else(|| "Unassigned".into()),
            ),
        ];
        if jira {
            // Like the other dates: how long ago, the exact value on hover.
            let (shown, exact) = updated_fact(&card.updated, self.now());
            facts.push(match exact {
                Some(exact) => Self::fact_tip("Updated in Jira", shown, exact),
                None => Self::fact("Updated in Jira", shown),
            });
            facts.push(Self::fact(
                "Read from Jira",
                match (card.detail.detail_at, &freshness) {
                    (_, Freshness::Offline { age_ms, error }) => format!(
                        "{error}; showing {}",
                        age_ms.map_or("nothing cached".to_owned(), board::age_label)
                    ),
                    (Some(at), _) => board::age_label(self.now().saturating_sub(at)),
                    (None, _) if self.detail_loading => "reading…".to_owned(),
                    (None, _) => "description and comments not read yet".to_owned(),
                },
            ));
        }
        if let Some((harness, model)) = &card.worker {
            facts.push(Self::fact(
                "Worker",
                super::delegation::model_label(harness, model.as_deref()),
            ));
        }
        if let Some(blocker) = &card.blocker {
            facts.push(Self::fact(
                if card.escalation.is_some() {
                    "Needs you"
                } else {
                    "Blocked"
                },
                blocker.clone(),
            ));
        }
        let mut body = div()
            .id("board-detail-body")
            .debug_selector(|| "board-detail-body".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.detail_scroll)
            .px_4()
            .pb_4()
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(facts);
        if local {
            let task_id = card.id.clone();
            body = body.child(Self::section("Move to")).child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(Column::ALL.iter().map(|column| {
                        let status = match column {
                            Column::Pending => Status::Pending,
                            Column::InProgress => Status::InProgress,
                            Column::InReview => Status::InReview,
                            Column::Blocked => Status::Blocked,
                            Column::Done => Status::Done,
                        };
                        let task_id = task_id.clone();
                        controls::chip(
                            SharedString::from(format!("board-move-{}", column.label())),
                            column.label(),
                            card.column == *column,
                        )
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.move_task(&task_id, status, cx)),
                        )
                    })),
            );
        }
        if let (Some(at), Origin::Ticket { run }) = (card.escalation, &card.origin) {
            body = body.child(self.decision_section(run, &card.id, at, cx));
        }
        if let Some(grid) = self.grids.get(&card.id) {
            body = body.child(div().pt_2().child(grid.clone()));
        }
        body = body.child(Self::section("Description")).child(
            div()
                .text_size(px(12.5))
                .line_height(px(19.))
                .text_color(if card.detail.description.is_empty() {
                    content(0.4)
                } else {
                    content(0.85)
                })
                .child(if card.detail.description.is_empty() {
                    if jira && card.detail.detail_at.is_none() {
                        "Not read from Jira yet.".to_owned()
                    } else {
                        "No description.".to_owned()
                    }
                } else {
                    card.detail.description.clone()
                }),
        );
        if !card.detail.depends_on.is_empty() {
            body = body
                .child(Self::section("Dependencies"))
                .child(Self::lines(&card.detail.depends_on));
        }
        if !card.detail.files.is_empty() {
            body = body
                .child(Self::section("Files"))
                .child(Self::lines(&card.detail.files));
        }
        if !card.detail.labels.is_empty() {
            body = body
                .child(Self::section("Labels"))
                .child(Self::lines(&[card.detail.labels.join(", ")]));
        }
        if !card.detail.linked_local.is_empty() {
            body = body
                .child(Self::section("Local tasks that refer to it"))
                .child(Self::lines(&card.detail.linked_local));
        }
        let ids_open = self.ids_open;
        body = body
            .child(
                Self::section("Identifiers")
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        controls::button(
                            "board-ids-toggle",
                            if ids_open { "Hide" } else { "Show" },
                            false,
                        )
                        .aria_expanded(ids_open)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.ids_open = !this.ids_open;
                            cx.notify();
                        })),
                    ),
            )
            .when(ids_open, |d| {
                d.children(
                    card.detail
                        .ids
                        .iter()
                        .map(|(label, value)| Self::fact(label, value.clone())),
                )
            });
        body = body.child(Self::section(if jira {
            "Comments in Jira"
        } else {
            "Comments"
        }));
        if card.detail.comments.is_empty() {
            body = body.child(
                div()
                    .text_size(px(12.))
                    .text_color(content(0.4))
                    .child("No comments."),
            );
        }
        body = body.children(card.detail.comments.iter().map(|(who, text)| {
            div()
                .py_1()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(content(0.45))
                        .child(who.clone()),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .line_height(px(19.))
                        .text_color(content(0.85))
                        .child(text.clone()),
                )
        }));
        if local {
            let task_id = card.id.clone();
            body = body.child(
                div()
                    .pt_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(controls::field(&self.comment))
                    .child(
                        controls::button("board-comment-add", "Add", false).on_click(
                            cx.listener(move |this, _, _, cx| this.add_comment(&task_id, cx)),
                        ),
                    ),
            );
        }
        body.into_any_element()
    }

    fn detail_view(&mut self, id: &str, cx: &mut Context<Self>) -> gpui::AnyElement {
        let card = self.card(id).cloned();
        let mut bar = div()
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .pt_3()
            .pb_2()
            .child(
                controls::link("board-back", "Board")
                    .child(icon("arrow-left", 12.))
                    .flex()
                    .items_center()
                    .gap_1()
                    .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
            );
        if let Some(card) = &card {
            let jira = card.origin == Origin::Jira;
            bar = bar
                .child(
                    div()
                        .flex_shrink_0()
                        .px(px(6.))
                        .rounded_sm()
                        .bg(if jira {
                            jira_blue().opacity(0.14)
                        } else {
                            content(0.08)
                        })
                        .text_size(px(11.))
                        .text_color(if jira { jira_blue() } else { content(0.6) })
                        .child(card.badge.clone()),
                )
                .child(
                    div()
                        .id("board-detail-title")
                        .debug_selector(|| "board-detail-title".into())
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(px(15.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(content(0.9))
                        .child(card.title.clone()),
                );
            if let Some(session) = card.session {
                bar = bar.child(
                    controls::button("board-open-chat", "Open chat", false).on_click(
                        cx.listener(move |_, _, _, cx| cx.emit(Event::OpenSession(session))),
                    ),
                );
            }
            if matches!(card.origin, Origin::Local) {
                let edit_id = card.id.clone();
                bar = bar.child(controls::button("board-edit", "Edit", false).on_click(
                    cx.listener(move |this, _, window, cx| this.edit(&edit_id, window, cx)),
                ));
            }
            if jira && !card.detail.url.is_empty() {
                let url = card.detail.url.clone();
                bar = bar.child(
                    controls::link("board-open-jira", "Open in Jira")
                        .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url))),
                );
            }
        }
        let body = self.detail_body(id, cx);
        div()
            .id("board-detail")
            .role(Role::Group)
            .aria_label("Task detail")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(bar)
            .child(body)
            .into_any_element()
    }

    fn edit_view(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let (new, status, error) = match &self.mode {
            Mode::Edit(editor) => (editor.id.is_none(), editor.status, editor.error.clone()),
            _ => return div().into_any_element(),
        };
        let row = |label: &'static str, input: &Entity<Input>, height: f32| {
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .w(px(96.))
                        .flex_shrink_0()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(content(0.65))
                        .child(label),
                )
                .child({
                    let field = controls::field(input).h(px(height)).overflow_hidden();
                    // A tall field starts at its top; the text does not float up.
                    if height > 40. {
                        field.items_start().py_1()
                    } else {
                        field
                    }
                })
        };
        div()
            .id("board-edit-form")
            .role(Role::Group)
            .aria_label(if new { "New task" } else { "Edit task" })
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_4()
            .py_3()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(content(0.9))
                    .child(if new { "New task" } else { "Edit task" }),
            )
            .child(row("Title", &self.title, 30.))
            .child(row("Description", &self.body, 132.))
            .child(row("Assignee", &self.assignee, 30.))
            .child(row("Files", &self.files, 30.))
            .child(row("Depends on", &self.depends, 30.))
            .child(row("Jira issue", &self.jira_input, 30.))
            .child(controls::line(
                "Column",
                Column::ALL.iter().map(|column| {
                    let this_status = match column {
                        Column::Pending => Status::Pending,
                        Column::InProgress => Status::InProgress,
                        Column::InReview => Status::InReview,
                        Column::Blocked => Status::Blocked,
                        Column::Done => Status::Done,
                    };
                    controls::chip(
                        SharedString::from(format!("board-edit-column-{}", column.label())),
                        column.label(),
                        status == this_status,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Mode::Edit(editor) = &mut this.mode {
                            editor.status = this_status;
                        }
                        cx.notify();
                    }))
                    .into_any_element()
                }),
            ))
            .child(controls::hint(
                "A task made here stays on this board. Linking a Jira issue only points at it; Jira is never changed.",
            ))
            .when_some(error, |d, error| d.child(controls::error(error)))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        controls::button("board-edit-cancel", "Cancel", false).on_click(
                            cx.listener(|this, _, window, cx| this.cancel_edit(window, cx)),
                        ),
                    )
                    .child(
                        controls::button("board-edit-save", "Save", false)
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                    ),
            )
            .into_any_element()
    }
}

impl Render for TaskBoard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(handle) = self.refocus.take() {
            window.focus(&handle, cx);
        }
        let content_view = match &self.mode {
            Mode::Board => {
                self.reveal_work();
                if f32::from(self.columns_scroll.bounds().size.width) <= 0. {
                    // Its width is known after the first frame; one more says
                    // what is out of view.
                    cx.on_next_frame(window, |_, _, cx| cx.notify());
                }
                let header = self.header(cx);
                let banner = self.banner(cx);
                let unseen = self.unseen_row(cx);
                let body = self.board_body(cx);
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(header)
                    .children(banner)
                    .children(unseen)
                    .child(body)
                    .into_any_element()
            }
            Mode::Detail(id) => {
                let id = id.clone();
                self.detail_view(&id, cx)
            }
            Mode::Review(run) => match self.reviews.get(run) {
                Some(view) => div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(view.clone())
                    .into_any_element(),
                None => div().into_any_element(),
            },
            Mode::Edit(_) => self.edit_view(cx),
        };
        div()
            .id("task-board")
            .role(Role::Group)
            .aria_label("Task board")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            // The shell binds Escape to DismissMenu, which would close the whole
            // view; the board takes it first so Escape steps back one level.
            .on_action(
                cx.listener(|this, _: &crate::shell::DismissMenu, window, cx| {
                    this.dismiss(window, cx);
                }),
            )
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                let modifiers = event.keystroke.modifiers;
                if modifiers.control || modifiers.alt || modifiers.platform {
                    return;
                }
                if this.on_key(event.keystroke.key.as_str(), window, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(content_view)
    }
}

#[cfg(test)]
#[path = "board_tests.rs"]
mod tests;
