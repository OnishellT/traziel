//! The live grid of one ticket's tests: a tile per test the runner
//! identified, or one clearly labelled group tile when it reports only a
//! total. It shows what [`TestRuns`] holds and nothing else, so a tile is
//! green only when the runner said pass, and nothing moves on a timer.
//!
//! The layout does not change when results arrive: tiles have a fixed size
//! and keep their place, the detail has a reserved slot, and a running tile is
//! drawn as still as any other (a single spinner in the header is the only
//! motion, and reduced motion removes it). State is told by a glyph and a
//! word as well as by colour.
use super::{
    controls,
    test_runs::{Key, TestRuns},
};
use crate::theme::*;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla, Role,
    SharedString, Subscription, Window, canvas, div, prelude::*, px, rgb,
};
use std::{cell::Cell, path::PathBuf, rc::Rc};
use traziel_core::workflow::{
    checks::{Case, CaseState},
    grid::{self, Activity, Counts, Recorded, Row},
};

pub(crate) enum Event {
    /// Show this file (evidence, report) with the system.
    OpenFile(PathBuf),
    /// The review and delivery of this ticket's run: the one place the
    /// delivery report is read.
    OpenReview(String),
}

const TILE: f32 = 26.;
const GAP: f32 = 4.;
/// Room for the selected test's error and evidence, kept whether or not a
/// test is selected so choosing one moves nothing.
const DETAIL_HEIGHT: f32 = 176.;
const EXCERPT_LINES: usize = 10;
/// Pinned failures shown before "and N more".
const PINNED: usize = 4;

pub(crate) struct TestGrid {
    runs: Entity<TestRuns>,
    key: Key,
    focus: FocusHandle,
    /// Where the arrow keys are.
    cursor: Option<(String, String)>,
    /// The test whose error and evidence are open.
    selected: Option<(String, String)>,
    excerpt: Option<Excerpt>,
    /// Width of the tile area as last drawn, to move by lines.
    width: Rc<Cell<f32>>,
    notice: Option<String>,
    /// No test was chosen yet: the detail shows the most important one.
    auto: bool,
    _observe: Subscription,
}
impl EventEmitter<Event> for TestGrid {}
impl Focusable for TestGrid {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// An evidence excerpt read for one test of one attempt.
struct Excerpt {
    check: String,
    name: String,
    attempt: u32,
    text: Option<String>,
    loading: bool,
}

/// How a state looks: a glyph, its word and its colour.
pub(crate) fn look(state: CaseState) -> (&'static str, &'static str, Hsla) {
    let color = match state {
        CaseState::Pass => green(),
        CaseState::Fail => red(),
        CaseState::Running => accent_color(),
        CaseState::Blocked => amber(),
        CaseState::Waiting => content(0.5),
        CaseState::Skipped => content(0.4),
        CaseState::Cancelled => content(0.6),
    };
    let glyph = match state {
        CaseState::Pass => "\u{2713}",
        CaseState::Fail => "\u{2715}",
        CaseState::Running => "\u{25b6}",
        CaseState::Waiting => "\u{25cb}",
        CaseState::Blocked => "\u{2298}",
        CaseState::Skipped => "\u{2013}",
        CaseState::Cancelled => "\u{25a0}",
    };
    (glyph, state.label(), color)
}

fn green() -> Hsla {
    if is_light() {
        rgb(0x15803d).into()
    } else {
        rgb(0x4ade80).into()
    }
}
fn red() -> Hsla {
    if is_light() {
        rgb(0xb91c1c).into()
    } else {
        rgb(0xf87171).into()
    }
}
fn amber() -> Hsla {
    if is_light() {
        rgb(0xb45309).into()
    } else {
        rgb(0xfbbf24).into()
    }
}

fn duration(ms: u64) -> String {
    if ms == 0 {
        "<1 ms".into()
    } else if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.1} s", ms as f64 / 1000.)
    }
}

/// What a row says instead of its plain state when the result it shows is not
/// a complete answer for the version the ticket has now.
pub(crate) fn caveat(row: &Row) -> Option<String> {
    if row.stale {
        return Some("Another version was checked".into());
    }
    if row.interrupted && matches!(row.state, Some(CaseState::Blocked | CaseState::Cancelled)) {
        let passed = row
            .cases
            .iter()
            .filter(|c| c.state == CaseState::Pass)
            .count();
        return Some(format!("{passed} passed \u{b7} run interrupted"));
    }
    None
}

