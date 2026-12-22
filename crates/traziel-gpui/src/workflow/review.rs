//! Review and delivery of one run: which requirements are covered, what is
//! missing, who verified each change, what each formal rule claims and what
//! its verifier said, the documents, the findings, and the close.
//!
//! Everything shown is read from stored data by `traziel_core::workflow::
//! delivery` (off the UI thread) and every action goes through the core's
//! gates: closing a ticket or the run with a mandatory check pending, an
//! approval for an older version, a requirement without a passing check or a
//! formal rule that is not proved fails there, and the reasons are shown
//! here. Closing never authorizes publishing; each publishing action is its
//! own button, for the user, once the run is closed.
//!
//! The layout does not move when data arrives: sections keep their place,
//! only what the user opens changes the height, and nothing here animates.
use super::{
    controls, metrics_text,
    test_runs::{Finished, HELD, Key, TestRuns},
};
use crate::{
    input::Input,
    runtime::{Database, locked},
    theme::*,
};
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla, Role,
    ScrollHandle, SharedString, Subscription, Window, div, prelude::*, px, rgb,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::Duration,
};
use traziel_core::workflow::{
    attention::Kind,
    audit, commands,
    delivery::{self, Change, FormalRow, PUBLISH_ACTIONS, Requirement, Review},
    engine::CoverState,
    flow, formal,
    pipeline::{self, Rerun},
    proof::{Missing, Proof},
    standing::{Act, Block, Stage},
    ticket::Outcome,
};

pub(crate) enum Event {
    /// Back to where the review was opened from.
    Back,
    /// Show this file with the system.
    OpenFile(PathBuf),
    /// The ticket's live tests.
    OpenTests(Key),
    /// A ticket was closed or the integration verified: the next step of the
    /// run (the Librarian) may be due.
    Changed(String),
    /// Another independent review of the whole result.
    ReviewAgain(String),
    /// The chat a verdict was given in.
    OpenSession(i64),
}

/// How a line reads: by colour and by its word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tone {
    Good,
    Warn,
    Bad,
    Quiet,
}
impl Tone {
    fn color(self) -> Hsla {
        match self {
            Self::Good => green(),
            Self::Warn => amber(),
            Self::Bad => red(),
            Self::Quiet => content(0.55),
        }
    }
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

/// Lines of a block shown before "and N more".
const SHOWN: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Section {
    Requirements,
    Changes,
    Formal,
    Docs,
    Findings,
    Report,
    Publication,
    Metrics,
}

/// What the last action said, kept until the next one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Notice {
    pub tone: Tone,
    pub text: String,
}

/// What an action did, for the notice and for the checks to run next.
struct Done {
    tone: Tone,
    text: String,
    rerun: Vec<Rerun>,
}
impl Done {
    fn ok(text: impl Into<String>) -> Self {
        Self {
            tone: Tone::Good,
            text: text.into(),
            rerun: Vec::new(),
        }
    }
}

pub(crate) struct ReviewPanel {
    store: Database,
    runs: Entity<TestRuns>,
    project: String,
    run: String,
    data_dir: PathBuf,
    review: Option<Review>,
    report: Option<String>,
    error: Option<String>,
    loading: bool,
    generation: u64,
    busy: Option<&'static str>,
    notice: Option<Notice>,
    open: BTreeSet<Section>,
    rows_open: BTreeSet<String>,
    /// Blocks whose every line is shown, by title.
    blocks_open: BTreeSet<String>,
    /// The command to allow for each check without one, by check id.
    commands: BTreeMap<String, Entity<Input>>,
    /// Imported and not continued in this app.
    held: bool,
    reason: Entity<Input>,
    /// Why the user accepts, or not, what the reviewer could not settle.
    verdict: Entity<Input>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}
impl EventEmitter<Event> for ReviewPanel {}
impl Focusable for ReviewPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn now() -> u64 {
    traziel_core::time::now_ms()
}

impl ReviewPanel {
    pub(crate) fn new(
        store: Database,
        project: String,
        run: String,
        cx: &mut Context<Self>,
    ) -> Self {
        let runs = TestRuns::shared(&store, cx);
        let data_dir = locked(&store)
            .ok()
            .and_then(|s| s.data_dir().map(Path::to_path_buf))
            .unwrap_or_else(|| std::env::temp_dir().join("traziel-workflow"));
        let reason =
            cx.new(|cx| Input::field("Why skip the documents", "Why skip them", content(0.35), cx));
        let verdict =
            cx.new(|cx| Input::field("Reason for your decision", "Your reason", content(0.35), cx));
        // A ticket's checks ended or a result was recorded: read again.
        let ended = cx.subscribe(&runs, |this, _, done: &Finished, cx| {
            if done.0.0 == this.run {
                // "Running" is no longer true: say it ended, the rows hold the result.
                if this.notice.as_ref().is_some_and(|n| n.tone == Tone::Quiet) {
                    this.notice = Some(Notice {
                        tone: Tone::Quiet,
                        text: format!(
                            "The checks of {} ended; the results are recorded.",
                            done.0.1
                        ),
                    });
                }
                this.reload(cx);
            }
        });
        let mut panel = Self {
            store,
            runs,
            project,
            run,
            data_dir,
            review: None,
            report: None,
            error: None,
            loading: true,
            generation: 0,
            busy: None,
            notice: None,
            open: BTreeSet::new(),
            rows_open: BTreeSet::new(),
            blocks_open: BTreeSet::new(),
            commands: BTreeMap::new(),
            held: false,
            reason,
            verdict,
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            _subscriptions: vec![ended],
        };
        panel.reload(cx);
        panel
    }

