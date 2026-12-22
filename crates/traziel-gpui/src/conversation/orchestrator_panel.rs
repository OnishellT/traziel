//! The orchestrator's strip on the composer's ledge. One row at a time: the
//! plan being prepared, the plan awaiting review, or the run, folded to a
//! single line until the reader opens it. The run and its history card read
//! the same `Summary` that feeds the sidebar rail; a plan is shown as the same
//! list of tasks, all waiting, so reviewing and running share one view.
use super::composer_features::{StartOrchestration, StopOrchestration};
use super::*;
use gpui::{App, rgb};
use std::collections::HashSet;
use traziel_core::orchestration::{Plan, Summary, SummaryTask};
use traziel_core::workflow::attention::{Item, Kind};
use traziel_core::workflow::standing::{Stage, Standing};
use traziel_core::workflow::ticket::Decision;

/// Every string the strip shows, in one place for a later translation.
pub(crate) mod text {
    pub(crate) fn preparing() -> &'static str {
        "Preparing plan…"
    }
    pub(crate) fn tasks(count: usize) -> String {
        format!("{count} {}", if count == 1 { "task" } else { "tasks" })
    }
    pub(crate) fn progress(done: usize, total: usize) -> String {
        format!("{done} of {total} completed")
    }
    /// A workflow run counts only what the engine verified.
    pub(crate) fn verified(done: usize, total: usize) -> String {
        format!("{done} of {total} verified")
    }
    pub(crate) fn need_attention(count: usize) -> String {
        if count == 1 {
            "1 needs attention".into()
        } else {
            format!("{count} need attention")
        }
    }
    pub(crate) fn needs_decision(title: &str, count: usize) -> String {
        if count == 1 {
            format!("{title} needs your decision")
        } else {
            format!("{count} agents need your decision")
        }
    }
    pub(crate) fn failed(title: &str, count: usize) -> String {
        if count == 1 {
            format!("{title} failed")
        } else {
            format!("{count} agents failed")
        }
    }
    /// A ticket that ran out of retries or hit an environment block: it is
    /// the user's turn, not a wait.
    pub(crate) fn escalated(title: &str, count: usize, why: &str) -> String {
        if count == 1 {
            format!("{title} needs you: {why}")
        } else {
            format!("{count} tickets need your decision")
        }
    }
    /// `detail`, then how many tasks the first stuck one holds back (named
    /// when it is not the only one).
    pub(crate) fn holds_back(detail: String, name: Option<&str>, count: usize) -> String {
        match name {
            Some(name) => format!("{detail} · {name} holds back {count}"),
            None => format!("{detail} · holds back {count}"),
        }
    }
    /// What the environment lacks: not a plain decision, a thing to fix.
    pub(crate) fn blocked_by(title: &str, missing: &str) -> String {
        format!("Blocked: {missing} ({title})")
    }
    pub(crate) fn blocked(count: usize) -> String {
        format!("{count} blocked by a failed dependency")
    }
    pub(crate) fn working(title: &str, count: usize) -> String {
        if count == 1 {
            format!("{title}…")
        } else {
            format!("{count} agents working")
        }
    }
    pub(crate) const WAITING: &str = "Waiting for dependencies";
    pub(crate) const IMPORTED: &str = "Imported, nothing runs here yet";
    pub(crate) const CONTINUE_HERE: &str = "Continue here";
    /// Gives up a run where nothing works any more.
    pub(crate) const STOP_RUN: &str = "Close without accepting";
    pub(crate) const FINISHING: &str = "Finishing…";
    pub(crate) const STOP: &str = "Stop";
    pub(crate) const RESOLVE: &str = "Resolve";
    pub(crate) const OPTIONS: &str = "Options";
    /// Decisions on an escalated ticket (core: Retry, Verify, Cancel).
    pub(crate) const TICKET_RETRY: &str = "Retry";
    pub(crate) const TICKET_RESOLVED: &str = "Mark resolved and check";
    pub(crate) const TICKET_CANCEL: &str = "Cancel ticket";
    pub(crate) const REVIEW: &str = "Review";
    pub(crate) const VIEW_PLAN: &str = "View plan";
    pub(crate) const HIDE_PLAN: &str = "Hide plan";
    pub(crate) const START: &str = "Start";
    pub(crate) const DISCARD: &str = "Discard";
    pub(crate) const RETRY: &str = "Retry";
    pub(crate) const DISMISS: &str = "Dismiss";
    pub(crate) const DETAILS: &str = "Details";
    pub(crate) const NEEDS_ATTENTION: &str = "Needs attention";
    pub(crate) const WORKING: &str = "Working";
    pub(crate) const WAITING_GROUP: &str = "Waiting";
    pub(crate) const DONE_GROUP: &str = "Done";
    pub(crate) const PLAN_ERROR: &str = "The plan could not be used";
    pub(crate) const VIEW_CHANGES: &str = "View changes";
    pub(crate) const OPEN_REVIEW: &str = "Open review";
    pub(crate) const SEE_MISSING: &str = "See what is missing";
    pub(crate) const REPEAT_CURRENT: &str = "Repeat on current";
    pub(crate) const SEE_EVIDENCE: &str = "See evidence";
}

/// The reader's view of a task beyond what the sidebar summary carries.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Agent {
    pub id: String,
    pub files: Vec<String>,
    pub depends_on: Vec<String>,
    /// The worker is waiting for a permission or an answer.
    pub needs_input: bool,
    /// Why it failed, or what it reported.
    pub detail: String,
    /// Who works on it, for a delegated ticket: `Implement · Sonnet`.
    pub worker: String,
    /// Unfinished dependencies of a delegated ticket, as `<id> <title>`.
    pub waiting_on: Vec<String>,
    /// The workflow run and ticket whose tests the board shows.
    pub tests: Option<(String, String)>,
    /// The ticket was handed to the user (retries exhausted, environment
    /// block): when, which names the escalation their decision answers.
    pub escalation: Option<u64>,
    /// Unfinished tasks that wait for this one, directly or further down.
    pub held_back: usize,
    /// Why it needs a look, from the engine: edits outside its scope,
    /// evidence of another version, a check that could not complete, and the
    /// decisions and environment blocks it handed to the user.
    pub attention: Vec<Item>,
}

/// A plan or run: the sidebar's `Summary` with each task's detail beside it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Run {
    pub summary: Summary,
    pub agents: Vec<Agent>,
    /// The workflow run whose review and delivery the app can open.
    pub review: Option<String>,
    /// Where a workflow run stands as a whole; every surface shows this.
    pub standing: Option<Standing>,
    /// Imported from another app and not continued here yet.
    pub held: bool,
    /// Coming back to the project: what changed since it was last shown, a
    /// decision that waits and the next step, in one line.
    pub resume: Option<String>,
    /// The lines behind the resume line: what changed, what waits, what next.
    pub resume_detail: Vec<String>,
}