/// The one action of a row that has a caveat, or of any other row.
pub(crate) fn repeat_word(row: &Row) -> &'static str {
    if row.stale {
        "Repeat on current"
    } else if row.interrupted && caveat(row).is_some() {
        "Repeat"
    } else if row.state.is_some() {
        "Run again"
    } else {
        "Run"
    }
}

impl TestGrid {
    pub(crate) fn new(runs: Entity<TestRuns>, key: Key, cx: &mut Context<Self>) -> Self {
        runs.update(cx, |runs, cx| runs.open(&key, cx));
        let observe = cx.observe(&runs, |this, _, cx| {
            this.sync(cx);
            cx.notify();
        });
        Self {
            runs,
            key,
            focus: cx.focus_handle(),
            cursor: None,
            selected: None,
            excerpt: None,
            width: Rc::new(Cell::new(0.)),
            notice: None,
            auto: true,
            _observe: observe,
        }
    }

    fn grid<'a>(&self, cx: &'a App) -> Option<&'a grid::Grid> {
        self.runs.read(cx).get(&self.key)?.grid.as_ref()
    }

    /// Tiles in reading order.
    fn order(&self, cx: &App) -> Vec<(String, String)> {
        self.grid(cx)
            .map(|g| {
                g.tiles()
                    .map(|(row, case)| (row.check.clone(), case.name.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The cursor starts on the first failure, else the first tile, and is
    /// kept while its tile exists.
    fn keep_cursor(&mut self, cx: &App) {
        let Some(grid) = self.grid(cx) else {
            return;
        };
        let exists = |at: &Option<(String, String)>| {
            at.as_ref()
                .is_some_and(|(c, n)| grid.row(c).is_some_and(|r| r.case(n).is_some()))
        };
        let first = grid
            .tiles()
            .find(|(_, c)| matches!(c.state, CaseState::Fail | CaseState::Blocked))
            .or_else(|| grid.tiles().next())
            .map(|(r, c)| (r.check.clone(), c.name.clone()));
        if !exists(&self.cursor) {
            self.cursor = first;
        }
        if !exists(&self.selected) {
            self.selected = None;
            self.excerpt = None;
        }
    }

    /// After the grid changed: keep the cursor and selection on tiles that
    /// still exist, open the first mandatory failure, and read evidence for
    /// the selected test once its result is final.
    fn sync(&mut self, cx: &mut Context<Self>) {
        self.keep_cursor(cx);
        if self.auto {
            // Until the user chooses, the detail follows the most important
            // test: a mandatory failure, else any failure, else the first.
            let pick = self.grid(cx).and_then(|g| {
                g.mandatory_failures()
                    .first()
                    .map(|&(r, c)| (r, c))
                    .or_else(|| {
                        g.tiles()
                            .find(|(_, c)| matches!(c.state, CaseState::Fail | CaseState::Blocked))
                    })
                    .or_else(|| g.tiles().next())
                    .map(|(r, c)| (r.check.clone(), c.name.clone()))
            });
            if pick.is_some() && pick != self.selected {
                self.cursor = pick.clone();
                self.selected = pick;
                self.excerpt = None;
            }
        }
        if self.selected.is_some() {
            self.read_excerpt(cx);
        }
    }

    // ----- acting ------------------------------------------------------------

    fn select(&mut self, at: (String, String), cx: &mut Context<Self>) {
        self.cursor = Some(at.clone());
        self.selected = Some(at);
        self.auto = false;
        self.notice = None;
        self.read_excerpt(cx);
        cx.notify();
    }

    /// Reads the evidence lines about the selected test off the UI thread.
    fn read_excerpt(&mut self, cx: &mut Context<Self>) {
        let Some((check, name)) = self.selected.clone() else {
            return;
        };
        let Some((attempt, evidence)) = self.grid(cx).and_then(|g| {
            let row = g.row(&check)?;
            let case = row.case(&name)?;
            // The log of a run in flight is not an answer yet.
            if !case.state.is_final() || row.activity != Activity::Idle {
                return None;
            }
            Some((
                row.attempt,
                case.evidence.clone().or_else(|| row.evidence.clone())?,
            ))
        }) else {
            self.excerpt = None;
            return;
        };
        if self
            .excerpt
            .as_ref()
            .is_some_and(|e| e.check == check && e.name == name && e.attempt == attempt)
        {
            return;
        }
        self.excerpt = Some(Excerpt {
            check: check.clone(),
            name: name.clone(),
            attempt,
            text: None,
            loading: true,
        });
        let read = cx.background_executor().spawn({
            let name = name.clone();
            async move { grid::excerpt(&evidence, &name, EXCERPT_LINES) }
        });
        cx.spawn(async move |this, cx| {
            let text = read.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(e) = this
                    .excerpt
                    .as_mut()
                    .filter(|e| e.check == check && e.name == name && e.attempt == attempt)
                {
                    e.text = text;
                    e.loading = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn repeat_selected(&mut self, cx: &mut Context<Self>) {
        let Some((check, name)) = self.selected.clone() else {
            return;
        };
        let key = self.key.clone();
        self.runs
            .update(cx, |runs, cx| runs.repeat(&key, &check, &name, cx));
        // The old failure text would describe a run that is being replaced.
        self.excerpt = None;
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        let key = self.key.clone();
        self.runs.update(cx, |runs, cx| runs.cancel(&key, cx));
    }

    fn run_all(&mut self, force: bool, cx: &mut Context<Self>) {
        let key = self.key.clone();
        self.notice = None;
        self.runs
            .update(cx, |runs, cx| runs.run_all(&key, force, cx));
    }

    fn run_check(&mut self, check: &str, cx: &mut Context<Self>) {
        let key = self.key.clone();
        let check = check.to_owned();
        self.notice = None;
        self.runs
            .update(cx, |runs, cx| runs.run_check(&key, &check, true, cx));
    }

    // ----- keyboard --------------------------------------------------------------

    fn columns(&self) -> usize {
        (((self.width.get() + GAP) / (TILE + GAP)).floor() as usize).max(1)
    }

    /// Moves the cursor: left/right by one tile, up/down by one line.
    fn step(&mut self, dx: i32, dy: i32, cx: &mut Context<Self>) {
        let Some(grid) = self.grid(cx) else {
            return;
        };
        let cols = self.columns() as i32;
        // (row index, index in row) of the cursor.
        let at = self.cursor.as_ref().and_then(|(c, n)| {
            let ri = grid.rows.iter().position(|r| &r.check == c)?;
            let ci = grid.rows[ri].cases.iter().position(|k| &k.name == n)?;
            Some((ri, ci))
        });
        let Some((ri, ci)) = at else {
            self.keep_cursor(cx);
            cx.notify();
            return;
        };
        let nonempty: Vec<usize> = (0..grid.rows.len())
            .filter(|i| !grid.rows[*i].cases.is_empty())
            .collect();
        let pos = nonempty.iter().position(|i| *i == ri).unwrap_or(0);
        let (mut nr, mut nc) = (ri, ci as i32);
        if dx != 0 {
            nc += dx;
            if nc < 0 {
                if pos == 0 {
                    nc = 0;
                } else {
                    nr = nonempty[pos - 1];
                    nc = grid.rows[nr].cases.len() as i32 - 1;
                }
            } else if nc >= grid.rows[ri].cases.len() as i32 {
                if pos + 1 >= nonempty.len() {
                    nc = grid.rows[ri].cases.len() as i32 - 1;
                } else {
                    nr = nonempty[pos + 1];
                    nc = 0;
                }
            }
        }
        if dy != 0 {
            let column = ci as i32 % cols;
            let candidate = nc + dy * cols;
            if (0..grid.rows[ri].cases.len() as i32).contains(&candidate) {
                nc = candidate;
            } else if dy < 0 && pos > 0 {
                nr = nonempty[pos - 1];
                let len = grid.rows[nr].cases.len() as i32;
                nc = (((len - 1) / cols) * cols + column).min(len - 1);
            } else if dy > 0 && pos + 1 < nonempty.len() {
                nr = nonempty[pos + 1];
                nc = column.min(grid.rows[nr].cases.len() as i32 - 1);
            }
        }
        let target = (
            grid.rows[nr].check.clone(),
            grid.rows[nr].cases[nc.max(0) as usize].name.clone(),
        );
        if self.cursor.as_ref() != Some(&target) {
            self.cursor = Some(target);
            cx.notify();
        }
    }

    fn on_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        match key {
            "left" => self.step(-1, 0, cx),
            "right" => self.step(1, 0, cx),
            "up" => self.step(0, -1, cx),
            "down" => self.step(0, 1, cx),
            "home" | "end" => {
                let order = self.order(cx);
                let at = if key == "home" {
                    order.first()
                } else {
                    order.last()
                };
                if let Some(at) = at.cloned() {
                    self.cursor = Some(at);
                    cx.notify();
                }
            }
            "enter" | "space" => {
                if let Some(at) = self.cursor.clone() {
                    self.select(at, cx);
                }
            }
            "r" => self.repeat_selected(cx),
            "c" => self.cancel(cx),
            _ => return false,
        }
        true
    }

    // ----- drawing ---------------------------------------------------------------

    fn tile(&self, row: &Row, case: &Case, cx: &mut Context<Self>) -> gpui::AnyElement {
        let at = (row.check.clone(), case.name.clone());
        let cursor = self.cursor.as_ref() == Some(&at);
        let selected = self.selected.as_ref() == Some(&at);
        let (glyph, word, color) = look(case.state);
        let label = if case.group {
            format!("Group {}: {word}", case.label)
        } else {
            format!("{}: {word}", case.name)
        };
        let mut tile = div()
            .id(SharedString::from(format!(
                "tile-{}-{}",
                row.check, case.name
            )))
            .debug_selector({
                let at = at.clone();
                move || format!("tile:{}:{}", at.0, at.1)
            })
            .role(Role::Button)
            .aria_label(if case.reused {
                format!("{label}, reused")
            } else {
                label.clone()
            })
            .aria_selected(selected)
            .relative()
            .flex_shrink_0()
            .h(px(TILE))
            .rounded_md()
            .border_1()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_size(px(12.))
            .bg(color.opacity(if case.state == CaseState::Pass {
                0.2
            } else {
                0.12
            }))
            .text_color(color)
            .border_color(if cursor || selected {
                accent_color()
            } else {
                color.opacity(0.5)
            })
            .when(selected, |d| d.bg(accent_color().opacity(0.18)))
            // Its check is waiting for a new run: what shows is the last one.
            .when(row.activity == Activity::Queued, |d| d.opacity(0.55))
            .hover(|s| s.border_color(content(0.7)))
            .on_click({
                let at = at.clone();
                cx.listener(move |this, _, window, cx| {
                    window.focus(&this.focus, cx);
                    this.select(at.clone(), cx)
                })
            })
            .tooltip({
                let text: SharedString = if case.group {
                    case.label.clone().into()
                } else {
                    format!("{} \u{b7} {word}", case.name).into()
                };
                move |_, cx| cx.new(|_| Tip(text.clone())).into()
            });
        if case.group {
            // A group stands for a whole command: it says so, in words.
            tile = tile
                .px(px(8.))
                .gap_1()
                .min_w(px(TILE))
                .max_w_full()
                .child(div().flex_shrink_0().child(glyph))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.5))
                        .child(case.label.clone()),
                );
        } else {
            tile = tile.w(px(TILE)).child(glyph);
        }
        if case.reused {
            tile = tile.child(
                div()
                    .absolute()
                    .right(px(1.))
                    .bottom(px(-1.))
                    .text_size(px(8.))
                    .text_color(content(0.75))
                    .child("\u{21ba}"),
            );
        }
        tile.into_any_element()
    }

    fn header(
        &mut self,
        counts: Counts,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let reduced = cx.reduce_motion();
        let mut stats: Vec<gpui::AnyElement> = Vec::new();
        let stat = |text: String, color: Hsla, selector: &'static str| {
            div()
                .debug_selector(move || selector.into())
                .flex_shrink_0()
                .text_color(color)
                .child(text)
                .into_any_element()
        };
        stats.push(stat(
            format!("{}/{} done", counts.finished, counts.total),
            content(0.75),
            "grid-progress",
        ));
        if counts.reused > 0 {
            stats.push(stat(
                format!("\u{21ba} {} reused", counts.reused),
                content(0.6),
                "grid-reused",
            ));
        }
        if counts.fail > 0 {
            stats.push(stat(
                format!("\u{2715} {} failed", counts.fail),
                red(),
                "grid-failed",
            ));
        }
        if counts.blocked > 0 {
            stats.push(stat(
                format!("\u{2298} {} blocked", counts.blocked),
                amber(),
                "grid-blocked",
            ));
        }
        if counts.cancelled > 0 {
            stats.push(stat(
                format!("\u{25a0} {} cancelled", counts.cancelled),
                content(0.6),
                "grid-cancelled",
            ));
        }
        if counts.skipped > 0 {
            stats.push(stat(
                format!("\u{2013} {} skipped", counts.skipped),
                content(0.5),
                "grid-skipped",
            ));
        }
        let running = busy;
        div()
            .id("test-grid-header")
            .debug_selector(|| "test-grid-header".into())
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_3()
            .gap_y_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(content(0.9))
                            .child("Tests"),
                    )
                    .child(
                        // The one animated thing, and only while a command
                        // really runs; reduced motion shows a still mark.
                        div()
                            .size(px(14.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(running && !reduced, |d| {
                                d.debug_selector(|| "test-grid-spinner".into()).child(
                                    crate::session_mark::spinner(
                                        "test-grid-spinner",
                                        crate::pulse::Rate::Half,
                                    ),
                                )
                            })
                            .when(running && reduced, |d| {
                                d.debug_selector(|| "test-grid-running-still".into())
                                    .text_size(px(11.))
                                    .text_color(accent_color())
                                    .child("\u{25b6}")
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x_3()
                    .text_size(px(12.))
                    .children(stats),
            )
    }

    fn detail(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        if self.selected.is_none() {
            let ran = self
                .grid(cx)
                .is_some_and(|g| g.rows.iter().any(|r| !r.cases.is_empty()));
            return div()
                .debug_selector(|| "test-grid-hint".into())
                .text_size(px(12.))
                .text_color(content(0.4))
                .child(if ran {
                    "Select a result to see its error and evidence. Arrows move, Enter opens, R repeats."
                } else {
                    "Run the tests to see each one here with its error and evidence."
                })
                .into_any_element();
        }
        let slot = div()
            .id("test-grid-detail")
            .debug_selector(|| "test-grid-detail".into())
            .role(Role::Group)
            .aria_label("Test detail")
            .h(px(DETAIL_HEIGHT))
            .flex_shrink_0()
            .rounded_md()
            .border_1()
            .border_color(content(0.08))
            .px_3()
            .py_2()
            .flex()
            .flex_col()
            .gap_1()
            .text_size(px(12.));
        let Some((check, name)) = self.selected.clone() else {
            return slot.into_any_element();
        };
        let Some((row, case)) = self
            .grid(cx)
            .and_then(|g| g.row(&check).map(|r| (r.clone(), r.case(&name).cloned())))
            .and_then(|(r, c)| Some((r, c?)))
        else {
            return slot.into_any_element();
        };
        let (glyph, word, color) = look(case.state);
        let busy = self.runs.read(cx).get(&self.key).is_some_and(|t| t.busy());
        let title = if case.group {
            case.label.clone()
        } else {
            case.name.clone()
        };
        let mut head = div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().flex_shrink_0().text_color(color).child(glyph))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_size(px(12.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(content(0.9))
                    .child(title),
            )
            .child(div().flex_shrink_0().text_color(color).child(word));
        if let Some(ms) = case.duration_ms {
            head = head.child(
                div()
                    .flex_shrink_0()
                    .text_color(content(0.45))
                    .child(duration(ms)),
            );
        }
        let evidence = case.evidence.clone().or_else(|| row.evidence.clone());
        let path_text = evidence.as_ref().map(|p| p.display().to_string());
        // The title and the actions stay put; what is long scrolls below them.
        let mut actions = div().flex().flex_wrap().gap_2();
        if let Some(path) = evidence.clone() {
            actions = actions.child(
                controls::button("test-grid-open-evidence", "Open evidence", false).on_click(
                    cx.listener(move |_, _, _, cx| cx.emit(Event::OpenFile(path.clone()))),
                ),
            );
        }
        actions = actions.child(
            controls::button(
                "test-grid-repeat",
                if case.group { "Repeat group" } else { "Repeat" },
                false,
            )
            .when(busy, |d| d.opacity(0.4))
            .on_click(cx.listener(|this, _, _, cx| this.repeat_selected(cx))),
        );
        let mut body = div()
            .id("test-grid-detail-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        if case.reused {
            body = body.child(
                div()
                    .debug_selector(|| "test-grid-reused-note".into())
                    .text_color(content(0.6))
                    .child(match row.reused_from.as_deref() {
                        Some(from) => format!(
                            "\u{21ba} Reused from ticket {from}: nothing it depends on changed since it passed there, so it did not run again for this ticket."
                        ),
                        None => "\u{21ba} Reused: nothing it depends on changed since it passed, so it did not run again."
                            .to_string(),
                    }),
            );
        }
        if let Some(note) = row.note.as_ref().filter(|_| case.group) {
            body = body.child(div().text_color(content(0.55)).child(note.clone()));
        }
        let failure = case.failure.clone().filter(|f| !f.trim().is_empty());
        match (&failure, case.state) {
            (Some(text), _) => {
                body = body.child(
                    div()
                        .debug_selector(|| "test-grid-error".into())
                        .font_family(crate::fonts::mono())
                        .text_size(px(11.5))
                        .line_height(px(16.))
                        .text_color(match case.state {
                            CaseState::Fail => red(),
                            CaseState::Blocked => amber(),
                            _ => content(0.7),
                        })
                        .child(grid::failure_lines(text, 8).join("\n")),
                )
            }
            (None, CaseState::Fail | CaseState::Blocked) => {
                body = body.child(
                    div()
                        .text_color(content(0.55))
                        .child("The runner gave no error text; see the evidence."),
                )
            }
            _ => {}
        }
        if evidence.is_some() {
            let excerpt = self
                .excerpt
                .as_ref()
                .filter(|e| e.check == check && e.name == name);
            body = body.child(
                div()
                    .debug_selector(|| "test-grid-excerpt".into())
                    .font_family(crate::fonts::mono())
                    .text_size(px(11.))
                    .line_height(px(15.))
                    .text_color(content(0.6))
                    .child(match excerpt {
                        Some(e) if e.loading => "Reading the evidence\u{2026}".to_owned(),
                        Some(e) => e
                            .text
                            .clone()
                            .unwrap_or_else(|| "The evidence file could not be read.".into()),
                        None => String::new(),
                    }),
            );
        }
        let path_line = path_text.map(|path| {
            div()
                .debug_selector(|| "test-grid-evidence-path".into())
                .min_w_0()
                .truncate()
                .text_size(px(11.))
                .text_color(content(0.5))
                .child(format!("Evidence: {path}"))
        });
        slot.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .flex_shrink_0()
                .child(head)
                .child(actions)
                .children(path_line),
        )
        .child(body)
        .into_any_element()
    }

    fn check_row(&mut self, row: &Row, busy: bool, cx: &mut Context<Self>) -> gpui::AnyElement {
        let status: (String, Hsla) = match (row.activity, row.state) {
            (Activity::Running, _) => ("Running".into(), accent_color()),
            (Activity::Queued, _) => ("Waiting for its turn".into(), content(0.55)),
            (_, _) if caveat(row).is_some() => (caveat(row).unwrap_or_default(), amber()),
            (_, None) if !row.configured => ("No command in the project settings".into(), amber()),
            (_, None) => ("Not run yet".into(), content(0.5)),
            (_, Some(state)) => {
                let (glyph, word, color) = look(state);
                let scope = match &row.scope {
                    Some(traziel_core::workflow::checks::Scope::Case(n)) => {
                        format!(" \u{b7} repeat of {n}")
                    }
                    Some(traziel_core::workflow::checks::Scope::Group(_)) => {
                        " \u{b7} whole group again".into()
                    }
                    _ => String::new(),
                };
                // The state alone is not the whole answer when the process or
                // the completeness is the reason ("Blocked \u{b7} stopped at the
                // time limit", "Blocked \u{b7} 0 executed").
                let why = row
                    .detail
                    .as_ref()
                    .map_or(String::new(), |d| format!(" \u{b7} {d}"));
                (
                    format!(
                        "{glyph} {word}{}{why} \u{b7} attempt {}{scope}",
                        match (row.reused, row.reused_from.as_deref()) {
                            (false, _) => String::new(),
                            (true, Some(from)) => format!(" (reused from {from})"),
                            (true, None) => " (reused)".into(),
                        },
                        row.attempt
                    ),
                    color,
                )
            }
        };
        let check = row.check.clone();
        let tiles: Vec<gpui::AnyElement> =
            row.cases.iter().map(|c| self.tile(row, c, cx)).collect();
        let mut head = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_2()
            .gap_y_1()
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(content(0.85))
                    .child(row.check.clone()),
            )
            .child(
                div()
                    .px(px(6.))
                    .rounded_sm()
                    .bg(content(0.07))
                    .text_size(px(10.5))
                    .text_color(if row.mandatory {
                        content(0.7)
                    } else {
                        content(0.45)
                    })
                    .child(if row.mandatory {
                        "Mandatory"
                    } else {
                        "Optional"
                    }),
            )
            .child(
                div()
                    .debug_selector({
                        let id = row.check.clone();
                        move || format!("check-status:{id}")
                    })
                    .text_size(px(12.))
                    .text_color(status.1)
                    .child(status.0),
            );
        if row.configured && !busy {
            head = head.child(
                controls::link(
                    SharedString::from(format!("run-check-{}", row.check)),
                    repeat_word(row),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.run_check(&check, cx))),
            );
        }
        let mut out = div()
            .id(SharedString::from(format!("check-{}", row.check)))
            .debug_selector({
                let id = row.check.clone();
                move || format!("check:{id}")
            })
            .flex()
            .flex_col()
            .gap_1()
            .child(head)
            .child(div().flex().flex_wrap().gap(px(GAP)).children(tiles));
        // Why a run could not complete and where its log is, one line.
        if row.interrupted && caveat(row).is_some() && !row.stale {
            let log = row.evidence.clone();
            out = out.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_2()
                    .text_size(px(11.5))
                    .line_height(px(16.))
                    .text_color(content(0.55))
                    .child(format!(
                        "Reason: {}.",
                        row.detail
                            .clone()
                            .unwrap_or_else(|| "it did not finish".into())
                    ))
                    .when_some(log, |d, path| {
                        d.child(
                            controls::link(
                                SharedString::from(format!("open-log-{}", row.check)),
                                "Open log",
                            )
                            .on_click(cx.listener(
                                move |_, _, _, cx| cx.emit(Event::OpenFile(path.clone())),
                            )),
                        )
                    }),
            );
        }
        if row.stale {
            out = out.child(
                div()
                    .text_size(px(11.5))
                    .line_height(px(16.))
                    .text_color(content(0.55))
                    .child("This result belongs to an earlier version; it does not count for this one."),
            );
        }
        if let Some(note) = row.note.as_ref().filter(|n| !n.is_empty()) {
            out = out.child(
                div()
                    .text_size(px(11.5))
                    .line_height(px(16.))
                    .text_color(content(0.5))
                    .child(note.clone()),
            );
        }
        out.into_any_element()
    }
}

#[cfg(test)]
impl TestGrid {
    pub(crate) fn excerpt_text(&self) -> Option<String> {
        self.excerpt.as_ref().and_then(|e| e.text.clone())
    }
    pub(crate) fn selected_name(&self) -> Option<String> {
        self.selected.as_ref().map(|(_, n)| n.clone())
    }
    pub(crate) fn cursor_name(&self) -> Option<String> {
        self.cursor.as_ref().map(|(_, n)| n.clone())
    }
    pub(crate) fn repeat_label(&self, cx: &App) -> Option<&'static str> {
        let (check, name) = self.selected.as_ref()?;
        let case = self.grid(cx)?.row(check)?.case(name)?;
        Some(if case.group { "Repeat group" } else { "Repeat" })
    }
}

pub(super) struct Tip(pub(super) SharedString);
impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(content(0.12))
            .border_1()
            .border_color(content(0.12))
            .text_size(px(11.5))
            .text_color(content(0.9))
            .child(self.0.clone())
    }
}