    /// How many times the run was read (tests).
    #[cfg(test)]
    pub(crate) fn reads(&self) -> u64 {
        self.generation
    }
    #[cfg(test)]
    pub(crate) fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }
    #[cfg(test)]
    pub(crate) fn report(&self) -> Option<&str> {
        self.report.as_deref()
    }

    // ----- reading -----------------------------------------------------------

    /// Reads the run again from what is stored (off the UI thread). A newer
    /// read replaces an older one that is still on its way.
    pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        self.loading = true;
        let (store, run, data) = (self.store.clone(), self.run.clone(), self.data_dir.clone());
        let work = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            let review = delivery::load(&store, &data, &run)?;
            let report = delivery::report_of(&store, &data, &run, &review).ok();
            Ok::<_, String>((review, report, flow::held(&store, &run)?))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.loading = false;
                match result {
                    Ok((review, report, held)) => {
                        this.error = None;
                        this.held = held;
                        this.offer_commands(&review.missing, cx);
                        this.review = Some(review);
                        this.report = report;
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// One field per check without a command, holding what the project offers.
    /// What the user already typed stays.
    fn offer_commands(&mut self, missing: &[Missing], cx: &mut Context<Self>) {
        self.commands
            .retain(|id, _| missing.iter().any(|m| &m.check == id));
        for m in missing {
            if self.commands.contains_key(&m.check) {
                continue;
            }
            let input = cx.new(|cx| {
                let mut input = Input::field(
                    format!("Command for {}", m.check),
                    "Command that proves it",
                    content(0.35),
                    cx,
                );
                if let Some(p) = &m.proposal {
                    input.set_text(p.command.clone(), cx);
                }
                input
            });
            self.commands.insert(m.check.clone(), input);
        }
    }

    // ----- acting --------------------------------------------------------------

    /// Runs `work` on the store off the UI thread. Its error (the core's own
    /// words) becomes the notice; its checks to run again start; the run is
    /// read once more either way.
    fn act(
        &mut self,
        busy: &'static str,
        work: impl FnOnce(
            &traziel_core::store::Store,
            &traziel_core::workflow::settings::Resolved,
            &Path,
            &str,
        ) -> Result<Done, String>
        + Send
        + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(busy);
        let (store, run, project, data) = (
            self.store.clone(),
            self.run.clone(),
            self.project.clone(),
            self.data_dir.clone(),
        );
        let task = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            if flow::held(&store, &run)? {
                return Err(HELD.to_owned());
            }
            let resolved = flow::resolved(&store, Path::new(&project))?;
            work(&store, &resolved, &data, &run)
        });
        self.finish(task, cx);
    }

    /// Says what a running action did and reads the run again.
    fn finish(&mut self, task: gpui::Task<Result<Done, String>>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = None;
                match result {
                    Ok(done) => {
                        this.notice = Some(Notice {
                            tone: done.tone,
                            text: done.text,
                        });
                        // What was recorded may make the next step due.
                        cx.emit(Event::Changed(this.run.clone()));
                        let runs = this.runs.clone();
                        for rerun in done.rerun {
                            let key = (this.run.clone(), rerun.ticket);
                            runs.update(cx, |runs, cx| runs.auto_run(&key, rerun.force, cx));
                        }
                    }
                    Err(error) => {
                        this.notice = Some(Notice {
                            tone: Tone::Bad,
                            text: error,
                        })
                    }
                }
                this.reload(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Closes the run. First the files are compared with what was verified:
    /// a change invalidates what it touches and its checks run again, and the
    /// run stays open. Then the core's gates decide.
    pub(crate) fn close_run(&mut self, cx: &mut Context<Self>) {
        self.act(
            "closing",
            |store, resolved, data, run| {
                let rerun = pipeline::rescan(store, resolved, run, now())?;
                if !rerun.is_empty() {
                    let tickets: Vec<&str> = rerun.iter().map(|r| r.ticket.as_str()).collect();
                    return Ok(Done {
                        tone: Tone::Warn,
                        text: format!(
                            "Not closed: the files of {} changed since they were checked, so their results no longer count. Checking again.",
                            tickets.join(", ")
                        ),
                        rerun,
                    });
                }
                // The reasons are already listed on screen; the notice points
                // at them instead of printing the same list twice. The core's
                // own gate still decides below.
                let review = delivery::load(store, data, run)?;
                if !review.accepted && review.cancelled.is_none() && !review.blockers.is_empty() {
                    let why: Vec<&str> = if review.standing.blocks.is_empty() {
                        // The first two: the generic "not done" line alone
                        // would hide a stale approval behind it.
                        review.blockers.iter().take(2).map(String::as_str).collect()
                    } else {
                        review.standing.blocks.iter().map(|b| b.title.as_str()).collect()
                    };
                    return Err(format!("Not closed: {}", why.join(" \u{b7} ")));
                }
                delivery::close(store, resolved, data, run, now())?;
                // The lead chat reads the closed run: its strip goes and the
                // summary stays in the history.
                Ok(Done::ok(
                    "Closed. Nothing was published: commit, push and pull request each need your authorization below.",
                ))
            },
            cx,
        );
    }

    fn close_ticket(&mut self, ticket: String, cx: &mut Context<Self>) {
        self.act(
            "closing a ticket",
            move |store, resolved, _, run| {
                delivery::close_ticket(store, resolved, run, &ticket, now()).map_err(|why| {
                    let why = why
                        .strip_prefix(&format!("Ticket {ticket}: "))
                        .unwrap_or(&why);
                    format!("Cannot close {ticket}: {why}")
                })?;
                Ok(Done::ok(format!("{ticket} is closed.")))
            },
            cx,
        );
    }

    fn verify_ticket(&mut self, ticket: String, cx: &mut Context<Self>) {
        self.act(
            "verifying",
            move |store, resolved, _, run| {
                delivery::verify_ticket(
                    store,
                    resolved,
                    run,
                    &ticket,
                    flow::USER,
                    true,
                    "Reviewed by the user.",
                    now(),
                )
                .map_err(|why| format!("Cannot verify {ticket}: {why}"))?;
                Ok(Done::ok(format!(
                    "You verified the current version of {ticket}."
                )))
            },
            cx,
        );
    }

    fn verify_integration(&mut self, cx: &mut Context<Self>) {
        self.act(
            "verifying the integration",
            |store, resolved, _, run| {
                delivery::verify_integration(
                    store,
                    resolved,
                    run,
                    flow::USER,
                    true,
                    "Reviewed by the user.",
                    now(),
                )
                .map_err(|why| format!("Cannot verify the integration: {why}"))?;
                Ok(Done::ok(
                    "You verified the integration of the closed tickets.",
                ))
            },
            cx,
        );
    }

    /// Runs the ticket's mandatory checks and lets the gate read them.
    fn run_checks(&mut self, ticket: String, cx: &mut Context<Self>) {
        let key = (self.run.clone(), ticket.clone());
        self.notice = Some(Notice {
            tone: Tone::Quiet,
            text: format!("Running the mandatory checks of {ticket}."),
        });
        self.runs
            .update(cx, |runs, cx| runs.auto_run(&key, false, cx));
        cx.notify();
    }

    /// Allows the commands written in the form; their checks run at once.
    fn allow_commands(&mut self, cx: &mut Context<Self>) {
        let commands: Vec<(String, String)> = self
            .commands
            .iter()
            .map(|(id, input)| (id.clone(), input.read(cx).content.trim().to_owned()))
            .filter(|(_, command)| !command.is_empty())
            .collect();
        if commands.is_empty() {
            self.notice = Some(Notice {
                tone: Tone::Bad,
                text: "Write the command of at least one check.".into(),
            });
            cx.notify();
            return;
        }
        self.act(
            "allowing",
            move |store, _, _, run| {
                let rerun = commands::allow(store, run, &commands, now())?;
                Ok(Done {
                    tone: Tone::Quiet,
                    text: format!(
                        "Allowed for this project: {}. The checks run now.",
                        commands
                            .iter()
                            .map(|(_, c)| c.as_str())
                            .collect::<Vec<_>>()
                            .join(" \u{b7} ")
                    ),
                    rerun,
                })
            },
            cx,
        );
    }

    /// Runs again the checks of every ticket some requirement still waits for.
    fn run_waiting(&mut self, cx: &mut Context<Self>) {
        let Some(review) = &self.review else { return };
        let mut tickets: BTreeSet<String> = review
            .requirements
            .iter()
            .filter(|r| r.covered.problem().is_some())
            .flat_map(|r| &r.covered.lines)
            .filter(|l| l.outcome != Some(Outcome::Pass))
            .map(|l| l.ticket.clone())
            .chain(review.standing.stopped.iter().cloned())
            .collect();
        if tickets.is_empty() {
            tickets = review
                .requirements
                .iter()
                .filter(|r| r.covered.problem().is_some())
                .flat_map(|r| r.covered.tickets.iter().cloned())
                .collect();
        }
        if self.held {
            self.notice = Some(Notice {
                tone: Tone::Bad,
                text: HELD.into(),
            });
            cx.notify();
            return;
        }
        self.notice = Some(Notice {
            tone: Tone::Quiet,
            text: format!(
                "Running the mandatory checks of {}.",
                tickets.iter().cloned().collect::<Vec<_>>().join(", ")
            ),
        });
        let run = self.run.clone();
        self.runs.update(cx, |runs, cx| {
            for ticket in tickets {
                runs.auto_run(&(run.clone(), ticket), false, cx);
            }
        });
        cx.notify();
    }

    /// The user's decision about a criterion the reviewer could not settle.
    fn decide(&mut self, criterion: String, accept: bool, cx: &mut Context<Self>) {
        let reason = self.verdict.read(cx).content.trim().to_owned();
        if reason.is_empty() {
            self.notice = Some(Notice {
                tone: Tone::Bad,
                text: format!("Write your reason to decide {criterion}; the report keeps it."),
            });
            cx.notify();
            return;
        }
        self.act(
            "deciding",
            move |store, resolved, _, run| {
                delivery::decide_criterion(
                    store,
                    resolved,
                    run,
                    &criterion,
                    accept,
                    &reason,
                    now(),
                )?;
                Ok(Done::ok(format!(
                    "{criterion} is {} by you, with your reason on record.",
                    if accept { "accepted" } else { "rejected" }
                )))
            },
            cx,
        );
    }

    fn take_over(&mut self, cx: &mut Context<Self>) {
        let (store, run) = (self.store.clone(), self.run.clone());
        let task = cx
            .background_executor()
            .spawn(async move { flow::take_over(&*locked(&store)?, &run) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => cx.emit(Event::Changed(this.run.clone())),
                    Err(error) => {
                        this.notice = Some(Notice {
                            tone: Tone::Bad,
                            text: error,
                        })
                    }
                }
                this.reload(cx);
            });
        })
        .detach();
    }

    fn solve(&mut self, act: Act, cx: &mut Context<Self>) {
        match act {
            Act::Ticket => {
                let ticket = self.review.as_ref().and_then(|r| {
                    r.attention
                        .iter()
                        .find(|i| matches!(i.kind, Kind::Decision | Kind::Environment))
                        .map(|i| i.ticket.clone())
                });
                if let Some(ticket) = ticket {
                    cx.emit(Event::OpenTests((self.run.clone(), ticket)));
                }
            }
            Act::SetUpChecks => self.allow_commands(cx),
            Act::RunChecks => self.run_waiting(cx),
            Act::Decide => self.open_section(Section::Requirements, cx),
            Act::ReviewAgain => cx.emit(Event::ReviewAgain(self.run.clone())),
            Act::Findings => self.open_section(Section::Findings, cx),
            // A command not allowed yet is shown first; its card allows it.
            Act::Formal if self.formal_unallowed().is_empty() => self.check_formal(cx),
            Act::Formal => self.open_section(Section::Formal, cx),
            Act::Documents => self.open_section(Section::Docs, cx),
        }
    }

    /// The approvals of the shown rule commands the user has not allowed.
    fn formal_unallowed(&self) -> Vec<String> {
        self.review
            .iter()
            .flat_map(|r| &r.formal)
            .filter(|row| !row.allowed)
            .map(|row| row.approval.clone())
            .collect()
    }

    /// Allows the commands the cards show, then runs the rules. The store is
    /// not held while they run.
    fn check_formal(&mut self, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some("checking the rules");
        let shown = self.formal_unallowed();
        let (store, run, data) = (self.store.clone(), self.run.clone(), self.data_dir.clone());
        let task = cx.background_executor().spawn(async move {
            let job = {
                let store = locked(&store)?;
                if flow::held(&store, &run)? {
                    return Err(HELD.to_owned());
                }
                delivery::allow_formal(&store, &run, &shown)?;
                delivery::formal_job(&store, &data, &run)?
            };
            let records = job.run(&data, Some(Duration::from_secs(120)))?;
            let missing = records
                .iter()
                .filter(|r| r.verdict == formal::Verdict::ToolUnavailable)
                .count();
            Ok(Done {
                tone: if missing > 0 { Tone::Warn } else { Tone::Good },
                text: format!(
                    "Checked {} formal rule(s){}.",
                    records.len(),
                    if missing > 0 {
                        format!(
                            "; {missing} could not be checked because its tool is not installed"
                        )
                    } else {
                        String::new()
                    }
                ),
                rerun: Vec::new(),
            })
        });
        self.finish(task, cx);
        cx.notify();
    }

    fn reconcile_docs(&mut self, cx: &mut Context<Self>) {
        self.act(
            "reconciling",
            |store, resolved, _, run| {
                let result =
                    delivery::reconcile_docs(store, resolved, run, flow::USER, &[], now())?;
                Ok(Done {
                    tone: if result.lint.is_empty() && result.broken.is_empty() {
                        Tone::Good
                    } else {
                        Tone::Bad
                    },
                    text: format!(
                        "Docs reconciled by you. Re-lint: {}. Links: {}.",
                        result.lint_summary(),
                        result.links_summary()
                    ),
                    rerun: Vec::new(),
                })
            },
            cx,
        );
    }

    fn relint_docs(&mut self, cx: &mut Context<Self>) {
        self.act(
            "checking the documents",
            |store, resolved, _, run| {
                let result = delivery::relint_docs(store, resolved, run, now())?;
                Ok(Done {
                    tone: if result.lint.is_empty() && result.broken.is_empty() {
                        Tone::Good
                    } else {
                        Tone::Bad
                    },
                    text: format!(
                        "Re-lint: {}. Links: {}.",
                        result.lint_summary(),
                        result.links_summary()
                    ),
                    rerun: Vec::new(),
                })
            },
            cx,
        );
    }

    fn waive_docs(&mut self, cx: &mut Context<Self>) {
        let reason = self.reason.read(cx).content.to_string();
        self.act(
            "skipping the documents",
            move |store, resolved, _, run| {
                delivery::waive_docs(store, resolved, run, flow::USER, &reason, now())?;
                Ok(Done::ok(
                    "The documents are skipped, with your reason on record.",
                ))
            },
            cx,
        );
    }

    fn resolve_finding(&mut self, id: String, cx: &mut Context<Self>) {
        self.act(
            "resolving",
            move |store, resolved, _, run| {
                delivery::resolve_finding(store, resolved, run, &id, flow::USER, now())?;
                Ok(Done::ok(format!("{id} is resolved.")))
            },
            cx,
        );
    }

    fn authorize(&mut self, action: &'static str, cx: &mut Context<Self>) {
        self.act(
            "authorizing",
            move |store, resolved, _, run| {
                delivery::authorize_publication(store, resolved, run, action, flow::USER, now())?;
                Ok(Done::ok(format!(
                    "You authorized one {action}. It is not done by this app; ask for it in the chat when you want it."
                )))
            },
            cx,
        );
    }

    fn rescan(&mut self, cx: &mut Context<Self>) {
        self.act(
            "looking for changes",
            |store, resolved, _, run| {
                let rerun = pipeline::rescan(store, resolved, run, now())?;
                if rerun.is_empty() {
                    return Ok(Done::ok(
                        "Nothing changed since the tickets were handed in.",
                    ));
                }
                let tickets: Vec<&str> = rerun.iter().map(|r| r.ticket.as_str()).collect();
                Ok(Done {
                    tone: Tone::Warn,
                    text: format!(
                        "Changes found for {}: their old results no longer count and their checks run again.",
                        tickets.join(", ")
                    ),
                    rerun,
                })
            },
            cx,
        );
    }

    fn save_report(&mut self, cx: &mut Context<Self>) {
        let key = (self.run.clone(), String::new());
        let task = self.runs.update(cx, |runs, cx| runs.report(&key, cx));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.notice = Some(match result {
                    Ok(path) => {
                        let text = format!("Saved as {}.", path.display());
                        cx.emit(Event::OpenFile(path));
                        Notice {
                            tone: Tone::Good,
                            text,
                        }
                    }
                    Err(error) => Notice {
                        tone: Tone::Bad,
                        text: format!("Could not write the report: {error}"),
                    },
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle(&mut self, section: Section, cx: &mut Context<Self>) {
        if !self.open.remove(&section) {
            self.open.insert(section);
        }
        cx.notify();
    }

    pub(crate) fn open_section(&mut self, section: Section, cx: &mut Context<Self>) {
        self.open.insert(section);
        cx.notify();
    }
}

// ----- drawing -------------------------------------------------------------------

fn pill(text: String, tone: Tone) -> gpui::Div {
    let color = tone.color();
    div()
        .flex_shrink_0()
        .px(px(8.))
        .py(px(2.))
        .rounded_full()
        .bg(color.opacity(0.12))
        .text_size(px(11.5))
        .line_height(px(16.))
        .text_color(color)
        .whitespace_nowrap()
        .child(text)
}

fn word(outcome: Option<Outcome>) -> (&'static str, Tone) {
    match outcome {
        Some(Outcome::Pass) => ("PASS", Tone::Good),
        Some(Outcome::Fail) => ("FAIL", Tone::Bad),
        Some(Outcome::Blocked) => ("BLOCKED", Tone::Warn),
        Some(Outcome::Skipped) => ("SKIPPED", Tone::Warn),
        Some(Outcome::NotApplicable) => ("N/A", Tone::Quiet),
        None => ("not run", Tone::Quiet),
    }
}

/// Who did it, in words: the records name chats by role and number.
fn who_is(id: &str) -> String {
    match id.split_once(':').map_or(id, |(role, _)| role) {
        "implement" => "its implementer's chat".into(),
        "verify" => "an independent verifier's chat".into(),
        "librarian" => "the Librarian's chat".into(),
        "audit" => "the final reviewer's chat".into(),
        "user" => "you".into(),
        _ => id.into(),
    }
}

fn glyph(tone: Tone) -> &'static str {
    match tone {
        Tone::Good => "\u{2713}",
        Tone::Bad => "\u{2715}",
        Tone::Warn => "\u{25cb}",
        Tone::Quiet => "\u{2013}",
    }
}

fn cover_word(state: CoverState) -> (&'static str, Tone) {
    match state {
        CoverState::Passed => ("PASS", Tone::Good),
        CoverState::Failed => ("FAIL", Tone::Bad),
        CoverState::Pending => ("pending", Tone::Warn),
    }
}

/// One proof of a requirement: how it went, what it is and where to see it.
fn proof_line(
    word: &'static str,
    tone: Tone,
    text: String,
    link: Option<gpui::Stateful<gpui::Div>>,
) -> gpui::Div {
    div()
        .flex()
        .items_start()
        .gap_2()
        .text_size(px(11.5))
        .line_height(px(16.))
        .child(
            div()
                .w(px(72.))
                .flex_shrink_0()
                .text_color(tone.color())
                .child(format!("{} {word}", glyph(tone))),
        )
        .child(
            div()
                .min_w_0()
                .flex_1()
                .text_color(content(0.7))
                .child(text),
        )
        .children(link)
}

fn short(hash: &str) -> String {
    let body = hash.strip_prefix("sha256:").unwrap_or(hash);
    format!("{}\u{2026}", body.chars().take(10).collect::<String>())
}

fn label(text: &'static str) -> gpui::Div {
    div()
        .w(px(96.))
        .flex_shrink_0()
        .text_size(px(12.))
        .line_height(px(18.))
        .text_color(content(0.45))
        .child(text)
}

fn fact(name: &'static str, value: impl Into<SharedString>) -> gpui::Div {
    div().flex().gap_3().child(label(name)).child(
        div()
            .min_w_0()
            .flex_1()
            .text_size(px(12.))
            .line_height(px(18.))
            .text_color(content(0.85))
            .child(value.into()),
    )
}

impl ReviewPanel {
    fn header(&self, review: Option<&Review>, cx: &mut Context<Self>) -> gpui::Div {
        let project = Path::new(&self.project)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| self.project.clone());
        let mut bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_4()
            .pt_3()
            .pb_2()
            .child(
                controls::link("review-back", "Board")
                    .child(icon("arrow-left", 12.))
                    .flex()
                    .items_center()
                    .gap_1()
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Back))),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_size(px(15.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(content(0.9))
                    .child(format!("Review and delivery \u{b7} {project}")),
            );
        if let Some(review) = review {
            bar = bar.child(pill(
                format!(
                    "Step {} \u{b7} {}",
                    review.phase.step(),
                    review.phase.label()
                ),
                Tone::Quiet,
            ));
            if review.accepted {
                bar = bar.child(pill("Closed".into(), Tone::Good));
            } else if self.busy == Some("closing") {
                bar = bar
                    .child(controls::button("review-close", "Closing\u{2026}", false).opacity(0.6));
            } else if review.cancelled.is_none() {
                bar = bar.child(
                    controls::button("review-close", "Close run", false)
                        .on_click(cx.listener(|this, _, _, cx| this.close_run(cx))),
                );
            }
        }
        bar
    }

    /// One line that decides: counts first, each with its own tone.
    fn summary(&self, review: &Review) -> gpui::Div {
        let c = review.counts;
        let tone = |ok: bool, bad: bool| {
            if ok {
                Tone::Good
            } else if bad {
                Tone::Bad
            } else {
                Tone::Warn
            }
        };
        let mut row = div().flex().flex_wrap().gap_2().px_4().pb_2();
        row = row.child(
            pill(
                if review.untraced {
                    "Requirements \u{2013}".to_string()
                } else {
                    format!("Requirements {}/{}", c.satisfied, c.requirements)
                },
                if review.untraced {
                    Tone::Quiet
                } else {
                    tone(c.satisfied == c.requirements, c.failing > 0)
                },
            )
            .id("review-count-requirements")
            .debug_selector(|| "review-count-requirements".into()),
        );
        row = row.child(
            pill(
                format!("Tickets verified {}/{}", c.verified, c.tickets),
                tone(c.verified == c.tickets && c.tickets > 0, false),
            )
            .id("review-count-verified")
            .debug_selector(|| "review-count-verified".into()),
        );
        if c.formal > 0 {
            row = row.child(
                pill(
                    format!("Formal {}/{}", c.formal_ok, c.formal),
                    tone(c.formal_ok == c.formal, false),
                )
                .id("review-count-formal")
                .debug_selector(|| "review-count-formal".into()),
            );
        }
        let docs = if review.docs.reconciled.is_some() {
            ("Docs reconciled".to_string(), Tone::Good)
        } else if review.docs.waiver.is_some() {
            ("Docs skipped".to_string(), Tone::Warn)
        } else if review.docs.required {
            ("Docs not reconciled".to_string(), Tone::Warn)
        } else {
            ("Docs optional".to_string(), Tone::Quiet)
        };
        row = row.child(
            pill(docs.0, docs.1)
                .id("review-count-docs")
                .debug_selector(|| "review-count-docs".into()),
        );
        row.child(
            pill(
                review.standing.line(),
                match review.standing.stage {
                    Stage::Accepted => Tone::Good,
                    _ if review.standing.act().is_some() => Tone::Warn,
                    _ => Tone::Quiet,
                },
            )
            .id("review-count-blockers")
            .debug_selector(|| "review-count-blockers".into()),
        )
    }

    /// What keeps the run from closing and what the approvals cover: always
    /// on screen, however the sections are folded.
    fn standing(&mut self, review: &Review, cx: &mut Context<Self>) -> gpui::Div {
        let mut col = div().flex().flex_col().gap(px(3.)).px_4().pb_2();
        let approved = match &review.contract {
            Some((hash, version)) => format!(
                "Approved contract v{version} ({}). A verdict or a result counts for the version of the ticket it was made on; a change makes it stale.",
                short(hash)
            ),
            None => "No contract is approved yet.".to_string(),
        };
        col = col.child(
            div()
                .id("review-approval-scope")
                .debug_selector(|| "review-approval-scope".into())
                .text_size(px(11.5))
                .line_height(px(16.))
                .text_color(content(0.55))
                .child(approved),
        );
        if self.held {
            col = col.child(
                Self::block_card("review-held")
                    .child(Self::block_head(
                        "Imported work".into(),
                        Some(
                            controls::button("review-take-over", "Continue here", false)
                                .on_click(cx.listener(|this, _, _, cx| this.take_over(cx))),
                        ),
                    ))
                    .child(controls::hint(
                        "It is shown as it was left. Nothing runs until you continue it; the original stays as it is.",
                    )),
            );
        }
        for (ix, block) in review.standing.blocks.iter().enumerate() {
            col = col.child(self.block(ix, block, review, cx));
        }
        if !review.standing.blocks.is_empty() || review.accepted {
            return col;
        }
        if review.standing.stage == Stage::Working || review.standing.stage == Stage::Delivery {
            col = col.child(
                div()
                    .debug_selector(|| "review-next".into())
                    .child(controls::hint(review.standing.next.clone())),
            );
        }
        col
    }

    fn block_card(id: impl Into<SharedString>) -> gpui::Stateful<gpui::Div> {
        let id: SharedString = id.into();
        div()
            .id(id.clone())
            .debug_selector(move || id.to_string())
            .role(Role::Group)
            .flex()
            .flex_col()
            .gap(px(4.))
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(amber().opacity(0.35))
            .bg(amber().opacity(0.05))
    }

    fn block_head(title: String, action: Option<gpui::Stateful<gpui::Div>>) -> gpui::Div {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .min_w(px(160.))
                    .flex_1()
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(content(0.9))
                    .child(title),
            )
            .children(action)
    }

    /// One reason the run is not accepted: what, how it is solved, the action,
    /// and what it is about.
    fn block(
        &mut self,
        ix: usize,
        block: &Block,
        review: &Review,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The form and the decisions carry their own buttons.
        let inline = matches!(block.act, Some(Act::SetUpChecks | Act::Decide));
        let action = block.act.filter(|_| !inline && !self.held).map(|act| {
            controls::button(format!("review-block-act-{ix}"), act.label(), false)
                .on_click(cx.listener(move |this, _, _, cx| this.solve(act, cx)))
        });
        let mut card = Self::block_card(format!("review-blocker-{ix}"))
            .aria_label(block.title.clone())
            .child(Self::block_head(block.title.clone(), action))
            .child(controls::hint(block.how.clone()));
        if inline && !self.held {
            return match block.act {
                Some(Act::SetUpChecks) => card.child(self.command_form(review, cx)),
                _ => card.child(self.decisions(review, cx)),
            }
            .into_any_element();
        }
        let open = self.blocks_open.contains(&block.title);
        let shown = if open { block.lines.len() } else { SHOWN };
        for line in block.lines.iter().take(shown) {
            card = card.child(
                div()
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(content(0.75))
                    .child(line.clone()),
            );
        }
        if block.lines.len() > SHOWN {
            let title = block.title.clone();
            card = card.child(
                div().flex().child(
                    controls::link(
                        format!("review-block-more-{ix}"),
                        if open {
                            "Show fewer".to_string()
                        } else {
                            format!("and {} more", block.lines.len() - SHOWN)
                        },
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.blocks_open.remove(&title) {
                            this.blocks_open.insert(title.clone());
                        }
                        cx.notify();
                    })),
                ),
            );
        }
        card.into_any_element()
    }

    /// What proves each requirement without a check: the project's own
    /// command, for the user to read, change and allow.
    fn command_form(&mut self, review: &Review, cx: &mut Context<Self>) -> gpui::Div {
        let mut form = div().flex().flex_col().gap_2().pt_1();
        for (ix, m) in review.missing.iter().enumerate() {
            let Some(input) = self.commands.get(&m.check) else {
                continue;
            };
            form = form.child(
                div()
                    .id(SharedString::from(format!("review-command-{ix}")))
                    .debug_selector(move || format!("review-command-{ix}"))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_x_2()
                            .gap_y_1()
                            .child(
                                div()
                                    .w(px(190.))
                                    .flex_shrink_0()
                                    .text_size(px(12.))
                                    .text_color(content(0.85))
                                    .child(m.check.clone()),
                            )
                            .child(controls::field(input).min_w(px(200.))),
                    )
                    .child(controls::hint(format!(
                        "{} \u{b7} for {}",
                        m.proposal.as_ref().map_or_else(
                            || match m.offers.as_slice() {
                                [] => "Nothing found in the project for it".to_string(),
                                offers => format!("The project has: {}", offers.join(" \u{b7} ")),
                            },
                            |p| format!("Found in {}", p.source)
                        ),
                        m.requirements.join(", ")
                    ))),
            );
        }
        form.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    controls::button("review-allow-commands", "Allow and run", false)
                        .when(self.busy.is_some(), |b| b.opacity(0.6))
                        .on_click(cx.listener(|this, _, _, cx| this.solve(Act::SetUpChecks, cx))),
                )
                .child(controls::hint(
                    "They run in the project folder and are saved in its settings.",
                )),
        )
    }

    /// The criteria a reviewer looked at and could not settle.
    fn decisions(&mut self, review: &Review, cx: &mut Context<Self>) -> gpui::Div {
        let mut col = div().flex().flex_col().gap_2().pt_1();
        let mut seen = BTreeSet::new();
        for req in &review.requirements {
            for c in &req.covered.criteria {
                let Some(told) = c.review.as_ref().filter(|r| r.outcome == Outcome::Blocked) else {
                    continue;
                };
                if !seen.insert(c.id.clone()) {
                    continue;
                }
                let asked = req.criteria.iter().find(|k| k.id == c.id);
                let mut actions = div().flex().flex_wrap().gap_2();
                for (accept, label) in [(true, "Accept"), (false, "Not met")] {
                    let id = c.id.clone();
                    actions = actions.child(
                        controls::button(
                            format!("review-decide-{}-{accept}", c.id),
                            label,
                            !accept,
                        )
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.decide(id.clone(), accept, cx)),
                        ),
                    );
                }
                col = col.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .child(div().text_color(content(0.85)).child(match asked {
                            Some(k) => format!("{}: {}", c.id, k.text),
                            None => c.id.clone(),
                        }))
                        .child(div().text_color(content(0.6)).child(format!(
                            "{}: {}",
                            who_is(&told.by),
                            told.note
                        )))
                        .child(actions.children(Self::evidence_link(
                            format!("review-decide-chat-{}", c.id),
                            told.evidence.as_deref(),
                            cx,
                        ))),
                );
            }
        }
        if let Some(outside) = review.outside.as_ref().filter(|o| !o.is_clean()) {
            col = col.child(controls::hint(outside.describe()));
        }
        col.child(controls::field(&self.verdict).flex_none().w_full())
            .child(
                div().flex().child(
                    controls::link("review-decide-again", "Repeat the review instead")
                        .on_click(cx.listener(|this, _, _, cx| this.solve(Act::ReviewAgain, cx))),
                ),
            )
    }

    /// The chat a verdict comes from, when it is one.
    fn evidence_link(
        id: String,
        evidence: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<gpui::Div>> {
        let chat = audit::evidence_chat(evidence?)?;
        Some(
            controls::link(id, "Open the review")
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(Event::OpenSession(chat)))),
        )
    }

    fn notice_row(&self) -> Option<gpui::Stateful<gpui::Div>> {
        let notice = self.notice.as_ref()?;
        let color = notice.tone.color();
        Some(
            div()
                .id("review-notice")
                .debug_selector(|| "review-notice".into())
                .role(Role::Alert)
                .mx_4()
                .mb_2()
                .px_2()
                .py(px(5.))
                .rounded_md()
                .border_1()
                .border_color(color.opacity(0.4))
                .bg(color.opacity(0.08))
                .text_size(px(12.))
                .line_height(px(17.))
                .text_color(content(0.9))
                .child(notice.text.clone()),
        )
    }

    /// A folded section: its title and one line of what is inside.
    #[allow(clippy::too_many_arguments)]
    fn section(
        &mut self,
        section: Section,
        id: &'static str,
        title: &'static str,
        summary: String,
        tone: Tone,
        body: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.open.contains(&section);
        div()
            .flex()
            .flex_col()
            .px_4()
            .border_t_1()
            .border_color(content(0.07))
            .child(
                div()
                    .id(id)
                    .debug_selector(move || id.to_string())
                    .role(Role::Button)
                    .aria_label(format!("{title}: {summary}"))
                    .aria_expanded(open)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.border_color(accent_color()))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap_2()
                    .py(px(8.))
                    .rounded_md()
                    .hover(|s| s.bg(content(0.04)))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(section, cx)))
                    .child(
                        icon(
                            if open {
                                "chevron-down"
                            } else {
                                "chevron-right"
                            },
                            12.,
                        )
                        .text_color(content(0.5)),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(content(0.9))
                            .child(title),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(tone.color())
                            .child(summary),
                    ),
            )
            .children(body.map(|body| div().pb_3().child(body)))
            .into_any_element()
    }

    fn requirements_body(&mut self, review: &Review, cx: &mut Context<Self>) -> AnyElement {
        if review.untraced {
            return div()
                .text_size(px(12.))
                .text_color(content(0.55))
                .child("The approved contract recorded no traceability, so what covers each requirement cannot be shown.")
                .into_any_element();
        }
        let mut col = div().flex().flex_col().gap(px(2.));
        for (ix, req) in review.requirements.iter().enumerate() {
            col = col.child(self.requirement_row(ix, req, cx));
        }
        col.into_any_element()
    }

    fn requirement_row(
        &mut self,
        ix: usize,
        req: &Requirement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = req.id().to_string();
        let (text, tone) = match (req.covered.state, req.satisfied()) {
            (CoverState::Passed, true) if req.covered.accepted_by_user() => {
                ("ACCEPTED", Tone::Good)
            }
            (CoverState::Passed, true) => ("PASS", Tone::Good),
            (CoverState::Passed, false) => ("PASS, no evidence", Tone::Warn),
            (CoverState::Failed, _) => ("FAIL", Tone::Bad),
            (CoverState::Pending, _) => ("pending", Tone::Warn),
        };
        let open = self.rows_open.contains(&id);
        let toggle = id.clone();
        let mut row = div().flex().flex_col().rounded_md().child(
            div()
                .id(SharedString::from(format!("review-req-{ix}")))
                .debug_selector(move || format!("review-req-{ix}"))
                .role(Role::Button)
                .aria_expanded(open)
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.border_color(accent_color()))
                .cursor_pointer()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py(px(4.))
                .rounded_md()
                .hover(|s| s.bg(content(0.05)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.rows_open.remove(&toggle) {
                        this.rows_open.insert(toggle.clone());
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .flex_shrink_0()
                        .w(px(14.))
                        .text_color(tone.color())
                        .child(glyph(tone)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .w(px(30.))
                        .text_size(px(12.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(content(0.85))
                        .child(id.clone()),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(content(0.75))
                        .child(req.covered.text.clone()),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(11.5))
                        .text_color(tone.color())
                        .child(text),
                ),
        );
        if open {
            let mut detail = div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .pl(px(40.))
                .pr_2()
                .pb_2();
            if let Some(problem) = req.covered.problem() {
                detail = detail.child(
                    div()
                        .text_size(px(11.5))
                        .line_height(px(16.))
                        .text_color(amber())
                        .child(problem),
                );
            }
            for proof in &req.covered.proofs {
                if matches!(proof.proof, Proof::Run { .. }) {
                    continue;
                }
                let (word, tone) = match (&proof.proof, proof.state) {
                    (Proof::Manual, CoverState::Passed) => ("reviewed", Tone::Good),
                    (_, state) => cover_word(state),
                };
                detail = detail.child(proof_line(word, tone, proof.text.clone(), None));
            }
            for (cx_ix, line) in req.covered.lines.iter().enumerate() {
                let (word, tone) = word(line.outcome);
                let key = (self.run.clone(), line.ticket.clone());
                let link = controls::link(format!("review-req-{ix}-test-{cx_ix}"), "See test")
                    .on_click(
                        cx.listener(move |_, _, _, cx| cx.emit(Event::OpenTests(key.clone()))),
                    );
                detail = detail.child(proof_line(
                    word,
                    tone,
                    format!("{} on {}", line.check, line.ticket),
                    Some(link),
                ));
            }
            if req.covered.lines.is_empty() && req.covered.proofs.is_empty() {
                detail = detail.child(controls::hint("No ticket check covers it yet."));
            }
            for c in &req.criteria {
                let state = req.covered.criteria.iter().find(|k| k.id == c.id);
                let (word, tone) = match state {
                    Some(k) if k.accepted_by_user() => ("accepted", Tone::Good),
                    Some(k) => cover_word(k.state),
                    None => ("pending", Tone::Quiet),
                };
                let told = state.and_then(|k| k.review.as_ref());
                let mut text = format!("{} ({}): {}", c.id, c.kind, c.text);
                if let Some(told) = told {
                    text.push_str(&format!(" \u{b7} {}: {}", who_is(&told.by), told.note));
                }
                let link = Self::evidence_link(
                    format!("review-req-{ix}-chat-{}", c.id),
                    told.and_then(|t| t.evidence.as_deref()),
                    cx,
                );
                detail = detail.child(proof_line(word, tone, text, link));
            }
            row = row.child(detail);
        }
        row.into_any_element()
    }

    fn change_row(&mut self, change: &Change, cx: &mut Context<Self>) -> AnyElement {
        let ticket = change.ticket.clone();
        let (state, tone) = match (change.verdict_pass, change.current, change.independent) {
            (None, ..) => ("Not verified".to_string(), Tone::Warn),
            (Some(_), _, false) => ("Refused: the verifier implemented it".into(), Tone::Bad),
            (Some(false), ..) => ("Rejected".into(), Tone::Bad),
            (Some(true), false, true) => ("Approval is for an older version".into(), Tone::Bad),
            (Some(true), true, true) => ("Verified".into(), Tone::Good),
        };
        let authors = if change.authors.is_empty() {
            "nobody yet".to_string()
        } else {
            let mut names: Vec<_> = change.authors.iter().map(|a| who_is(a)).collect();
            names.dedup();
            names.join(", ")
        };
        let who = match &change.verifier {
            Some(v) => format!("verified by {} (not the author)", who_is(v)),
            None => "no verifier yet".to_string(),
        };
        let stale = self.review.as_ref().is_some_and(|r| {
            r.attention
                .iter()
                .any(|i| i.ticket == change.ticket && i.kind == Kind::OtherVersion)
        });
        let mut actions = div().flex().flex_wrap().gap_2();
        let id = ticket.clone();
        if change.column == "In review" {
            if change.verdict_pass != Some(true) || !change.current {
                let t = ticket.clone();
                actions = actions.child(
                    controls::button(
                        SharedString::from(format!("review-verify-{id}")),
                        "Verify as me",
                        false,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.verify_ticket(t.clone(), cx))),
                );
            }
            let t = ticket.clone();
            actions = actions.child(
                controls::button(
                    SharedString::from(format!("review-run-{id}")),
                    if stale {
                        "Repeat on current"
                    } else {
                        "Run mandatory checks"
                    },
                    false,
                )
                .on_click(cx.listener(move |this, _, _, cx| this.run_checks(t.clone(), cx))),
            );
            let t = ticket.clone();
            let close = controls::button(
                SharedString::from(format!("review-close-{id}")),
                "Close ticket",
                false,
            );
            // Disabled while it cannot close; the reason is above it.
            actions = actions.child(if change.close_blocker.is_some() {
                close.opacity(0.5).cursor_default().tab_stop(false)
            } else {
                close.on_click(cx.listener(move |this, _, _, cx| this.close_ticket(t.clone(), cx)))
            });
        }
        let key = (self.run.clone(), ticket.clone());
        actions = actions.child(
            controls::link(
                SharedString::from(format!("review-tests-{id}")),
                "See tests",
            )
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(Event::OpenTests(key.clone())))),
        );
        let mut row = div()
            .id(SharedString::from(format!("review-change-{id}")))
            .debug_selector({
                let id = id.clone();
                move || format!("review-change-{id}")
            })
            .flex()
            .flex_col()
            .gap(px(3.))
            .px_2()
            .py(px(6.))
            .rounded_md()
            .border_1()
            .border_color(content(0.07))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(tone.color())
                            .child(glyph(tone)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(content(0.9))
                            .child(format!("{} \u{b7} {}", change.ticket, change.title)),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.5))
                            .text_color(content(0.5))
                            .child(change.column),
                    ),
            )
            .child(
                div()
                    .pl(px(22.))
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(content(0.65))
                    .child(format!("Implemented by {authors}; {who}.")),
            )
            .child(
                div()
                    .pl(px(22.))
                    .text_size(px(12.))
                    .text_color(tone.color())
                    .child(state),
            );
        if stale {
            row = row.child(
                div()
                    .pl(px(22.))
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(amber())
                    .child("Another version was checked: those results do not count for the version handed in."),
            );
        }
        if let Some(why) = &change.close_blocker {
            row = row.child(
                div()
                    .pl(px(22.))
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(amber())
                    .child(format!(
                        "Cannot close yet: {}",
                        why.strip_prefix(&format!("Ticket {}: ", change.ticket))
                            .unwrap_or(why)
                    )),
            );
        }
        row.child(div().pl(px(22.)).child(actions))
            .into_any_element()
    }

    /// Everything that needs the reader in one group, above the sections:
    /// decisions, environment blocks, edits outside a scope, evidence of
    /// another version and checks that could not complete.
    /// `None` when all of it is already said by the state's blocks.
    fn attention_block(&mut self, review: &Review, cx: &mut Context<Self>) -> Option<AnyElement> {
        let said = review
            .standing
            .blocks
            .iter()
            .any(|b| b.act == Some(Act::Ticket));
        let items: Vec<_> = review
            .attention
            .iter()
            .filter(|i| !(said && matches!(i.kind, Kind::Decision | Kind::Environment)))
            .collect();
        if items.is_empty() {
            return None;
        }
        let mut col = div()
            .id("review-attention")
            .debug_selector(|| "review-attention".into())
            .role(Role::Group)
            .aria_label("Needs attention")
            .mx_4()
            .my_2()
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(amber().opacity(0.4))
            .bg(amber().opacity(0.06))
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(amber())
                    .child(format!("Needs attention \u{b7} {}", items.len())),
            );
        for (ix, item) in items.into_iter().enumerate() {
            let key = (self.run.clone(), item.ticket.clone());
            let ticket = item.ticket.clone();
            let kind = item.kind;
            col = col.child(
                div()
                    .id(("review-attention-item", ix))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_2()
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .text_color(content(0.85))
                            .child(format!("{} \u{b7} {}", item.ticket, item.brief)),
                    )
                    .child(
                        controls::link(
                            SharedString::from(format!("review-attention-act-{ix}")),
                            kind.action(),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            match kind {
                                Kind::OtherVersion | Kind::CheckBlocked => {
                                    this.run_checks(ticket.clone(), cx)
                                }
                                Kind::OutOfScope => this.open_section(Section::Findings, cx),
                                Kind::Decision | Kind::Environment => {
                                    cx.emit(Event::OpenTests(key.clone()))
                                }
                            }
                        })),
                    ),
            );
        }
        Some(col.into_any_element())
    }

    fn metrics_body(&mut self, review: &Review) -> AnyElement {
        let mut col = div().flex().flex_col().gap_2();
        let Some(m) = &review.metrics else {
            return col
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(content(0.55))
                        .child(format!(
                            "The run's measures {}.",
                            metrics_text::NOT_MEASURED
                        )),
                )
                .into_any_element();
        };
        for (ix, t) in m.tickets.iter().enumerate() {
            let mut card = div()
                .id(SharedString::from(format!("review-metrics-{}", t.ticket)))
                .flex()
                .flex_col()
                .gap(px(1.))
                .when(ix > 0, |card| {
                    card.pt_2().border_t_1().border_color(content(0.08))
                })
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(content(0.9))
                        .child(metrics_text::head(t)),
                );
            for line in metrics_text::facts(t) {
                card = card.child(
                    div()
                        .pl(px(10.))
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(content(0.65))
                        .child(line),
                );
            }
            col = col.child(card);
        }
        for line in metrics_text::totals(m) {
            col = col.child(
                div()
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(content(0.6))
                    .child(line),
            );
        }
        col.into_any_element()
    }

    fn changes_body(&mut self, review: &Review, cx: &mut Context<Self>) -> AnyElement {
        let mut col = div().flex().flex_col().gap_2();
        if review.changes.is_empty() {
            col = col.child(
                div()
                    .text_size(px(12.))
                    .text_color(content(0.55))
                    .child("No tickets yet."),
            );
        }
        for change in &review.changes {
            col = col.child(self.change_row(change, cx));
        }
        if let Some(integration) = &review.integration {
            col = col.child(fact("Integration", integration.clone()));
            // Integration looks at the closed tickets together, so it comes after them.
            if review.integration_open
                && !review.accepted
                && !review.changes.is_empty()
                && review.changes.iter().all(|c| c.column == "Done")
            {
                col = col.child(
                    div().flex().child(
                        controls::button(
                            "review-verify-integration",
                            "Verify integration as me",
                            false,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.verify_integration(cx))),
                    ),
                );
            }
        }
        col.into_any_element()
    }

    fn formal_card(&self, row: &FormalRow) -> AnyElement {
        let tone = if row.satisfied() {
            Tone::Good
        } else if row.tool_available == Some(false) || row.verdict.is_none() {
            Tone::Warn
        } else if matches!(
            row.verdict,
            Some(
                formal::Verdict::CommandCompleted
                    | formal::Verdict::NotVerified
                    | formal::Verdict::Blocked
            )
        ) {
            // Missing evidence, not a refuted claim.
            Tone::Warn
        } else {
            Tone::Bad
        };
        let rule = row.rule.clone();
        let mut card = div()
            .id(SharedString::from(format!("review-formal-{rule}")))
            .debug_selector(move || format!("review-formal-{rule}"))
            .flex()
            .flex_col()
            .gap(px(3.))
            .px_2()
            .py(px(6.))
            .rounded_md()
            .border_1()
            .border_color(content(0.07))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(content(0.9))
                            .child(format!("{} \u{b7} {}", row.rule, row.requirement)),
                    )
                    .child(pill(
                        match row.method {
                            formal::Method::Proof => "Proof".into(),
                            formal::Method::Examples => "Examples only".into(),
                        },
                        Tone::Quiet,
                    ))
                    .child(pill(format!("{:?}", row.level).to_lowercase(), Tone::Quiet))
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(tone.color())
                            .child(format!("{} {}", glyph(tone), row.result())),
                    ),
            )
            .child(fact("Tried to show", row.claim.clone()));
        if !row.assumptions.is_empty() {
            card = card.child(fact("Assuming", row.assumptions.join("; ")));
        }
        card = card.child(fact(
            "Verifier",
            match (row.tool_available, &row.tool_version) {
                (Some(false), _) => format!("{} \u{b7} not installed here", row.tool),
                (_, Some(v)) => format!("{} \u{b7} {v}", row.tool),
                _ => row.tool.clone(),
            },
        ));
        card = card
            .child(fact(
                "Version check",
                format!("{} {}", row.tool, row.version_args.join(" ")),
            ))
            .child(fact("Command", row.command.clone()));
        if !row.allowed {
            card = card.child(fact(
                "Not allowed",
                "Nothing of this rule runs until you allow these commands.",
            ));
        }
        if !row.explanation.is_empty() {
            card = card.child(fact("Result", row.explanation.clone()));
        } else if row.tool_available == Some(false) {
            card = card.child(fact(
                "Result",
                "Tool not available: nothing was proved or disproved.",
            ));
        }
        let covers = if row.covers.is_empty() {
            match row.method {
                formal::Method::Proof => "A proof would cover every case the assumptions allow.",
                formal::Method::Examples => {
                    "Examples only: it checks the listed cases, not every case. It is not a proof."
                }
            }
            .to_string()
        } else {
            row.covers.clone()
        };
        card = card.child(fact("Covers", covers));
        if row.stale {
            card = card.child(fact(
                "Stale",
                "The sources, inputs or command changed after this result; check again.",
            ));
        }
        card.into_any_element()
    }

    fn formal_body(&mut self, review: &Review, cx: &mut Context<Self>) -> AnyElement {
        let mut col = div().flex().flex_col().gap_2();
        if review.formal.is_empty() {
            col = col.child(
                div()
                    .text_size(px(12.))
                    .text_color(content(0.55))
                    .child("No formal rule backs a requirement of this run."),
            );
        }
        for row in &review.formal {
            col = col.child(self.formal_card(row));
        }
        for back in &review.back {
            let (text, tone) = match &back.reading {
                Some(r) if r.matches => (
                    format!(
                        "{} reads it as \u{201c}{}\u{201d}: same meaning as the prose.",
                        back.reviewer.as_deref().unwrap_or("The reviewer"),
                        r.restatement
                    ),
                    Tone::Good,
                ),
                Some(r) => (
                    format!("Differs from the prose: \u{201c}{}\u{201d}", r.restatement),
                    Tone::Bad,
                ),
                None => (
                    "Pending: the spec reviewer has not recorded its own reading of this statement."
                        .to_string(),
                    Tone::Warn,
                ),
            };
            col = col.child(
                fact("Spec review", format!("{}: {text}", back.requirement))
                    .text_color(tone.color()),
            );
        }
        if !review.formal.is_empty() {
            let busy = self.busy == Some("checking the rules");
            let allow = review.formal.iter().any(|row| !row.allowed);
            col = col.child(
                div().flex().child(
                    controls::button(
                        "review-formal-check",
                        if busy {
                            "Checking\u{2026}"
                        } else if allow {
                            "Allow and check"
                        } else {
                            "Check the rules"
                        },
                        false,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.check_formal(cx))),
                ),
            );
        }
        col.into_any_element()
    }

    fn docs_body(&mut self, review: &Review, cx: &mut Context<Self>) -> AnyElement {
        let docs = &review.docs;
        let mut col = div().flex().flex_col().gap(px(4.));
        col = col.child(match (&docs.reconciled, &docs.waiver) {
            (Some(d), _) => fact(
                "Docs reconciled",
                format!("yes ({}) \u{b7} {} document(s)", d.identity, d.files.len()),
            ),
            (None, Some(w)) => fact(
                "Docs reconciled",
                format!("no, skipped by {}: {}", w.identity, w.reason),
            ),
            (None, None) => fact(
                "Docs reconciled",
                if docs.required {
                    "no (required before the run closes)"
                } else {
                    "no (not required)"
                },
            ),
        });
        if docs.reconciled.is_some() {
            for c in &docs.checks {
                let (text, tone) = word(c.outcome);
                col = col.child(
                    div()
                        .flex()
                        .gap_3()
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .child(label(if c.id == "docs-lint" {
                            "Spec lint"
                        } else {
                            "Link check"
                        }))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .text_color(content(0.8))
                                .child(div().text_color(tone.color()).child(format!(
                                    "{} {text}{}",
                                    glyph(tone),
                                    if c.current || c.outcome.is_none() {
                                        ""
                                    } else {
                                        " (older documents)"
                                    }
                                )))
                                .child(c.summary.clone()),
                        ),
                );
            }
        }
        let mut actions = div().flex().flex_wrap().items_center().gap_2().pt_1();
        if docs.reconciled.is_none() {
            actions = actions.child(
                controls::button("review-docs-reconcile", "I reconciled the docs", false)
                    .on_click(cx.listener(|this, _, _, cx| this.reconcile_docs(cx))),
            );
            if docs.waiver.is_none() {
                actions = actions
                    .child(controls::field(&self.reason).max_w(px(260.)))
                    .child(
                        controls::button("review-docs-skip", "Skip with this reason", false)
                            .on_click(cx.listener(|this, _, _, cx| this.waive_docs(cx))),
                    );
            }
        } else {
            actions = actions.child(
                controls::button("review-docs-recheck", "Check the docs again", false)
                    .on_click(cx.listener(|this, _, _, cx| this.relint_docs(cx))),
            );
        }
        col = col.child(actions);
        // Who recorded it decides what is worth saying; a skipped or missing
        // step needs no note.
        if let Some(d) = &docs.reconciled {
            col = col.child(controls::hint(if d.identity.starts_with("librarian:") {
                "Recorded by the Librarian chat, which implemented no ticket."
            } else {
                "Recorded as you (user:local), who is not an implementer. A Librarian chat records its own id instead."
            }));
        }
        col.into_any_element()
    }

    fn findings_body(&mut self, review: &Review, cx: &mut Context<Self>) -> AnyElement {
        let mut col = div().flex().flex_col().gap(px(4.));
        if review.findings.is_empty() {
            col = col.child(
                div()
                    .text_size(px(12.))
                    .text_color(content(0.55))
                    .child("No findings recorded."),
            );
        }
        for f in &review.findings {
            let open = f.resolved.is_none();
            let tone = if open && f.blocking {
                Tone::Bad
            } else {
                Tone::Quiet
            };
            let mut line = div()
                .id(SharedString::from(format!("review-finding-{}", f.id)))
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .text_size(px(12.))
                .line_height(px(17.))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(tone.color())
                        .child(format!(
                            "{} {}",
                            f.id,
                            if f.blocking { "blocking" } else { "note" }
                        )),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .text_color(content(0.8))
                        .child(format!(
                            "{}{} ({})",
                            f.ticket
                                .as_deref()
                                .map(|t| format!("{t}: "))
                                .unwrap_or_default(),
                            f.text,
                            match &f.resolved {
                                Some((by, _)) => format!("resolved by {by}"),
                                None => format!("open, raised by {}", f.by),
                            }
                        )),
                );
            if open {
                let id = f.id.clone();
                line = line.child(
                    controls::button(
                        SharedString::from(format!("review-resolve-{}", f.id)),
                        "Resolve",
                        false,
                    )
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.resolve_finding(id.clone(), cx)),
                    ),
                );
            }
            col = col.child(line);
        }
        col.into_any_element()
    }

    fn report_body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let text = self
            .report
            .clone()
            .unwrap_or_else(|| "The report could not be read.".to_string());
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(controls::hint(
                "Written from the stored events, test runs and the data above. No model wrote it.",
            ))
            .child(
                div()
                    .id("review-report-text")
                    .debug_selector(|| "review-report-text".into())
                    .max_h(px(280.))
                    .overflow_y_scroll()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(content(0.08))
                    .bg(content(0.03))
                    .font_family(crate::fonts::mono())
                    .text_size(px(11.5))
                    .line_height(px(16.))
                    .text_color(content(0.8))
                    .children(text.lines().map(|l| {
                        div().child(if l.is_empty() {
                            " ".to_string()
                        } else {
                            l.to_string()
                        })
                    })),
            )
            .child(
                div().child(
                    controls::link("review-report-save", "Save as a file")
                        .on_click(cx.listener(|this, _, _, cx| this.save_report(cx))),
                ),
            )
            .into_any_element()
    }

    fn publication_body(&mut self, review: &Review, cx: &mut Context<Self>) -> AnyElement {
        let mut col = div().flex().flex_col().gap_2().child(
            div()
                .text_size(px(12.))
                .line_height(px(17.))
                .text_color(content(0.7))
                .child(if review.accepted {
                    "The run is closed. Closing did not publish anything. Each action below needs your own authorization, one at a time."
                } else {
                    "Closing the run does not publish anything. When it is closed, each publishing action needs your own authorization, one at a time."
                }),
        );
        let mut row = div().flex().flex_wrap().gap_2();
        for action in PUBLISH_ACTIONS {
            let done = review.authorized(action);
            let button = controls::button(
                SharedString::from(format!("review-authorize-{}", action.replace(' ', "-"))),
                if done {
                    format!("{action}: authorized")
                } else {
                    format!("Authorize {action}")
                },
                false,
            );
            row = row.child(if review.accepted && !done {
                button.on_click(cx.listener(move |this, _, _, cx| this.authorize(action, cx)))
            } else {
                button.opacity(if done { 0.9 } else { 0.4 })
            });
        }
        col = col.child(row);
        col.child(controls::hint(
            "Authorizing records your permission only. This app does not commit, push or open a pull request.",
        ))
        .into_any_element()
    }
}