/// What one button on a task does, by what state the task is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Next {
    /// The agent finished and its checks are pending: see what it changed.
    ViewChanges,
    /// Checks passed and a reviewer is missing: open the review.
    OpenReview,
    /// The environment lacks something: see what.
    SeeMissing,
    /// The evidence is for another version or incomplete: repeat on the current.
    Repeat,
    /// Verified: see the evidence.
    SeeEvidence,
}
impl Next {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::ViewChanges => text::VIEW_CHANGES,
            Self::OpenReview => text::OPEN_REVIEW,
            Self::SeeMissing => text::SEE_MISSING,
            Self::Repeat => text::REPEAT_CURRENT,
            Self::SeeEvidence => text::SEE_EVIDENCE,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Group {
    Attention,
    Running,
    Waiting,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tone {
    Normal,
    Attention,
    Failure,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Resolve {
    /// Open the worker waiting for a decision.
    Agent(i64),
    /// Open the list to see what failed.
    List,
    /// An escalated ticket: answer it right here (`ticket`, `escalated at`).
    Decide(String, u64),
    /// Do what the task's own button does (its index).
    Next(usize),
    /// What blocks the delivery is solved in its view.
    Delivery,
    /// Continue an imported run in this app.
    TakeOver,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Headline {
    pub progress: String,
    /// "1 needs attention", beside the progress; nothing when all is well.
    pub attention: Option<String>,
    pub detail: String,
    pub tone: Tone,
    pub resolve: Option<Resolve>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    pub total: usize,
    pub done: usize,
    pub running: usize,
    pub waiting: usize,
    pub needs_input: usize,
    /// Handed to the user: retries exhausted or an environment block.
    pub escalated: usize,
    pub failed: usize,
    pub blocked: usize,
    /// Needs a look although nothing failed: an edit outside its scope,
    /// evidence of another version, a check that could not complete.
    pub noted: usize,
}

impl Headline {
    /// The whole line as read: "3 of 12 verified · 1 needs attention · cause".
    #[cfg(test)]
    pub(crate) fn line(&self) -> String {
        let mut parts = vec![self.progress.clone()];
        parts.extend(self.attention.clone());
        parts.push(self.detail.clone());
        parts.join(" \u{b7} ")
    }
}

impl Run {
    pub(crate) fn from_plan(plan: &Plan) -> Self {
        Run {
            summary: Summary {
                // Waiting to be started, which reads as an ordinary wait.
                live: true,
                tasks: plan
                    .tasks
                    .iter()
                    .map(|task| SummaryTask {
                        title: task.title.clone(),
                        status: "queued".into(),
                        ..Default::default()
                    })
                    .collect(),
            },
            agents: plan
                .tasks
                .iter()
                .map(|task| Agent {
                    id: task.id.clone(),
                    files: task.files.clone(),
                    depends_on: task.depends_on.clone(),
                    ..Default::default()
                })
                .collect(),
            review: None,
            resume: None,
            standing: None,
            held: false,
            resume_detail: Vec::new(),
        }
    }

    /// The first thing worth a look on a task that is neither failed nor
    /// waiting for the user: its engine-side note.
    pub(crate) fn noted(&self, ix: usize) -> Option<&Item> {
        self.agents.get(ix)?.attention.iter().find(|i| {
            matches!(
                i.kind,
                Kind::OutOfScope | Kind::OtherVersion | Kind::CheckBlocked
            )
        })
    }

    /// A run of the engine's tickets, not a plain orchestrator's tasks.
    pub(crate) fn is_workflow(&self) -> bool {
        self.review.is_some()
    }

    /// What the task's one button does, from its state alone.
    pub(crate) fn next(&self, ix: usize) -> Option<Next> {
        let task = self.summary.tasks.get(ix)?;
        if self.needs_input(ix) {
            return None;
        }
        if let Some(item) = self.noted(ix) {
            return Some(match item.kind {
                Kind::OutOfScope => Next::OpenReview,
                _ => Next::Repeat,
            });
        }
        match task.status.as_str() {
            "stale" => Some(Next::Repeat),
            "handed" => Some(Next::ViewChanges),
            "review" => Some(Next::OpenReview),
            "blocked"
                if task
                    .blocker
                    .as_deref()
                    .is_some_and(|b| b.starts_with("Blocked \u{b7} ")) =>
            {
                Some(Next::SeeMissing)
            }
            "completed" if task.role.is_some() => Some(Next::SeeEvidence),
            _ => None,
        }
    }

    /// The ticket waits for the user's decision (not for time or a dependency).
    pub(crate) fn escalated(&self, ix: usize) -> bool {
        self.agents.get(ix).is_some_and(|a| a.escalation.is_some())
            && self.summary.tasks[ix].status == "blocked"
    }

    fn needs_input(&self, ix: usize) -> bool {
        self.summary.tasks[ix].status == "running"
            && self.agents.get(ix).is_some_and(|agent| agent.needs_input)
    }

    /// Its chat has the task and waits: out of quota, or stopped by the user.
    pub(crate) fn held(&self, ix: usize) -> bool {
        let task = &self.summary.tasks[ix];
        self.summary.live && task.status == "running" && task.blocker.is_some()
    }

    pub(crate) fn group(&self, ix: usize) -> Group {
        match self.summary.tasks[ix].status.as_str() {
            _ if self.needs_input(ix) => Group::Attention,
            "failed" | "blocked" | "stale" => Group::Attention,
            "completed" => Group::Done,
            _ if self.noted(ix).is_some() => Group::Attention,
            "running" | "handed" | "review" if self.summary.live => Group::Running,
            _ => Group::Waiting,
        }
    }

    /// Unfinished tasks that wait for this one (from the engine's own data).
    pub(crate) fn held_back(&self, ix: usize) -> usize {
        self.agents.get(ix).map_or(0, |a| a.held_back)
    }

    pub(crate) fn counts(&self) -> Counts {
        let mut counts = Counts {
            total: self.summary.tasks.len(),
            ..Default::default()
        };
        for (ix, task) in self.summary.tasks.iter().enumerate() {
            match self.group(ix) {
                Group::Attention if self.escalated(ix) => counts.escalated += 1,
                Group::Attention => match task.status.as_str() {
                    "failed" => counts.failed += 1,
                    "blocked" => counts.blocked += 1,
                    _ if self.needs_input(ix) => counts.needs_input += 1,
                    _ => counts.noted += 1,
                },
                Group::Running => counts.running += 1,
                Group::Waiting => counts.waiting += 1,
                Group::Done => counts.done += 1,
            }
        }
        counts
    }

    /// Task indexes by group, attention ordered decisions, failures, blocks.
    pub(crate) fn grouped(&self) -> [Vec<usize>; 4] {
        let mut groups: [Vec<usize>; 4] = Default::default();
        for ix in 0..self.summary.tasks.len() {
            groups[self.group(ix) as usize].push(ix);
        }
        let rank = |ix: &usize| {
            if self.needs_input(*ix) {
                0
            } else if self.escalated(*ix) {
                1
            } else if self.summary.tasks[*ix].status == "failed" {
                2
            } else if self.summary.tasks[*ix].status == "blocked" {
                3
            } else {
                4
            }
        };
        // Among equals, the one that holds back the most tasks comes first.
        groups[Group::Attention as usize]
            .sort_by_key(|ix| (rank(ix), std::cmp::Reverse(self.held_back(*ix))));
        groups
    }

    /// The run as a whole comes first once it is what matters: every ticket
    /// is done, or only the user can go on. A ticket that waits for a decision
    /// is still answered from its own line.
    fn standing_headline(&self, counts: &Counts) -> Option<Headline> {
        let standing = self.standing.as_ref()?;
        if self.held {
            return Some(Headline {
                progress: standing.line(),
                attention: None,
                detail: text::IMPORTED.into(),
                tone: Tone::Attention,
                resolve: Some(Resolve::TakeOver),
            });
        }
        let ticket_first = counts.needs_input + counts.escalated > 0;
        let whole = standing.stage == Stage::Delivery
            || (standing.stage == Stage::Working && !standing.blocks.is_empty() && !ticket_first);
        if !whole {
            return None;
        }
        let act = standing.act().is_some();
        Some(Headline {
            progress: standing.line(),
            attention: None,
            // What goes on by itself is said; what waits is in the review.
            detail: if act || standing.next.is_empty() {
                standing.detail.clone()
            } else {
                format!("{} · {}", standing.detail, standing.next)
            },
            tone: if act { Tone::Attention } else { Tone::Normal },
            resolve: Some(Resolve::Delivery),
        })
    }

    /// Stop is offered while something works; an open delivery where nothing
    /// does can still be given up from the open list.
    pub(crate) fn stop(&self, folded: bool) -> Option<&'static str> {
        match &self.standing {
            _ if self.held => None,
            Some(s) if !s.running => (!folded).then_some(text::STOP_RUN),
            _ => Some(text::STOP),
        }
    }

    /// The one line shown while folded. A decision or a failure comes before
    /// progress; waiting on a dependency is told apart from either.
    pub(crate) fn headline(&self) -> Headline {
        let counts = self.counts();
        if let Some(headline) = self.standing_headline(&counts) {
            return headline;
        }
        let groups = self.grouped();
        let title = |ix: usize| self.summary.tasks[ix].title.as_str();
        let attention = &groups[Group::Attention as usize];
        let progress = if self.is_workflow() {
            text::verified(counts.done, counts.total)
        } else {
            text::progress(counts.done, counts.total)
        };
        let needing = attention.len();
        let (detail, tone, resolve) = if counts.needs_input > 0 {
            let first = attention[0];
            (
                text::needs_decision(title(first), counts.needs_input),
                Tone::Attention,
                Some(
                    self.summary.tasks[first]
                        .session
                        .map_or(Resolve::List, Resolve::Agent),
                ),
            )
        } else if counts.escalated > 0 {
            // Before failures: the run cannot move until the user answers.
            let first = attention
                .iter()
                .copied()
                .find(|&ix| self.escalated(ix))
                .unwrap_or(attention[0]);
            let why = self.summary.tasks[first]
                .blocker
                .as_deref()
                .map(|b| b.strip_prefix("Needs you: ").unwrap_or(b))
                .map(|b| b.strip_prefix("Blocked \u{b7} ").unwrap_or(b))
                .unwrap_or_default();
            let agent = &self.agents[first];
            let environment = agent.attention.iter().any(|i| i.kind == Kind::Environment);
            (
                if environment && counts.escalated == 1 {
                    text::blocked_by(title(first), why)
                } else {
                    text::escalated(title(first), counts.escalated, why)
                },
                Tone::Failure,
                match (counts.escalated, agent.escalation) {
                    (1, Some(at)) => Some(Resolve::Decide(agent.id.clone(), at)),
                    _ => Some(Resolve::List),
                },
            )
        } else if counts.failed > 0 {
            let first = attention[0];
            (
                text::failed(title(first), counts.failed),
                Tone::Failure,
                Some(match (counts.failed, self.summary.tasks[first].session) {
                    (1, Some(session)) => Resolve::Agent(session),
                    _ => Resolve::List,
                }),
            )
        } else if counts.blocked > 0 {
            (
                text::blocked(counts.blocked),
                Tone::Failure,
                Some(Resolve::List),
            )
        } else if counts.noted > 0 {
            let first = attention[0];
            let why = self
                .noted(first)
                .map(|i| i.brief.clone())
                .unwrap_or_else(|| row_label(self, first));
            (
                format!("{}: {why}", title(first)),
                Tone::Attention,
                Some(Resolve::Next(first)),
            )
        } else if counts.running > 0 {
            let running = &groups[Group::Running as usize];
            let moving = running.iter().filter(|&&ix| !self.held(ix)).count();
            match running.iter().find(|&&ix| moving == 0 || !self.held(ix)) {
                Some(&first) if moving == 0 => (
                    format!("{}: {}", title(first), row_label(self, first)),
                    Tone::Attention,
                    self.summary.tasks[first].session.map(Resolve::Agent),
                ),
                first => (
                    text::working(title(*first.unwrap_or(&running[0])), moving),
                    Tone::Normal,
                    None,
                ),
            }
        } else if counts.waiting > 0 {
            (text::WAITING.to_owned(), Tone::Normal, None)
        } else {
            (text::FINISHING.to_owned(), Tone::Normal, None)
        };
        // What is stuck holds others back: say how many, for the first one.
        let detail = match attention.first() {
            Some(&first) if self.held_back(first) > 0 => text::holds_back(
                detail,
                (attention.len() > 1).then(|| title(first)),
                self.held_back(first),
            ),
            _ => detail,
        };
        Headline {
            progress,
            attention: (self.is_workflow() && needing > 0).then(|| text::need_attention(needing)),
            detail,
            tone,
            resolve,
        }
    }
}

/// The strip's state. The fold and the opened groups belong to the
/// conversation, so progress updates and chat switches leave them alone.
pub(crate) struct Ui {
    pub plan: Option<Plan>,
    pub error: Option<PlanError>,
    pub run: Option<Run>,
    /// The latest run once it ended, for the history card.
    pub finished: Option<Run>,
    pub folded: bool,
    /// The one-line summary for coming back was dismissed.
    pub resume_hidden: bool,
    /// The lines behind the resume line are shown.
    pub resume_open: bool,
    /// The plan's full scope is open for review.
    pub reviewing: bool,
    pub error_open: bool,
    groups: HashSet<Group>,
    agents: HashSet<usize>,
}

impl Default for Ui {
    fn default() -> Self {
        Ui {
            plan: None,
            error: None,
            run: None,
            finished: None,
            folded: true,
            resume_hidden: false,
            resume_open: false,
            reviewing: false,
            error_open: false,
            groups: HashSet::new(),
            agents: HashSet::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlanError {
    pub brief: String,
    pub detail: String,
}

impl Ui {
    /// Something is held on the ledge, so the conversation is not idle.
    pub(crate) fn active(&self) -> bool {
        self.plan.is_some() || self.error.is_some() || self.run.is_some()
    }
    pub(crate) fn toggle_group(&mut self, group: Group) {
        if !self.groups.remove(&group) {
            self.groups.insert(group);
        }
    }
    pub(crate) fn toggle_agent(&mut self, ix: usize) {
        if !self.agents.remove(&ix) {
            self.agents.insert(ix);
        }
    }
    pub(crate) fn group_open(&self, group: Group) -> bool {
        self.groups.contains(&group)
    }
    pub(crate) fn agent_open(&self, ix: usize) -> bool {
        self.agents.contains(&ix)
    }
}

/// Repeats a ticket's mandatory checks on the version it has now.
#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = orchestrator, no_json)]
pub(crate) struct RepeatChecks {
    pub run: String,
    pub ticket: String,
}

/// Opens an orchestrated worker's chat.
#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = orchestrator, no_json)]
pub(crate) struct OpenAgent {
    pub session: i64,
}

/// Opens a workflow ticket's live tests on the task board.
#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = orchestrator, no_json)]
pub(crate) struct OpenTests {
    pub run: String,
    pub ticket: String,
}

/// Opens a workflow run's review and delivery on the task board.
#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = orchestrator, no_json)]
pub(crate) struct OpenReview {
    pub run: String,
}

/// The height the strip's list may take of what the shelves share.
const ROW: f32 = 32.;
/// The least width of the headline row: its counts, before the buttons wrap.
const HEADLINE_MIN: f32 = 250.;
/// The one-line summary for coming back.
const RESUME_ROW: f32 = 22.;

pub(crate) fn status_label(task: &SummaryTask, live: bool, needs_input: bool) -> &'static str {
    if needs_input {
        return "Needs input";
    }
    match task.status.as_str() {
        "running" if live => "Working",
        "running" | "queued" if !live => "Not finished",
        "queued" => "Waiting",
        // Only a workflow ticket the engine verified is verified; a plain
        // worker's agent just ended its turn.
        "completed" if task.role.is_some() => "Verified",
        "completed" => "Finished by agent",
        "handed" => "Checks pending",
        "stale" => "Another version was checked",
        "review" => "In review",
        "failed" => "Failed",
        "blocked" => "Blocked",
        _ => "Waiting",
    }
}

fn amber() -> gpui::Hsla {
    if crate::theme::is_light() {
        rgb(0xb45309).into()
    } else {
        rgb(0xfbbf24).into()
    }
}

fn red() -> gpui::Hsla {
    if crate::theme::is_light() {
        rgb(0xb91c1c).into()
    } else {
        rgb(0xf87171).into()
    }
}

fn green() -> gpui::Hsla {
    if crate::theme::is_light() {
        rgb(0x047857).into()
    } else {
        rgb(0x34d399).into()
    }
}

pub(crate) fn tone_color(tone: Tone) -> gpui::Hsla {
    match tone {
        Tone::Normal => content(0.55),
        Tone::Attention => amber(),
        Tone::Failure => red(),
    }
}

/// The word at the end of a row. For a ticket that waits or needs the user
/// it is what holds it back, the datum to read without opening anything.
pub(crate) fn row_label(run: &Run, ix: usize) -> String {
    let task = &run.summary.tasks[ix];
    let needs_input = run.needs_input(ix);
    // Something to look at on a task that is otherwise on its way: say what.
    if let Some(item) = run.noted(ix).filter(|_| task.status != "stale") {
        return item.kind.label().into();
    }
    match (&task.blocker, run.group(ix)) {
        (Some(why), Group::Waiting | Group::Attention)
            if !needs_input && task.status != "failed" =>
        {
            why.clone()
        }
        // Its chat holds the task but does not move: out of quota, or stopped.
        _ if run.held(ix) => task.blocker.clone().unwrap_or_default(),
        _ => status_label(task, run.summary.live, needs_input).into(),
    }
}

fn agent_tone(run: &Run, ix: usize) -> Tone {
    match run.group(ix) {
        Group::Attention if run.summary.tasks[ix].status == "running" => Tone::Attention,
        // Evidence to repeat or an edit to look at is a note, not a failure.
        Group::Attention
            if run.noted(ix).is_some()
                && !run.needs_input(ix)
                && run.summary.tasks[ix].status != "failed" =>
        {
            Tone::Attention
        }
        Group::Attention => Tone::Failure,
        _ => Tone::Normal,
    }
}

impl Conversation {
    pub(crate) fn set_orchestration_run(&mut self, run: Option<Run>, cx: &mut Context<Self>) {
        let ended = run.is_none() && self.orchestration.run.is_some();
        if let Some(run) = run {
            if self.orchestration.run.as_ref() == Some(&run) {
                return;
            }
            self.orchestration.finished = None;
            self.orchestration.run = Some(run);
        } else if ended {
            self.orchestration.finished = self.orchestration.run.take();
        } else {
            return;
        }
        self.sync_orchestration_result(cx);
        if self.needs_history_restore() {
            self.load(cx);
        }
        cx.notify();
    }

    /// Development fixtures put the strip in any state without a provider.
    pub(crate) fn fixture_orchestration(
        &mut self,
        planning: bool,
        plan: Option<Plan>,
        error: Option<PlanError>,
        run: Option<Run>,
        cx: &mut Context<Self>,
    ) {
        self.planning_orchestration = planning;
        self.busy = planning;
        self.orchestration.plan = plan;
        self.orchestration.reviewing = false;
        self.orchestration.error = error;
        if run.is_none() {
            self.orchestration.run = None;
            self.orchestration.finished = None;
            self.sync_orchestration_result(cx);
        }
        if let Some(run) = run {
            self.set_orchestration_run(Some(run), cx);
        }
        cx.notify();
    }

    /// A finished (or reloaded) run, shown in the history instead of above the composer.
    pub(crate) fn set_orchestration_result(&mut self, run: Run, cx: &mut Context<Self>) {
        if self.orchestration.run.is_none() && self.orchestration.finished.as_ref() != Some(&run) {
            self.orchestration.finished = Some(run);
            self.sync_orchestration_result(cx);
        }
    }

    fn sync_orchestration_result(&mut self, cx: &mut Context<Self>) {
        let result = self.orchestration.finished.clone().map(std::sync::Arc::new);
        self.transcript.update(cx, |transcript, cx| {
            transcript.set_orchestration(result, cx)
        });
    }

    fn open_agent(session: i64, window: &mut Window, cx: &mut App) {
        window.dispatch_action(Box::new(OpenAgent { session }), cx);
    }

    /// What the strip shows now, if anything, within `max` pixels.
    pub(super) fn orchestration_card(
        &mut self,
        max: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let planning = self.planning_orchestration && self.busy;
        let ui = &self.orchestration;
        let body = if let Some(run) = ui.run.clone() {
            self.run_strip(&run, max, cx)
        } else if let Some(plan) = ui.plan.clone() {
            self.plan_strip(&plan, max, cx)
        } else if let Some(error) = ui.error.clone() {
            self.error_strip(&error, max, cx)
        } else if planning {
            self.preparing_strip()
        } else {
            return None;
        };
        let _ = window;
        Some(
            composer_shelf::shelf("orchestration-shelf")
                .debug_selector(|| "orchestration-shelf".into())
                .child(
                    composer_shelf::card("orchestration-card", self.classic_layout)
                        .role(Role::Group)
                        .aria_label("Orchestrator")
                        // Where a ticket seems to leave from while the list is folded.
                        .child(crate::delegation_motion::anchor(
                            crate::delegation_motion::Spot::Strip(self.summary.id, String::new()),
                        ))
                        .child(body),
                )
                .into_any_element(),
        )
    }

    pub(super) fn strip_row() -> gpui::Div {
        div()
            .min_h(px(ROW))
            .flex()
            .items_center()
            .gap(px(8.))
            .overflow_hidden()
    }

    pub(super) fn button(
        id: &'static str,
        label: &'static str,
        primary: bool,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        let mut ink = shell_fill();
        ink.a = 1.;
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .role(Role::Button)
            .aria_label(label)
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .flex_shrink_0()
            .h(px(24.))
            .px(px(8.))
            .rounded_md()
            .flex()
            .items_center()
            .text_size(px(12.))
            .when(primary, |d| {
                d.bg(content(1.))
                    .text_color(ink)
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .hover(move |s| s.bg(content(0.85)).text_color(ink))
            })
            .when(!primary, |d| {
                d.bg(content(0.07))
                    .text_color(content(0.75))
                    .hover(|s| s.bg(content(0.12)).text_color(content(1.)))
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                action(this, window, cx)
            }))
            .child(label)
    }

    fn preparing_strip(&self) -> AnyElement {
        Self::strip_row()
            .id("orchestration-preparing")
            .role(Role::Status)
            .aria_label(text::preparing())
            .child(
                div()
                    .size(px(16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(crate::session_mark::spinner(
                        "orchestration-spinner",
                        crate::pulse::Rate::Half,
                    )),
            )
            .child(div().text_color(content(0.7)).child(text::preparing()))
            .into_any_element()
    }

    fn plan_strip(&mut self, plan: &Plan, max: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let reviewing = self.orchestration.reviewing;
        let goal = plan.title.lines().next().unwrap_or_default().to_owned();
        let head = Self::strip_row()
            .child(
                icon("share", 14.)
                    .flex_shrink_0()
                    .text_color(tint(FUCHSIA_300, 0.8)),
            )
            .child(
                div()
                    .id("orchestration-goal")
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_color(content(0.85))
                    .child(goal),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(content(0.45))
                    .child(text::tasks(plan.tasks.len())),
            )
            .child(
                Self::button(
                    "orchestration-view-plan",
                    if reviewing {
                        text::HIDE_PLAN
                    } else {
                        text::VIEW_PLAN
                    },
                    false,
                    cx,
                    |this, _, cx| {
                        this.orchestration.reviewing = !this.orchestration.reviewing;
                        cx.notify();
                    },
                )
                .aria_expanded(reviewing),
            )
            .child(Self::button(
                "start-orchestration",
                text::START,
                true,
                cx,
                |this, _, cx| {
                    if let Some(plan) = this.orchestration.plan.clone() {
                        cx.emit(StartOrchestration(plan));
                    }
                },
            ))
            .child(Self::button(
                "dismiss-orchestration",
                text::DISCARD,
                false,
                cx,
                |this, _, cx| {
                    this.orchestration.plan = None;
                    this.orchestration.reviewing = false;
                    cx.notify();
                },
            ));
        let mut strip = div().flex().flex_col().child(head);
        if reviewing {
            let run = Run::from_plan(plan);
            strip = strip
                .when(!plan.summary.trim().is_empty(), |d| {
                    d.child(
                        div()
                            .id("orchestration-summary")
                            .max_h(px(72.))
                            .overflow_y_scroll()
                            .py_1()
                            .text_color(content(0.55))
                            .child(traziel_core::response::limit(&plan.summary, 1_200)),
                    )
                })
                .child(self.task_list(&run, false, (max - px(ROW + 90.)).max(px(96.)), cx));
        }
        strip.into_any_element()
    }

    fn error_strip(
        &mut self,
        error: &PlanError,
        max: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.orchestration.error_open;
        let mut strip = div().flex().flex_col().child(
            Self::strip_row()
                .id("orchestration-error")
                .role(Role::Alert)
                .aria_label(error.brief.clone())
                .child(
                    icon("circle-alert", 14.)
                        .flex_shrink_0()
                        .text_color(amber()),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_color(content(0.8))
                        .child(error.brief.clone()),
                )
                .child(
                    Self::button(
                        "orchestration-error-details",
                        text::DETAILS,
                        false,
                        cx,
                        |this, _, cx| {
                            this.orchestration.error_open = !this.orchestration.error_open;
                            cx.notify();
                        },
                    )
                    .aria_expanded(open),
                )
                .child(Self::button(
                    "retry-orchestration",
                    text::RETRY,
                    true,
                    cx,
                    |this, _, cx| this.retry_orchestration(cx),
                ))
                .child(Self::button(
                    "dismiss-plan-error",
                    text::DISMISS,
                    false,
                    cx,
                    |this, _, cx| {
                        this.orchestration.error = None;
                        this.orchestration.error_open = false;
                        cx.notify();
                    },
                )),
        );
        if open {
            strip = strip.child(
                div()
                    .id("orchestration-error-detail")
                    .max_h((max - px(ROW)).max(px(48.)).min(px(160.)))
                    .overflow_y_scroll()
                    .py_1()
                    .font_family(crate::fonts::mono())
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(content(0.65))
                    .child(error.detail.clone()),
            );
        }
        strip.into_any_element()
    }

    fn run_strip(&mut self, run: &Run, max: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let folded = self.orchestration.folded;
        let headline = run.headline();
        let tone = tone_color(headline.tone);
        let toggle = div()
            .id("orchestration-fold")
            .debug_selector(|| "orchestration-fold".into())
            .role(Role::Button)
            .aria_label(format!(
                "{}{} · {}",
                headline.progress,
                headline
                    .attention
                    .as_ref()
                    .map_or(String::new(), |a| format!(" · {a}")),
                headline.detail
            ))
            .aria_expanded(!folded)
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            // The counts keep their room: on a narrow strip the buttons go
            // to a second line instead of cutting the headline.
            .min_w(px(HEADLINE_MIN))
            .flex_1()
            .h(px(ROW))
            .flex()
            .items_center()
            .gap(px(8.))
            .on_click(cx.listener(|this, _, _, cx| {
                this.orchestration.folded = !this.orchestration.folded;
                cx.notify();
            }))
            .child(
                icon(
                    if folded {
                        "chevron-right"
                    } else {
                        "chevron-down"
                    },
                    14.,
                )
                .flex_shrink_0()
                .text_color(content(0.45)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(content(0.85))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(headline.progress.clone()),
            )
            .when_some(headline.attention.clone(), |d, attention| {
                d.child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(6.))
                        .child(div().text_color(content(0.3)).child("·"))
                        .child(
                            div()
                                .id("orchestration-attention")
                                .debug_selector(|| "orchestration-attention".into())
                                .text_color(amber())
                                .child(attention),
                        ),
                )
            })
            // The cause comes last and gives way first on a narrow strip,
            // so the counts are never the part that is cut.
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .flex_1()
                    .overflow_hidden()
                    .items_center()
                    .gap(px(6.))
                    .child(div().flex_shrink_0().text_color(content(0.3)).child("·"))
                    .when(headline.tone != Tone::Normal, |d| {
                        d.child(icon("circle-alert", 12.).flex_shrink_0().text_color(tone))
                    })
                    .child(
                        div()
                            .id("orchestration-headline")
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_color(tone)
                            .child(headline.detail.clone()),
                    ),
            );
        // An escalated ticket is answered right here: Retry is one click,
        // everything else is in the list below.
        let decide = match &headline.resolve {
            Some(Resolve::Decide(ticket, at)) => Some((ticket.clone(), *at)),
            _ => None,
        };
        let resolve = headline
            .resolve
            .clone()
            .filter(|r| !matches!(r, Resolve::Decide(..)))
            .map(|resolve| {
                let label = match resolve {
                    Resolve::Agent(_) if headline.tone == Tone::Attention => text::RESOLVE,
                    Resolve::Next(ix) => run.next(ix).map_or(text::REVIEW, Next::label),
                    Resolve::TakeOver => text::CONTINUE_HERE,
                    _ => text::REVIEW,
                };
                let run_id = run.review.clone();
                let ticket = |ix: usize| run.agents.get(ix).map(|a| a.id.clone());
                let target = match &resolve {
                    Resolve::Next(ix) => Some((
                        ticket(*ix),
                        run.next(*ix),
                        run.summary.tasks[*ix].session,
                        *ix,
                    )),
                    _ => None,
                };
                Self::button(
                    "orchestration-resolve",
                    label,
                    headline.tone == Tone::Attention,
                    cx,
                    move |this, window, cx| match &resolve {
                        Resolve::Agent(session) => Self::open_agent(*session, window, cx),
                        Resolve::Next(_) => {
                            if let (Some((ticket, Some(next), session, ix)), Some(run)) =
                                (target.clone(), run_id.clone())
                            {
                                this.do_next(
                                    next,
                                    &run,
                                    ticket.as_deref(),
                                    session,
                                    ix,
                                    window,
                                    cx,
                                );
                            }
                        }
                        Resolve::Delivery => {
                            if let Some(run) = run_id.clone() {
                                window.dispatch_action(Box::new(OpenReview { run }), cx);
                            }
                        }
                        Resolve::TakeOver => cx.emit(super::workflow_strip::WorkflowTakeOver),
                        Resolve::List | Resolve::Decide(..) => {
                            this.orchestration.folded = false;
                            cx.notify();
                        }
                    },
                )
            });
        let decide = decide.map(|(ticket, at)| {
            let options_open = !folded;
            [
                Self::button(
                    "orchestration-ticket-retry",
                    text::TICKET_RETRY,
                    true,
                    cx,
                    move |this, _, cx| this.resolve_ticket(&ticket, at, Decision::Retry, cx),
                ),
                Self::button(
                    "orchestration-options",
                    text::OPTIONS,
                    false,
                    cx,
                    |this, _, cx| {
                        this.orchestration.folded = !this.orchestration.folded;
                        cx.notify();
                    },
                )
                .aria_expanded(options_open),
            ]
        });
        let delivery = run
            .review
            .clone()
            .filter(|_| headline.resolve != Some(Resolve::Delivery));
        let mut strip = div().flex().flex_col().child(
            Self::strip_row()
                .flex_wrap()
                .child(toggle)
                .children(resolve)
                .children(decide.into_iter().flatten())
                // One way to the delivery, not two side by side.
                .children(delivery.map(|id| {
                    Self::button(
                        "orchestration-review",
                        // Not "Review": the headline's own action can read that.
                        "Delivery",
                        false,
                        cx,
                        move |_, window, cx| {
                            window.dispatch_action(Box::new(OpenReview { run: id.clone() }), cx)
                        },
                    )
                }))
                .children(run.stop(folded).map(|label| {
                    Self::button("stop-orchestration", label, false, cx, |_, _, cx| {
                        cx.emit(StopOrchestration)
                    })
                })),
        );
        // Coming back: one dimmed line, gone with a click.
        let resume = run
            .resume
            .clone()
            .filter(|_| !self.orchestration.resume_hidden);
        let more = run.resume_detail.clone();
        let open = self.orchestration.resume_open && !more.is_empty();
        let resume_row = if resume.is_some() {
            RESUME_ROW
                + if open {
                    16. * more.len() as f32 + 6.
                } else {
                    0.
                }
        } else {
            0.
        };
        if let Some(resume) = resume {
            let expandable = !more.is_empty();
            strip = strip.child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .h(px(RESUME_ROW))
                            .px(px(8.))
                            .gap(px(4.))
                            .child(
                                div()
                                    .id("orchestration-resume")
                                    .debug_selector(|| "orchestration-resume".into())
                                    .role(Role::Button)
                                    .aria_label(resume.clone())
                                    .aria_expanded(open)
                                    .cursor_pointer()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .text_size(px(11.))
                                    .text_color(content(0.5))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if expandable {
                                            this.orchestration.resume_open =
                                                !this.orchestration.resume_open;
                                        } else {
                                            this.orchestration.resume_hidden = true;
                                        }
                                        cx.notify();
                                    }))
                                    .child(resume),
                            )
                            .when(expandable, |d| {
                                d.child(
                                    div()
                                        .id("orchestration-resume-dismiss")
                                        .role(Role::Button)
                                        .aria_label(text::DISMISS)
                                        .cursor_pointer()
                                        .size(px(18.))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_color(content(0.4))
                                        .hover(|s| s.text_color(content(0.9)))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.orchestration.resume_hidden = true;
                                            cx.notify();
                                        }))
                                        .child(icon("x", 11.)),
                                )
                            }),
                    )
                    .when(open, |d| {
                        d.child(
                            div()
                                .id("orchestration-resume-detail")
                                .debug_selector(|| "orchestration-resume-detail".into())
                                .px(px(8.))
                                .pb(px(6.))
                                .text_size(px(11.))
                                .line_height(px(16.))
                                .text_color(content(0.6))
                                .flex()
                                .flex_col()
                                .children(more.into_iter().map(|line| div().child(line))),
                        )
                    }),
            );
        }
        if !folded {
            strip = strip.child(self.task_list(
                run,
                true,
                (max - px(ROW) - px(resume_row)).max(px(96.)),
                cx,
            ));
        }
        strip.into_any_element()
    }

    /// The tasks, grouped by what needs the reader first, within `max` and
    /// scrolling inside it.
    fn task_list(
        &mut self,
        run: &Run,
        grouped: bool,
        max: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let groups = run.grouped();
        let mut list = div()
            .id(if grouped {
                "orchestration-list"
            } else {
                "orchestration-plan-list"
            })
            .debug_selector(|| "orchestration-list".into())
            .max_h(max)
            .overflow_y_scroll()
            .border_t_1()
            .border_color(content(0.05))
            .flex()
            .flex_col();
        if !grouped {
            for ix in 0..run.summary.tasks.len() {
                list = list.child(self.agent_row(run, ix, cx));
            }
            return list.into_any_element();
        }
        for group in [
            Group::Attention,
            Group::Running,
            Group::Waiting,
            Group::Done,
        ] {
            let members = &groups[group as usize];
            if members.is_empty() {
                continue;
            }
            let collapsible = matches!(group, Group::Waiting | Group::Done);
            let open = !collapsible || self.orchestration.group_open(group);
            let label = match group {
                Group::Attention => text::NEEDS_ATTENTION,
                Group::Running => text::WORKING,
                Group::Waiting => text::WAITING_GROUP,
                Group::Done => text::DONE_GROUP,
            };
            if collapsible || group == Group::Attention {
                list = list.child(
                    div()
                        .id(("orchestration-group", group as usize))
                        .role(if collapsible {
                            Role::Button
                        } else {
                            Role::Heading
                        })
                        .aria_label(format!("{label} ({})", members.len()))
                        .when(collapsible, |d| {
                            d.aria_expanded(open)
                                .focusable()
                                .tab_stop(true)
                                .cursor_pointer()
                                .hover(|s| s.bg(content(0.05)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.orchestration.toggle_group(group);
                                    cx.notify();
                                }))
                        })
                        .h(px(26.))
                        .px(px(2.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(11.))
                        .text_color(if group == Group::Attention {
                            amber()
                        } else {
                            content(0.5)
                        })
                        .when(collapsible, |d| {
                            d.child(icon(
                                if open {
                                    "chevron-down"
                                } else {
                                    "chevron-right"
                                },
                                12.,
                            ))
                        })
                        .child(format!("{label} · {}", members.len())),
                );
            }
            if open {
                for &ix in members {
                    list = list.child(self.agent_row(run, ix, cx));
                }
            }
        }
        list.into_any_element()
    }

    fn agent_row(&mut self, run: &Run, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let task = &run.summary.tasks[ix];
        let agent = run.agents.get(ix).cloned().unwrap_or_default();
        let tone = agent_tone(run, ix);
        let color = match (tone, run.group(ix)) {
            _ if run.held(ix) => amber(),
            (Tone::Normal, Group::Done) => green(),
            (Tone::Normal, Group::Running) => accent_color(),
            (tone, _) => tone_color(tone),
        };
        let glyph = match run.group(ix) {
            Group::Attention => "circle-alert",
            Group::Done => "check",
            Group::Running if run.held(ix) => "clock",
            Group::Running => "circle-dashed-hi",
            Group::Waiting => "clock",
        };
        let open = self.orchestration.agent_open(ix);
        let session = task.session;
        let label: SharedString = row_label(run, ix).into();
        let lead = self.summary.id;
        let header = div()
            .id(("orchestration-agent", ix))
            .child(crate::delegation_motion::anchor(
                crate::delegation_motion::Spot::Strip(lead, agent.id.clone()),
            ))
            .debug_selector(move || format!("orchestration-agent-{ix}"))
            .role(Role::Button)
            .aria_label(format!("{}: {label}", task.title))
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .min_h(px(28.))
            .px(px(2.))
            .flex()
            .items_center()
            .gap(px(8.))
            .hover(|s| s.bg(content(0.05)))
            .on_click(cx.listener(move |this, _, window, cx| match session {
                Some(session) => Self::open_agent(session, window, cx),
                None => {
                    this.orchestration.toggle_agent(ix);
                    cx.notify();
                }
            }))
            .child(icon(glyph, 12.).flex_shrink_0().text_color(color))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_color(content(if run.group(ix) == Group::Done {
                        0.55
                    } else {
                        0.85
                    }))
                    .child(task.title.clone()),
            )
            .child(
                div()
                    .min_w_0()
                    .max_w(px(190.))
                    .truncate()
                    .text_size(px(11.))
                    .text_color(color)
                    .child(label),
            )
            .when(session.is_some(), |d| {
                d.child(
                    icon("external-link", 12.)
                        .flex_shrink_0()
                        .text_color(content(0.4)),
                )
            })
            .child(
                div()
                    .id(("orchestration-agent-details", ix))
                    .role(Role::Button)
                    .aria_label(format!(
                        "{} details: {}",
                        if open { "Hide" } else { "Show" },
                        task.title
                    ))
                    .aria_expanded(open)
                    .focusable()
                    .tab_stop(true)
                    .size(px(22.))
                    .flex_shrink_0()
                    .rounded_md()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(content(0.45))
                    .hover(|s| s.bg(content(0.08)).text_color(content(0.9)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.orchestration.toggle_agent(ix);
                        cx.notify();
                    }))
                    .child(icon(
                        if open { "chevron-up" } else { "chevron-down-2" },
                        12.,
                    )),
            );
        let mut row = div().flex().flex_col().child(header);
        let next = run.next(ix);
        let run_id = run.review.clone();
        if let (Some(next), Group::Attention, false) = (
            next,
            run.group(ix),
            run.escalated(ix) || run.needs_input(ix),
        ) {
            row = row.child(self.next_row(next, &agent.id, run_id.clone(), session, ix, cx));
        }
        if let Some(at) = agent.escalation.filter(|_| run.escalated(ix)) {
            // The ticket is the user's turn: the way out sits on its row.
            let why = task.blocker.clone().unwrap_or_default();
            row = row
                .bg(amber().opacity(0.08))
                .border_l_2()
                .border_color(amber())
                .child(self.decision_row(&agent.id, at, &why, cx));
        }
        if open {
            let line = |name: &'static str, value: String| {
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .w(px(64.))
                            .flex_shrink_0()
                            .text_color(content(0.4))
                            .child(name),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .text_color(content(0.7))
                            .child(value),
                    )
            };
            row = row.child(
                div()
                    .pl(px(22.))
                    .pr(px(4.))
                    .pb_1p5()
                    .text_size(px(11.))
                    .line_height(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .when(!agent.id.is_empty(), |d| {
                        d.child(line("ID", agent.id.clone()))
                    })
                    .when(!agent.worker.is_empty(), |d| {
                        d.child(line("Who", agent.worker.clone()))
                    })
                    .when_some(task.blocker.clone(), |d, why| d.child(line("Blocked", why)))
                    .when(!agent.waiting_on.is_empty(), |d| {
                        d.child(line("Waiting", agent.waiting_on.join(", ")))
                    })
                    .when(!agent.attention.is_empty(), |d| {
                        d.child(line(
                            "Attention",
                            agent
                                .attention
                                .iter()
                                .map(|i| i.brief.clone())
                                .collect::<Vec<_>>()
                                .join(" · "),
                        ))
                    })
                    .when(!agent.files.is_empty(), |d| {
                        d.child(line("Files", agent.files.join(", ")))
                    })
                    .when(!agent.depends_on.is_empty(), |d| {
                        d.child(line("After", agent.depends_on.join(", ")))
                    })
                    .when(
                        session.is_some() || agent.tests.is_some() || next.is_some(),
                        |d| {
                            d.child(
                                div()
                                    .pt_1()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .when_some(
                                        next.filter(|_| run.group(ix) != Group::Attention),
                                        |d, next| {
                                            d.child(self.next_button(
                                                next,
                                                &agent.id,
                                                run_id.clone(),
                                                session,
                                                ix,
                                                cx,
                                            ))
                                        },
                                    )
                                    .when_some(session, |d, session| {
                                        d.child(Self::button(
                                            "orchestration-agent-open",
                                            "Open chat",
                                            false,
                                            cx,
                                            move |_, window, cx| {
                                                Self::open_agent(session, window, cx)
                                            },
                                        ))
                                    })
                                    .when_some(agent.tests.clone(), |d, (run, ticket)| {
                                        d.child(Self::button(
                                            "orchestration-agent-tests",
                                            "Open tests",
                                            false,
                                            cx,
                                            move |_, window, cx| {
                                                window.dispatch_action(
                                                    Box::new(OpenTests {
                                                        run: run.clone(),
                                                        ticket: ticket.clone(),
                                                    }),
                                                    cx,
                                                )
                                            },
                                        ))
                                    }),
                            )
                        },
                    )
                    .when(!agent.detail.trim().is_empty(), |d| {
                        // On a finished ticket this is history, not a problem.
                        d.when(run.group(ix) == Group::Done, |d| {
                            d.child(
                                div()
                                    .pt_1()
                                    .text_color(content(0.4))
                                    .child("Solved on the way"),
                            )
                        })
                        .child(
                            div()
                                .id(("orchestration-agent-log", ix))
                                .max_h(px(96.))
                                .overflow_y_scroll()
                                .mt_1()
                                .font_family(crate::fonts::mono())
                                .text_color(if tone == Tone::Failure {
                                    red()
                                } else {
                                    content(0.6)
                                })
                                .child(agent.detail.clone()),
                        )
                    }),
            );
        }
        row.into_any_element()
    }

    /// The task's one button, as a row of its own under an Attention row.
    fn next_row(
        &mut self,
        next: Next,
        ticket: &str,
        run: Option<String>,
        session: Option<i64>,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(("orchestration-next-row", ix))
            .pl(px(22.))
            .pb(px(4.))
            .flex()
            .child(self.next_button(next, ticket, run, session, ix, cx))
            .into_any_element()
    }

    fn next_button(
        &mut self,
        next: Next,
        ticket: &str,
        run: Option<String>,
        session: Option<i64>,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let ticket = ticket.to_owned();
        // One button per row: the row's own id keeps their identities apart.
        div()
            .id(("orchestration-next-slot", ix))
            .flex()
            .child(Self::button(
                "orchestration-next",
                next.label(),
                false,
                cx,
                move |this, window, cx| {
                    if let Some(run) = &run {
                        this.do_next(next, run, Some(&ticket), session, ix, window, cx);
                    }
                },
            ))
    }

    /// What each state's button does.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn do_next(
        &mut self,
        next: Next,
        run: &str,
        ticket: Option<&str>,
        session: Option<i64>,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ticket = ticket.unwrap_or_default().to_owned();
        match next {
            Next::ViewChanges => match session {
                Some(session) => Self::open_agent(session, window, cx),
                None => {
                    self.orchestration.agents.insert(ix);
                    cx.notify();
                }
            },
            Next::OpenReview => window.dispatch_action(
                Box::new(OpenReview {
                    run: run.to_owned(),
                }),
                cx,
            ),
            Next::SeeMissing => {
                self.orchestration.folded = false;
                self.orchestration.agents.insert(ix);
                cx.notify();
            }
            Next::Repeat => window.dispatch_action(
                Box::new(RepeatChecks {
                    run: run.to_owned(),
                    ticket,
                }),
                cx,
            ),
            Next::SeeEvidence => window.dispatch_action(
                Box::new(OpenTests {
                    run: run.to_owned(),
                    ticket,
                }),
                cx,
            ),
        }
    }

    /// What the user can answer to an escalated ticket, on its row.
    fn decision_row(
        &mut self,
        ticket: &str,
        at: u64,
        why: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let on = |decision: Decision| {
            let ticket = ticket.to_owned();
            move |this: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
                this.resolve_ticket(&ticket, at, decision, cx)
            }
        };
        div()
            .id(("orchestration-decision", at as usize))
            .debug_selector(|| "orchestration-decision".into())
            .pl(px(22.))
            .pr(px(4.))
            .pb_1p5()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(11.))
                    .line_height(px(16.))
                    .text_color(content(0.7))
                    .child(why.to_owned()),
            )
            .children(self.workflow.notice.clone().map(|why| {
                div()
                    .id("orchestration-decision-notice")
                    .role(Role::Alert)
                    .text_size(px(11.))
                    .line_height(px(16.))
                    .text_color(amber())
                    .child(why)
            }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(Self::button(
                        "orchestration-decision-retry",
                        text::TICKET_RETRY,
                        true,
                        cx,
                        on(Decision::Retry),
                    ))
                    .child(Self::button(
                        "orchestration-decision-resolved",
                        text::TICKET_RESOLVED,
                        false,
                        cx,
                        on(Decision::Verify),
                    ))
                    .child(Self::button(
                        "orchestration-decision-cancel",
                        text::TICKET_CANCEL,
                        false,
                        cx,
                        on(Decision::Cancel),
                    )),
            )
            .into_any_element()
    }

    /// The user's answer to an escalated ticket goes to the core, which
    /// records it once; the strip changes when the stored state does.
    pub(crate) fn resolve_ticket(
        &mut self,
        ticket: &str,
        at: u64,
        decision: Decision,
        cx: &mut Context<Self>,
    ) {
        self.workflow.notice = None;
        cx.emit(super::workflow_strip::WorkflowResolve {
            ticket: ticket.to_owned(),
            at,
            decision,
        });
        cx.notify();
    }

    /// Asks the orchestrator again with the last request, after a plan that could not be used.
    pub(crate) fn retry_orchestration(&mut self, cx: &mut Context<Self>) {
        let Some(prompt) = self.transcript.read(cx).last_prompt_text() else {
            return;
        };
        if self.busy || self.stopping {
            return;
        }
        self.orchestration.error = None;
        self.orchestration.error_open = false;
        self.planning_orchestration = true;
        let (plan, operator, orchestrator) = (
            self.settings.plan,
            self.settings.operator,
            self.settings.orchestrator,
        );
        self.settings.plan = false;
        self.settings.operator = false;
        self.settings.orchestrator = true;
        self.launch_own_prompt(prompt, cx);
        self.settings.plan = plan;
        self.settings.operator = operator;
        self.settings.orchestrator = orchestrator;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(statuses: &[&str]) -> Run {
        Run {
            summary: Summary {
                live: true,
                tasks: statuses
                    .iter()
                    .enumerate()
                    .map(|(ix, status)| SummaryTask {
                        session: (*status != "queued").then_some(ix as i64 + 10),
                        title: format!("Task {ix}"),
                        status: (*status).into(),
                        ..Default::default()
                    })
                    .collect(),
            },
            agents: statuses
                .iter()
                .enumerate()
                .map(|(ix, _)| Agent {
                    id: format!("t{ix}"),
                    ..Default::default()
                })
                .collect(),
            review: None,
            resume: None,
            standing: None,
            held: false,
            resume_detail: Vec::new(),
        }
    }

    #[test]
    fn a_pending_delivery_leads_the_strip_and_solved_failures_stay_behind() {
        use traziel_core::workflow::standing::{Act, Block};
        let block = |act| Block {
            title: "T".into(),
            lines: vec![],
            how: "H".into(),
            act,
        };
        let mut all = run(&["completed", "completed", "completed", "completed"]);
        all.standing = Some(Standing {
            stage: Stage::Delivery,
            headline: "Delivery pending".into(),
            detail: "4/4 tickets verified".into(),
            blocks: vec![block(Some(Act::SetUpChecks)), block(None), block(None)],
            ..Default::default()
        });
        let head = all.headline();
        assert_eq!(head.progress, "Delivery pending \u{b7} 3 blockers");
        assert_eq!(head.detail, "4/4 tickets verified");
        assert!(head.attention.is_none());
        assert_eq!(head.resolve, Some(Resolve::Delivery));
        // Nothing works: Stop is not on the line, giving it up is in the list.
        assert_eq!(all.stop(true), None);
        assert_eq!(all.stop(false), Some(text::STOP_RUN));
        // A ticket that waits for the user is still answered from its line.
        let mut asks = run(&["completed", "running"]);
        asks.standing = Some(Standing {
            stage: Stage::Working,
            running: true,
            ..Default::default()
        });
        assert_eq!(asks.stop(true), Some(text::STOP));
        assert!(asks.headline().progress.contains("1 of 2"));
        all.held = true;
        assert_eq!(all.headline().resolve, Some(Resolve::TakeOver));
        assert_eq!(all.stop(false), None);
    }

    #[test]
    fn a_single_task_and_twelve_read_the_same_way() {
        let one = run(&["running"]);
        let head = one.headline();
        assert_eq!(head.progress, "0 of 1 completed");
        assert_eq!(head.detail, "Task 0…");
        let twelve = run(&[
            "completed",
            "completed",
            "completed",
            "running",
            "queued",
            "queued",
            "queued",
            "queued",
            "queued",
            "queued",
            "queued",
            "queued",
        ]);
        let head = twelve.headline();
        assert_eq!(head.progress, "3 of 12 completed");
        assert_eq!(head.detail, "Task 3…");
        assert_eq!(head.tone, Tone::Normal);
        assert_eq!(head.resolve, None);
    }

    #[test]
    fn a_ticket_in_review_is_shown_as_such_and_is_not_counted_completed() {
        let run = run(&["completed", "review", "review", "queued"]);
        let head = run.headline();
        assert_eq!(head.progress, "1 of 4 completed", "only done counts");
        assert_eq!(run.counts().done, 1);
        assert_eq!(run.counts().running, 2, "review is still work");
        assert_eq!(head.detail, "2 agents working");
        assert_eq!(
            status_label(&run.summary.tasks[1], true, false),
            "In review"
        );
        assert_eq!(run.summary.tasks[1].label(&run.summary, false), "In review");
        // Once the run is no longer live, a review that never ended reads as waiting.
        let mut ended = run.clone();
        ended.summary.live = false;
        assert_eq!(ended.counts().done, 1);
        assert_eq!(ended.group(1), Group::Waiting);
    }

    #[test]
    fn several_active_tasks_are_counted_not_listed() {
        let head = run(&["running", "running", "running", "queued"]).headline();
        assert_eq!(head.detail, "3 agents working");
    }

    #[test]
    fn a_pending_decision_comes_before_progress_and_opens_that_agent() {
        let mut run = run(&["running", "running", "failed", "queued"]);
        run.agents[1].needs_input = true;
        let head = run.headline();
        assert_eq!(head.detail, "Task 1 needs your decision");
        assert_eq!(head.tone, Tone::Attention);
        assert_eq!(head.resolve, Some(Resolve::Agent(11)));
        let groups = run.grouped();
        assert_eq!(
            groups[Group::Attention as usize],
            vec![1, 2],
            "decision, then failure"
        );
        assert_eq!(groups[Group::Running as usize], vec![0]);
        assert_eq!(groups[Group::Waiting as usize], vec![3]);
    }

    #[test]
    fn a_failure_is_told_apart_from_waiting() {
        let failed = run(&["completed", "failed", "blocked", "queued"]).headline();
        assert_eq!(failed.detail, "Task 1 failed");
        assert_eq!(failed.tone, Tone::Failure);
        assert_eq!(failed.resolve, Some(Resolve::Agent(11)));
        let two = run(&["failed", "failed"]).headline();
        assert_eq!(two.detail, "2 agents failed");
        assert_eq!(two.resolve, Some(Resolve::List));
        let blocked = run(&["completed", "blocked", "queued"]).headline();
        assert_eq!(blocked.detail, "1 blocked by a failed dependency");
        assert_eq!(blocked.tone, Tone::Failure);
        let waiting = run(&["completed", "queued"]).headline();
        assert_eq!(waiting.detail, text::WAITING);
        assert_eq!(waiting.tone, Tone::Normal);
        assert_eq!(waiting.resolve, None);
        assert_eq!(
            run(&["completed", "completed"]).headline().detail,
            text::FINISHING
        );
    }

    #[test]
    fn only_a_running_worker_can_need_input() {
        let mut run = run(&["completed", "queued"]);
        run.agents[0].needs_input = true;
        run.agents[1].needs_input = true;
        assert_eq!(run.counts().needs_input, 0);
        assert_eq!(run.counts().done, 1);
    }

    #[test]
    fn a_worker_out_of_quota_is_not_shown_as_working() {
        let why = "Out of quota \u{b7} continues when the limit resets";
        let mut run = run(&["running", "queued"]);
        run.summary.tasks[0].blocker = Some(why.into());
        assert_eq!(row_label(&run, 0), why);
        let head = run.headline();
        assert!(head.detail.ends_with(why), "{}", head.detail);
        assert_eq!(head.tone, Tone::Attention);
        // Another one still moves: the line says so, the row keeps its reason.
        run.summary.tasks[1].status = "running".into();
        assert_eq!(run.headline().tone, Tone::Normal);
        assert_eq!(row_label(&run, 0), why);
    }

    #[test]
    fn a_saved_run_is_not_working() {
        let mut run = run(&["running", "queued"]);
        run.summary.live = false;
        assert_eq!(run.counts().running, 0);
        assert_eq!(run.counts().waiting, 2);
        assert_eq!(
            status_label(&run.summary.tasks[0], false, false),
            "Not finished"
        );
    }

    #[test]
    fn a_plan_reads_as_a_run_of_waiting_tasks() {
        let plan = Plan {
            title: "Goal".into(),
            summary: String::new(),
            tasks: (0..12)
                .map(|ix| traziel_core::orchestration::Task {
                    id: format!("t{ix}"),
                    title: "A very long assignment title that never fits on one line of the strip "
                        .repeat(3),
                    prompt: "Work".into(),
                    files: vec!["src".into()],
                    depends_on: if ix > 0 {
                        vec![format!("t{}", ix - 1)]
                    } else {
                        Vec::new()
                    },
                })
                .collect(),
        };
        let run = Run::from_plan(&plan);
        assert_eq!(run.counts().waiting, 12);
        assert_eq!(run.agents[3].depends_on, vec!["t2".to_owned()]);
        assert_eq!(run.agents[3].files, vec!["src".to_owned()]);
    }

    use gpui::{TestAppContext, VisualTestContext, WindowHandle};
    use std::sync::{Arc, Mutex};
    use traziel_core::store::Store;

    fn conversation(cx: &mut TestAppContext) -> WindowHandle<Conversation> {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let mut summary = store.create("claude", "/tmp").unwrap();
        summary.has_messages = true;
        cx.update(|cx| {
            input::bind(cx);
            cx.set_global(crate::settings::Preferences {
                follow_up: "queue".into(),
                ..Default::default()
            });
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| {
                    let mut view = Conversation::new(summary, Arc::new(Mutex::new(store)), cx);
                    view.loaded = true;
                    view
                })
            })
            .unwrap()
        })
    }

    fn long_run(count: usize, statuses: &[&str]) -> Run {
        let mut run = run(&vec!["queued"; count]);
        for (ix, task) in run.summary.tasks.iter_mut().enumerate() {
            task.title = format!(
                "Assignment {ix}: {}",
                "a very long title that never fits ".repeat(4)
            );
            task.status = statuses.get(ix).copied().unwrap_or("queued").into();
        }
        run
    }

    /// The ledge's height above the composer box and the room the shelves share.
    fn ledge(window: WindowHandle<Conversation>, cx: &mut VisualTestContext) -> (f32, f32) {
        let top = cx.debug_bounds("composer-box").unwrap().top();
        window
            .update(cx, |view, window, _| {
                let anchor = view.composer_anchor.get().unwrap().top();
                let budget = composer_shelf::budget(
                    window.viewport_size().height,
                    !view.approvals.is_empty(),
                );
                (f32::from(top - anchor), f32::from(budget))
            })
            .unwrap()
    }

    #[gpui::test]
    fn the_strip_folds_by_default_keeps_its_fold_through_progress_and_gives_the_room_back(
        cx: &mut TestAppContext,
    ) {
        for count in [1, 12] {
            let window = conversation(cx);
            let visual = &mut VisualTestContext::from_window(window.into(), cx);
            visual.refresh().unwrap();
            let (empty, _) = ledge(window, visual);
            assert!(visual.debug_bounds("orchestration-shelf").is_none());
            let mut statuses = vec!["completed"; count.min(3)];
            statuses.push("running");
            window
                .update(visual, |view, _, cx| {
                    view.set_orchestration_run(Some(long_run(count, &statuses)), cx)
                })
                .unwrap();
            visual.refresh().unwrap();
            let folded = visual
                .debug_bounds("orchestration-shelf")
                .expect("the strip shows");
            assert!(f32::from(folded.size.height) < 60., "one row: {folded:?}");
            assert!(visual.debug_bounds("orchestration-list").is_none());
            let (with_strip, _) = ledge(window, visual);
            assert!(with_strip > empty);

            // Opened, then progress arrives: the choice and the opened group stay.
            window
                .update(visual, |view, _, cx| {
                    view.orchestration.folded = false;
                    view.orchestration.toggle_group(Group::Done);
                    cx.notify();
                })
                .unwrap();
            visual.refresh().unwrap();
            let list = visual.debug_bounds("orchestration-list").expect("opened");
            window
                .update(visual, |view, _, cx| {
                    let mut next = statuses.clone();
                    next.insert(0, "completed");
                    view.set_orchestration_run(Some(long_run(count, &next)), cx);
                    assert!(!view.orchestration.folded);
                    assert!(view.orchestration.group_open(Group::Done));
                })
                .unwrap();
            visual.refresh().unwrap();
            let after = visual
                .debug_bounds("orchestration-list")
                .expect("still open");
            assert_eq!(list.origin.x, after.origin.x);

            // Twelve queued messages and the open list stay within the shared height.
            window
                .update(visual, |view, _, cx| {
                    // A turn is running, so these wait instead of starting a real one.
                    view.busy = true;
                    view.follow_ups.state.paused = true;
                    for ix in 0..12 {
                        view.enqueue_follow_up(format!("Queued message {ix}"), None, cx);
                    }
                    view.follow_ups
                        .motion
                        .elapsed(std::time::Duration::from_secs(5));
                    cx.notify();
                })
                .unwrap();
            visual.refresh().unwrap();
            let (crowded, budget) = ledge(window, visual);
            assert!(
                crowded <= budget + 40.,
                "{count} tasks: the shelves took {crowded}px of {budget}px"
            );
            assert!(
                visual.debug_bounds("composer-box").is_some(),
                "the composer stays"
            );

            // Finished: the strip goes, the result moves to the history.
            window
                .update(visual, |view, _, cx| {
                    view.follow_ups.state.messages.clear();
                    view.set_orchestration_run(None, cx);
                    assert!(view.orchestration.run.is_none());
                    assert!(view.orchestration.finished.is_some());
                })
                .unwrap();
            visual.refresh().unwrap();
            assert!(visual.debug_bounds("orchestration-shelf").is_none());
            let (released, _) = ledge(window, visual);
            assert!((released - empty).abs() < 1., "{released} vs {empty}");
        }
    }

    #[gpui::test]
    fn a_decision_and_a_failure_stay_visible_when_the_strip_is_folded(cx: &mut TestAppContext) {
        let window = conversation(cx);
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        window
            .update(visual, |view, _, cx| {
                let mut run = long_run(6, &["completed", "running", "running", "failed"]);
                run.agents[1].needs_input = true;
                view.set_orchestration_run(Some(run), cx);
            })
            .unwrap();
        visual.refresh().unwrap();
        assert!(
            visual.debug_bounds("orchestration-resolve").is_some(),
            "direct access"
        );
        assert!(visual.debug_bounds("stop-orchestration").is_some());
        let fold = visual.debug_bounds("orchestration-fold").unwrap();
        let stop = visual.debug_bounds("stop-orchestration").unwrap();
        assert!(
            fold.right() <= stop.left(),
            "Stop is apart from the fold toggle"
        );
        window
            .update(visual, |view, _, _| assert!(view.orchestration.folded))
            .unwrap();
    }

    #[test]
    fn the_stuck_task_that_holds_back_the_most_comes_first_and_the_headline_says_so() {
        let mut two = run(&["completed", "blocked", "blocked", "queued"]);
        for ix in [1, 2] {
            two.summary.tasks[ix].blocker = Some("Needs you: out of quota".into());
            two.agents[ix].escalation = Some(70 + ix as u64);
        }
        // Task 1 holds back one task, task 2 holds back three.
        two.agents[1].held_back = 1;
        two.agents[2].held_back = 3;
        assert_eq!(two.grouped()[Group::Attention as usize], [2, 1]);
        assert_eq!(
            two.headline().detail,
            "2 tickets need your decision · Task 2 holds back 3"
        );
        // Equal impact keeps the plan's order.
        two.agents[1].held_back = 3;
        assert_eq!(two.grouped()[Group::Attention as usize], [1, 2]);
        // A single one just says how many it holds back.
        let mut one = escalated_run();
        one.agents[2].held_back = 2;
        assert!(one.headline().detail.ends_with(" · holds back 2"));
        // Nothing held back, nothing said.
        one.agents[2].held_back = 0;
        assert!(!one.headline().detail.contains("holds back"));
    }

    #[test]
    fn a_plain_workers_finish_is_told_apart_from_a_verified_ticket() {
        let plain = SummaryTask {
            status: "completed".into(),
            ..Default::default()
        };
        assert_eq!(status_label(&plain, true, false), "Finished by agent");
        let ticket = SummaryTask {
            status: "completed".into(),
            role: Some("Implement".into()),
            ..Default::default()
        };
        assert_eq!(status_label(&ticket, true, false), "Verified");
        let handed = SummaryTask {
            status: "handed".into(),
            role: Some("Implement".into()),
            ..Default::default()
        };
        assert_eq!(status_label(&handed, true, false), "Checks pending");
        // The sidebar reads the same words from the same summary.
        let summary = Summary {
            live: true,
            tasks: vec![plain.clone(), ticket.clone(), handed.clone()],
        };
        assert_eq!(plain.label(&summary, false), "Finished by agent");
        assert_eq!(ticket.label(&summary, false), "Verified");
        assert_eq!(handed.label(&summary, false), "Checks pending");
        // Handed in is still work, and not done.
        let run = run(&["handed", "completed"]);
        assert_eq!(run.counts().running, 1);
        assert_eq!(run.counts().done, 1);
    }

    #[gpui::test]
    fn coming_back_shows_one_line_that_a_click_dismisses(cx: &mut TestAppContext) {
        let window = conversation(cx);
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        window
            .update(visual, |view, _, cx| {
                let mut run = long_run(3, &["completed", "running"]);
                run.resume = Some("Since you were last here: 1 verified · Next: start b".into());
                view.set_orchestration_run(Some(run), cx);
            })
            .unwrap();
        visual.refresh().unwrap();
        let row = visual
            .debug_bounds("orchestration-resume")
            .expect("the line");
        assert!(row.size.height <= px(RESUME_ROW) + px(0.5));
        visual.simulate_click(row.center(), Default::default());
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("orchestration-resume").is_none());
        window
            .update(visual, |view, _, _| {
                assert!(view.orchestration.resume_hidden)
            })
            .unwrap();
    }

    fn escalated_run() -> Run {
        let mut run = run(&["completed", "running", "blocked", "queued"]);
        run.summary.tasks[2].blocker =
            Some("Needs you: retries exhausted after 3 attempts: unit failed".into());
        run.agents[2].escalation = Some(77);
        run
    }

    #[test]
    fn an_escalated_ticket_comes_before_failures_and_waits_and_is_told_apart_from_a_block() {
        let run = escalated_run();
        let head = run.headline();
        assert_eq!(
            head.detail,
            "Task 2 needs you: retries exhausted after 3 attempts: unit failed"
        );
        assert_eq!(head.tone, Tone::Failure, "not the grey of a wait");
        assert_eq!(head.resolve, Some(Resolve::Decide("t2".into(), 77)));
        let counts = run.counts();
        assert_eq!(
            (counts.escalated, counts.blocked, counts.waiting),
            (1, 0, 1)
        );
        assert!(run.escalated(2) && !run.escalated(3));
        assert_eq!(run.group(2), Group::Attention);
        // A plain block (a failed dependency) is still only a block.
        let mut plain = run.clone();
        plain.agents[2].escalation = None;
        assert_eq!(plain.counts().blocked, 1);
        assert_eq!(plain.headline().resolve, Some(Resolve::List));
        // A failure ranks below the decision the run waits for.
        let mut both = run.clone();
        both.summary.tasks[1].status = "failed".into();
        assert_eq!(both.grouped()[Group::Attention as usize], vec![2, 1]);
        assert!(both.headline().detail.contains("needs you"));
        // Two escalations are counted, not listed; the list answers them.
        let mut two = run;
        two.summary.tasks[1].status = "blocked".into();
        two.agents[1].escalation = Some(5);
        assert_eq!(two.headline().detail, "2 tickets need your decision");
        assert_eq!(two.headline().resolve, Some(Resolve::List));
    }

    #[gpui::test]
    fn an_escalated_ticket_is_answered_from_the_folded_strip_and_from_its_row(
        cx: &mut TestAppContext,
    ) {
        use crate::conversation::workflow_strip::WorkflowResolve;
        let window = conversation(cx);
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = seen.clone();
        window
            .update(visual, |view, _, cx| {
                cx.subscribe(&cx.entity(), move |_, _, e: &WorkflowResolve, _| {
                    log.borrow_mut().push((e.ticket.clone(), e.at, e.decision))
                })
                .detach();
                view.set_orchestration_run(Some(escalated_run()), cx);
            })
            .unwrap();
        visual.refresh().unwrap();
        // Folded: Retry is one click away, beside Options and apart from Stop.
        let retry = visual
            .debug_bounds("orchestration-ticket-retry")
            .expect("direct access");
        assert!(visual.debug_bounds("orchestration-options").is_some());
        assert!(
            visual.debug_bounds("orchestration-list").is_none(),
            "still folded"
        );
        let stop = visual.debug_bounds("stop-orchestration").unwrap();
        assert!(retry.right() <= stop.left());
        visual.simulate_click(retry.center(), Default::default());
        assert_eq!(
            seen.borrow().as_slice(),
            [("t2".to_owned(), 77, Decision::Retry)]
        );
        // Options opens the list: the three answers sit on the ticket's own row.
        let options = visual.debug_bounds("orchestration-options").unwrap();
        visual.simulate_click(options.center(), Default::default());
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("orchestration-decision").is_some());
        for id in [
            "orchestration-decision-retry",
            "orchestration-decision-resolved",
            "orchestration-decision-cancel",
        ] {
            assert!(visual.debug_bounds(id).is_some(), "{id}");
        }
        let resolved = visual
            .debug_bounds("orchestration-decision-resolved")
            .unwrap();
        visual.simulate_click(resolved.center(), Default::default());
        let cancel = visual
            .debug_bounds("orchestration-decision-cancel")
            .unwrap();
        visual.simulate_click(cancel.center(), Default::default());
        assert_eq!(
            seen.borrow().iter().map(|(_, _, d)| *d).collect::<Vec<_>>(),
            [Decision::Retry, Decision::Verify, Decision::Cancel]
        );
        // Once answered the row goes back to what the core says.
        window
            .update(visual, |view, _, cx| {
                let mut run = escalated_run();
                run.agents[2].escalation = None;
                run.summary.tasks[2].status = "running".into();
                view.set_orchestration_run(Some(run), cx);
            })
            .unwrap();
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("orchestration-decision").is_none());
        assert!(visual.debug_bounds("orchestration-ticket-retry").is_none());
    }

    #[gpui::test]
    fn a_closed_workflow_run_leaves_a_history_summary_with_its_report_and_frees_the_ledge(
        cx: &mut TestAppContext,
    ) {
        let window = conversation(cx);
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();
        let (empty, _) = ledge(window, visual);
        let opened = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = opened.clone();
        visual.update(|_, cx| {
            cx.on_action(move |action: &OpenReview, _| log.borrow_mut().push(action.run.clone()));
        });
        let mut run = run(&["completed", "completed"]);
        run.review = Some("run-1".into());
        window
            .update(visual, |view, _, cx| {
                view.set_orchestration_run(Some(run.clone()), cx);
            })
            .unwrap();
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("orchestration-shelf").is_some());
        assert!(visual.debug_bounds("stop-orchestration").is_some());
        // Closed: nothing of "Finishing... Stop" is left above the composer.
        window
            .update(visual, |view, _, cx| {
                view.set_orchestration_run(None, cx);
                view.set_orchestration_result(run.clone(), cx);
            })
            .unwrap();
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("orchestration-shelf").is_none());
        assert!(visual.debug_bounds("stop-orchestration").is_none());
        let (released, _) = ledge(window, visual);
        assert!((released - empty).abs() < 1., "{released} vs {empty}");
        // The history holds the compact summary, the report one click away.
        assert!(visual.debug_bounds("orchestration-result").is_some());
        let report = visual
            .debug_bounds("orchestration-result-delivery")
            .expect("the delivery report is linked");
        visual.simulate_click(report.center(), Default::default());
        assert_eq!(opened.borrow().as_slice(), ["run-1".to_owned()]);
        // A plan's own summary (no workflow run) is not repeated at the end.
        window
            .update(visual, |view, _, cx| {
                let mut plan_run = run.clone();
                plan_run.review = None;
                view.orchestration.finished = None;
                view.set_orchestration_result(plan_run, cx);
            })
            .unwrap();
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("orchestration-result").is_none());
    }

    #[gpui::test]
    fn a_plan_is_reviewed_in_full_before_it_starts_and_an_error_offers_a_retry(
        cx: &mut TestAppContext,
    ) {
        let window = conversation(cx);
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        window
            .update(visual, |view, _, cx| {
                view.planning_orchestration = true;
                view.busy = true;
                cx.notify();
            })
            .unwrap();
        visual.refresh().unwrap();
        assert!(
            visual.debug_bounds("orchestration-shelf").is_some(),
            "preparing"
        );
        window
            .update(visual, |view, _, cx| {
                let plan = Plan {
                    title: "Goal".into(),
                    summary: "Approach".into(),
                    tasks: long_plan_tasks(12),
                };
                view.fixture_orchestration(false, Some(plan), None, None, cx);
            })
            .unwrap();
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("start-orchestration").is_some());
        assert!(visual.debug_bounds("orchestration-view-plan").is_some());
        assert!(visual.debug_bounds("dismiss-orchestration").is_some());
        assert!(visual.debug_bounds("orchestration-list").is_none());
        window
            .update(visual, |view, _, cx| {
                view.orchestration.reviewing = true;
                cx.notify();
            })
            .unwrap();
        visual.refresh().unwrap();
        assert!(
            visual.debug_bounds("orchestration-list").is_some(),
            "full scope"
        );
        window
            .update(visual, |view, _, cx| {
                view.fixture_orchestration(
                    false,
                    None,
                    Some(PlanError {
                        brief: text::PLAN_ERROR.into(),
                        detail: "Invalid task plan".into(),
                    }),
                    None,
                    cx,
                );
            })
            .unwrap();
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("retry-orchestration").is_some());
        assert!(
            visual.debug_bounds("start-orchestration").is_none(),
            "nothing incomplete can start"
        );
    }

    fn long_plan_tasks(count: usize) -> Vec<traziel_core::orchestration::Task> {
        (0..count)
            .map(|ix| traziel_core::orchestration::Task {
                id: format!("t{ix}"),
                title: "A very long assignment title ".repeat(5),
                prompt: "Work".into(),
                files: vec!["src".into()],
                depends_on: Vec::new(),
            })
            .collect()
    }

    /// (title, status, blocker, held back, attention) per ticket.
    type Ticket<'a> = (&'a str, &'a str, Option<&'a str>, usize, Vec<Item>);

    fn ticket_run(rows: &[Ticket]) -> Run {
        Run {
            summary: Summary {
                live: true,
                tasks: rows
                    .iter()
                    .enumerate()
                    .map(|(ix, (_, status, blocker, ..))| SummaryTask {
                        session: Some(ix as i64 + 10),
                        title: format!("Task {ix}"),
                        status: (*status).into(),
                        role: Some("Implement".into()),
                        blocker: blocker.map(Into::into),
                        ..Default::default()
                    })
                    .collect(),
            },
            agents: rows
                .iter()
                .map(|(id, _, _, held, items)| Agent {
                    id: (*id).into(),
                    held_back: *held,
                    attention: items.clone(),
                    escalation: items
                        .iter()
                        .any(|i| i.kind == Kind::Environment)
                        .then_some(77),
                    ..Default::default()
                })
                .collect(),
            review: Some("run-1".into()),
            resume: None,
            standing: None,
            held: false,
            resume_detail: Vec::new(),
        }
    }

    fn item(kind: Kind, ticket: &str, brief: &str, held_back: usize) -> Item {
        Item {
            kind,
            ticket: ticket.into(),
            brief: brief.into(),
            key: format!("{ticket}:{brief}"),
            held_back,
        }
    }

    #[test]
    fn each_state_has_its_words_and_its_one_action() {
        let run = ticket_run(&[
            ("t0", "handed", None, 0, vec![]),
            ("t1", "review", None, 0, vec![]),
            (
                "t2",
                "blocked",
                Some("Blocked \u{b7} node is not installed"),
                0,
                vec![item(Kind::Environment, "t2", "node is not installed", 0)],
            ),
            (
                "t3",
                "stale",
                None,
                0,
                vec![item(
                    Kind::OtherVersion,
                    "t3",
                    "Another version was checked: unit",
                    0,
                )],
            ),
            ("t4", "completed", None, 0, vec![]),
            (
                "t5",
                "handed",
                None,
                0,
                vec![item(
                    Kind::OutOfScope,
                    "t5",
                    "Edited outside the declared scope: docs/readme.md.",
                    0,
                )],
            ),
        ]);
        let words: Vec<(String, Option<&str>)> = (0..6)
            .map(|ix| (row_label(&run, ix), run.next(ix).map(Next::label)))
            .collect();
        assert_eq!(
            words,
            [
                ("Checks pending".to_string(), Some("View changes")),
                ("In review".to_string(), Some("Open review")),
                (
                    "Blocked \u{b7} node is not installed".to_string(),
                    Some("See what is missing")
                ),
                (
                    "Another version was checked".to_string(),
                    Some("Repeat on current")
                ),
                ("Verified".to_string(), Some("See evidence")),
                ("Edited outside its scope".to_string(), Some("Open review")),
            ]
        );
        // What needs a look is in one group; what is on its way is not.
        let groups = run.grouped();
        assert_eq!(groups[Group::Attention as usize], [2, 3, 5]);
        assert_eq!(groups[Group::Running as usize], [0, 1]);
        assert_eq!(groups[Group::Done as usize], [4]);
        // A plain orchestrator task has no engine behind it: no action, and
        // it is never called verified.
        let plain = run_plain();
        assert_eq!(plain.next(0), None);
        assert_eq!(row_label(&plain, 0), "Finished by agent");
    }

    fn run_plain() -> Run {
        let mut run = run(&["completed"]);
        run.summary.tasks[0].role = None;
        run
    }

    #[test]
    fn the_headline_counts_verified_and_what_needs_attention_biggest_blocker_first() {
        let run = ticket_run(&[
            ("t0", "completed", None, 0, vec![]),
            (
                "t1",
                "stale",
                None,
                0,
                vec![item(
                    Kind::OtherVersion,
                    "t1",
                    "Another version was checked: unit",
                    0,
                )],
            ),
            (
                "t2",
                "blocked",
                Some("Blocked \u{b7} node is not installed"),
                3,
                vec![item(Kind::Environment, "t2", "node is not installed", 3)],
            ),
            (
                "t3",
                "handed",
                None,
                1,
                vec![item(
                    Kind::OutOfScope,
                    "t3",
                    "Edited outside the declared scope",
                    1,
                )],
            ),
            ("t4", "queued", None, 0, vec![]),
        ]);
        let head = run.headline();
        assert_eq!(head.progress, "1 of 5 verified");
        assert_eq!(head.attention.as_deref(), Some("3 need attention"));
        // The ticket that holds back three others is read first, and the
        // decision is answered from the strip itself.
        assert_eq!(
            head.line(),
            "1 of 5 verified \u{b7} 3 need attention \u{b7} Blocked: node is not installed (Task 2) \u{b7} Task 2 holds back 3"
        );
        assert_eq!(head.resolve, Some(Resolve::Decide("t2".into(), 77)));
        assert_eq!(run.grouped()[Group::Attention as usize], [2, 3, 1]);

        // Nothing to look at: the line is the progress alone.
        let calm = ticket_run(&[
            ("t0", "completed", None, 0, vec![]),
            ("t1", "handed", None, 0, vec![]),
        ]);
        assert_eq!(calm.headline().attention, None);
        assert!(calm.headline().line().starts_with("1 of 2 verified · "));
        // Evidence of another version alone is still named and has its action.
        let stale = ticket_run(&[(
            "t0",
            "stale",
            None,
            0,
            vec![item(
                Kind::OtherVersion,
                "t0",
                "Another version was checked: unit",
                0,
            )],
        )]);
        let head = stale.headline();
        assert_eq!(head.attention.as_deref(), Some("1 needs attention"));
        assert_eq!(head.resolve, Some(Resolve::Next(0)));
        assert_eq!(stale.next(0).map(Next::label), Some("Repeat on current"));
    }

    #[test]
    fn group_and_agent_folds_toggle_independently() {
        let mut ui = Ui::default();
        assert!(ui.folded, "folded by default");
        assert!(!ui.group_open(Group::Done));
        ui.toggle_group(Group::Done);
        ui.toggle_agent(3);
        assert!(ui.group_open(Group::Done) && ui.agent_open(3) && !ui.agent_open(2));
        ui.toggle_group(Group::Done);
        assert!(!ui.group_open(Group::Done));
    }

    #[test]
    fn a_waiting_or_stuck_ticket_says_what_holds_it_back_on_its_row() {
        let mut run = run(&["running", "queued", "blocked", "failed", "completed"]);
        run.summary.tasks[1].blocker = Some("Waiting for a".into());
        run.summary.tasks[2].blocker = Some("Needs you: out of quota".into());
        run.summary.tasks[3].blocker = Some("ignored for a failure".into());
        let labels: Vec<_> = (0..5).map(|ix| row_label(&run, ix)).collect();
        assert_eq!(
            labels,
            [
                "Working",
                "Waiting for a",
                "Needs you: out of quota",
                "Failed",
                "Finished by agent"
            ]
        );
    }
}