impl Render for TestGrid {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let runs = self.runs.read(cx);
        let ticket = runs.get(&self.key);
        let busy = ticket.is_some_and(|t| t.busy());
        let running = runs.running(&self.key);
        let cancelled = ticket.is_some_and(|t| t.cancelled);
        let loading = ticket.is_none_or(|t| t.loading && t.grid.is_none());
        let error = ticket.and_then(|t| t.error.clone());
        let mut recorded: Vec<(String, Recorded)> = ticket
            .map(|t| {
                t.recorded
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            })
            .unwrap_or_default();
        recorded.sort_by(|a, b| a.0.cmp(&b.0));
        let Some(grid) = ticket.and_then(|t| t.grid.clone()) else {
            return div()
                .id("test-grid")
                .debug_selector(|| "test-grid".into())
                .text_size(px(12.))
                .text_color(content(0.5))
                .child(match error {
                    Some(error) => format!("Tests could not be read: {error}"),
                    None if loading => "Reading the tests\u{2026}".to_owned(),
                    None => "No tests.".to_owned(),
                })
                .into_any_element();
        };
        let counts = grid.counts();
        let any_command = grid.rows.iter().any(|r| r.configured);
        let mut header = self.header(counts, running, cx);
        let mut controls_row = div().flex().flex_wrap().items_center().gap_2();
        if busy {
            controls_row = controls_row.child(
                controls::button("test-grid-cancel", "Cancel", true)
                    .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
            );
        } else if any_command {
            controls_row = controls_row.child(
                controls::button(
                    "test-grid-run",
                    if counts.total == 0 {
                        "Run tests"
                    } else {
                        "Run all"
                    },
                    false,
                )
                .on_click(cx.listener(|this, _, _, cx| this.run_all(false, cx))),
            );
        }
        controls_row = controls_row.child(
            controls::link("test-grid-report", "Review and delivery").on_click(cx.listener(
                |this, _, _, cx| {
                    let run = this.key.0.clone();
                    cx.emit(Event::OpenReview(run));
                },
            )),
        );
        header = header.child(div().flex_1()).child(controls_row);