impl Render for ReviewPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let review = self.review.clone();
        let header = self.header(review.as_ref(), cx);
        let mut page = div()
            .id("review-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_col();
        match &review {
            None => {
                page = page.child(
                    div()
                        .p_4()
                        .text_size(px(12.))
                        .text_color(content(0.55))
                        .child(match &self.error {
                            Some(error) => format!("The review could not be read: {error}"),
                            None => "Reading the run\u{2026}".to_string(),
                        }),
                );
            }
            Some(review) => {
                page = page.child(self.summary(review));
                let standing = self.standing(review, cx);
                page = page.child(standing);
                if let Some(notice) = self.notice_row() {
                    page = page.child(notice);
                }
                if let Some(block) = self.attention_block(review, cx) {
                    page = page.child(block);
                }
                let c = review.counts;
                let missing = review.uncovered();
                let sections = [
                    (
                        Section::Requirements,
                        "review-section-requirements",
                        "Requirements",
                        if review.untraced {
                            "no traceability recorded".to_string()
                        } else if missing.is_empty() {
                            match review
                                .requirements
                                .iter()
                                .filter(|r| r.covered.accepted_by_user())
                                .count()
                            {
                                0 => format!("all {} covered", c.requirements),
                                n => format!(
                                    "all {} covered \u{b7} {n} accepted by you",
                                    c.requirements
                                ),
                            }
                        } else {
                            format!(
                                "{} of {} covered \u{b7} {} missing",
                                c.satisfied,
                                c.requirements,
                                missing.len()
                            )
                        },
                        if missing.is_empty() && !review.untraced {
                            Tone::Good
                        } else {
                            Tone::Warn
                        },
                    ),
                    (
                        Section::Changes,
                        "review-section-changes",
                        "Changes and who verified",
                        format!(
                            "{} of {} verified by someone who did not write them",
                            c.verified, c.tickets
                        ),
                        if c.verified == c.tickets && c.tickets > 0 {
                            Tone::Good
                        } else {
                            Tone::Warn
                        },
                    ),
                    (
                        Section::Formal,
                        "review-section-formal",
                        "Formal rules",
                        if review.formal.is_empty() {
                            "none for this run".to_string()
                        } else {
                            let missing_tool = review
                                .formal
                                .iter()
                                .filter(|f| f.tool_available == Some(false))
                                .count();
                            format!(
                                "{} of {} satisfied{}",
                                c.formal_ok,
                                c.formal,
                                if missing_tool > 0 {
                                    format!(" \u{b7} tool not available for {missing_tool}")
                                } else {
                                    String::new()
                                }
                            )
                        },
                        if review.formal.is_empty() || c.formal_ok == c.formal {
                            Tone::Quiet
                        } else {
                            Tone::Warn
                        },
                    ),
                    (
                        Section::Docs,
                        "review-section-docs",
                        "Documents",
                        if review.docs.reconciled.is_some() {
                            format!(
                                "reconciled by {}",
                                review
                                    .docs
                                    .reconciled
                                    .as_ref()
                                    .map_or(String::new(), |d| who_is(&d.identity))
                            )
                        } else if review.docs.waiver.is_some() {
                            "skipped with a reason".to_string()
                        } else if review.docs.required {
                            "not reconciled".to_string()
                        } else {
                            "optional".to_string()
                        },
                        if review.docs.reconciled.is_some()
                            || review.docs.waiver.is_some()
                            || !review.docs.required
                        {
                            Tone::Good
                        } else {
                            Tone::Warn
                        },
                    ),
                    (
                        Section::Findings,
                        "review-section-findings",
                        "Findings",
                        {
                            let open = review
                                .findings
                                .iter()
                                .filter(|f| f.is_open_blocking())
                                .count();
                            if review.findings.is_empty() {
                                "none".to_string()
                            } else {
                                format!(
                                    "{} recorded \u{b7} {open} blocking open",
                                    review.findings.len()
                                )
                            }
                        },
                        if review.findings.iter().any(|f| f.is_open_blocking()) {
                            Tone::Bad
                        } else {
                            Tone::Quiet
                        },
                    ),
                    (
                        Section::Report,
                        "review-section-report",
                        "Delivery report",
                        "from the stored data".to_string(),
                        Tone::Quiet,
                    ),
                    (
                        Section::Publication,
                        "review-section-publication",
                        "Publishing",
                        if review.publications.is_empty() {
                            "nothing authorized".to_string()
                        } else {
                            format!("{} authorized by you", review.publications.len())
                        },
                        Tone::Quiet,
                    ),
                    (
                        Section::Metrics,
                        "review-section-metrics",
                        "Metrics",
                        review.metrics.as_ref().map_or_else(
                            || metrics_text::NOT_MEASURED.to_string(),
                            metrics_text::summary,
                        ),
                        Tone::Quiet,
                    ),
                ];
                for (section, id, title, summary, tone) in sections {
                    let body = self.open.contains(&section).then(|| match section {
                        Section::Requirements => self.requirements_body(review, cx),
                        Section::Changes => self.changes_body(review, cx),
                        Section::Formal => self.formal_body(review, cx),
                        Section::Docs => self.docs_body(review, cx),
                        Section::Findings => self.findings_body(review, cx),
                        Section::Report => self.report_body(cx),
                        Section::Publication => self.publication_body(review, cx),
                        Section::Metrics => self.metrics_body(review),
                    });
                    page = page.child(self.section(section, id, title, summary, tone, body, cx));
                }
                page = page.child(
                    div().px_4().py_3().flex().flex_wrap().gap_2().child(
                        controls::link("review-rescan", "Look for changes")
                            .on_click(cx.listener(|this, _, _, cx| this.rescan(cx))),
                    ),
                );
            }
        }
        div()
            .id("review-panel")
            .debug_selector(|| "review-panel".into())
            .role(Role::Group)
            .aria_label("Review and delivery")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(page)
    }
}

#[cfg(test)]
#[path = "review_tests.rs"]
mod tests;