        // What mandatory work is not green stays in view above the tiles.
        let failures = grid.mandatory_failures();
        let mut pinned = div()
            .id("test-grid-pinned")
            .debug_selector(|| "test-grid-pinned".into())
            .flex()
            .flex_col()
            .gap(px(2.));
        for (row, case) in failures.iter().take(PINNED) {
            let (glyph, word, color) = look(case.state);
            let at = (row.check.clone(), case.name.clone());
            pinned = pinned.child(
                div()
                    .id(SharedString::from(format!(
                        "pin-{}-{}",
                        row.check, case.name
                    )))
                    .debug_selector({
                        let at = at.clone();
                        move || format!("pin:{}:{}", at.0, at.1)
                    })
                    .role(Role::Button)
                    .aria_label(format!("Mandatory {}: {} {word}", row.check, case.name))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py(px(3.))
                    .rounded_md()
                    .bg(color.opacity(0.1))
                    .text_size(px(12.))
                    .hover(|s| s.bg(color.opacity(0.18)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.focus(&this.focus, cx);
                        this.select(at.clone(), cx)
                    }))
                    .child(div().flex_shrink_0().text_color(color).child(glyph))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(color)
                            .child(format!("Mandatory {word}")),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_color(content(0.8))
                            .child(format!(
                                "{} \u{b7} {}{}",
                                row.check,
                                if case.group { &case.label } else { &case.name },
                                case.failure
                                    .as_deref()
                                    .map(grid::headline)
                                    .filter(|l| !l.is_empty())
                                    .map(|l| format!(" \u{2014} {l}"))
                                    .unwrap_or_default()
                            )),
                    ),
            );
        }
        if failures.len() > PINNED {
            pinned = pinned.child(
                div()
                    .px_2()
                    .text_size(px(11.5))
                    .text_color(content(0.55))
                    .child(format!("and {} more", failures.len() - PINNED)),
            );
        }
        let not_run = grid.mandatory_not_run();

        let rows: Vec<gpui::AnyElement> = grid
            .rows
            .iter()
            .map(|row| self.check_row(row, busy, cx))
            .collect();

        let mut notes: Vec<gpui::AnyElement> = Vec::new();
        let note = |text: String, color: Hsla| {
            div()
                .text_size(px(11.5))
                .line_height(px(16.))
                .text_color(color)
                .child(text)
                .into_any_element()
        };
        if cancelled && !busy {
            notes.push(note(
                "Cancelled: the command was stopped and the checks after it did not start.".into(),
                content(0.6),
            ));
        }
        if !not_run.is_empty() && !busy {
            notes.push(note(
                format!(
                    "Mandatory and not run yet: {}.",
                    not_run
                        .iter()
                        .map(|r| r.check.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                amber(),
            ));
        }
        if recorded.iter().any(|(_, r)| *r == Recorded::NotSubmitted) {
            notes.push(note(
                "Results are kept for this run. The ticket has no version handed in for checking yet, so the workflow has not recorded them."
                    .into(),
                content(0.5),
            ));
        }
        for (check, r) in &recorded {
            match r {
                Recorded::Failed(error) => notes.push(note(
                    format!("{check}: the workflow could not record this result: {error}"),
                    red(),
                )),
                Recorded::OtherVersion(why) => notes.push(note(
                    format!(
                        "{check}: another version was checked ({why}). The result is kept in the history and was not applied to the ticket as it is now."
                    ),
                    amber(),
                )),
                Recorded::Reopened(_) => notes.push(note(
                    format!(
                        "{check}: this result contradicts what closed the ticket. It is open again and what depended on it must be verified again."
                    ),
                    red(),
                )),
                _ => {}
            }
        }
        if let Some(notice) = &self.notice {
            notes.push(note(notice.clone(), red()));
        }
        let width = self.width.clone();
        let detail = self.detail(cx);
        div()
            .id("test-grid")
            .debug_selector(|| "test-grid".into())
            .role(Role::Group)
            .aria_label("Tests")
            .track_focus(&self.focus)
            .focus_visible(|s| s.border_color(accent_color()))
            .relative()
            .flex()
            .flex_col()
            .gap_2()
            .rounded_md()
            .border_1()
            .border_color(content(0.08))
            .p_3()
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                let m = event.keystroke.modifiers;
                if m.control || m.alt || m.platform {
                    return;
                }
                if this.on_key(event.keystroke.key.as_str(), cx) {
                    cx.stop_propagation();
                }
            }))
            .child(header)
            .when(!failures.is_empty(), |d| d.child(pinned))
            .children(notes)
            .child(detail)
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        // Measures the tile area to move the cursor by lines.
                        canvas(
                            move |bounds, _, _| width.set(f32::from(bounds.size.width)),
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                    .children(rows),
            )
            .into_any_element()
    }
}
