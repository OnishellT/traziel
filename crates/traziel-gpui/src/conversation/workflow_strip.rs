//! The engineering workflow in the lead chat: a request is stored as written,
//! the design chat asks or proposes a contract, an independent chat reviews it
//! and the user approves the same version, all through one strip above the
//! composer (the orchestrator's shelf; never a second panel). Models only
//! propose, in tagged blocks the transcript hides from the first fragment;
//! the core records and checks everything. With the workflow off, nothing
//! here runs.
use super::orchestrator_panel::{OpenAgent, PlanError, text};
use super::*;
use crate::workflow::{
    gate,
    reply::{self, Expect, Failure, Reply},
};
use gpui::{App, rgb};
use traziel_core::workflow::{
    contract::Contract,
    flow::{self, MAX_AUTO_REVISIONS, Snapshot},
    phase::Phase,
    settings::{Role as DesignRole, RoleAssignment},
};

/// A design turn that runs in a chat of its own, because the role's harness
/// (or model) is not the lead chat's. The shell makes the chat.
#[derive(Clone, Debug)]
pub(crate) struct DesignTurn {
    pub role: DesignRole,
    pub assignment: RoleAssignment,
    /// Names the turn: a restart finds its chat instead of making another.
    pub key: String,
    /// What the model is told.
    pub prepared: String,
}

/// The user's request starts a run (the text exactly as typed). When the
/// design role has a chat of its own, its first turn rides along: the run
/// does not exist until the shell has recorded the request.
pub(crate) struct WorkflowStart(pub String, pub Option<DesignTurn>);
/// A later design turn in a chat of its own.
pub(crate) struct WorkflowDesign(pub DesignTurn);
/// The user answers a clarifying question, in their own words.
pub(crate) struct WorkflowAnswer {
    pub question: String,
    pub text: String,
}
/// A model's reply, already read: the core records it.
pub(crate) struct WorkflowReply(pub Reply);
pub(crate) struct WorkflowApprove(pub String);
/// The user declines this version of the contract, with the reason they gave.
pub(crate) struct WorkflowDecline {
    pub hash: String,
    pub reason: Option<String>,
}
/// The user answers a ticket that was handed to them (retry, resolved, cancel).
pub(crate) struct WorkflowResolve {
    pub ticket: String,
    /// When it was escalated: names the question this answers.
    pub at: u64,
    pub decision: traziel_core::workflow::ticket::Decision,
}
/// The user continues an imported run in this app.
pub(crate) struct WorkflowTakeOver;
/// Ask a chat the workflow made (reviewer, planner, designer) to reply again,
/// after a reply that could not be used.
pub(crate) struct WorkflowRetryReview(pub i64, pub String);
/// Make the chats that could not be made.
pub(crate) struct WorkflowRetryStart;

/// What the lead's running turn is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Turn {
    Design,
    Plan,
}

/// What Retry does after an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Retry {
    Turn(Turn),
    /// Ask the chat the workflow made for this action again.
    Chat(i64),
    /// Make the chat that could not be made.
    Start,
}

#[derive(Default)]
pub(crate) struct Ui {
    /// The shell has looked up this chat's run (there may be none).
    pub loaded: bool,
    pub snapshot: Option<Snapshot>,
    /// This chat was made by the workflow (reviewer, planner, worker).
    pub excluded: bool,
    pub turn: Option<Turn>,
    /// What the next launch tells the model instead of the user's text.
    pub prepared: Option<String>,
    pub error: Option<(PlanError, Retry)>,
    pub error_open: bool,
    /// Why the last action was refused, in words.
    pub notice: Option<String>,
    pub viewing: bool,
    pub findings_open: bool,
    /// A newer snapshot than this one is due before acting again.
    pub after: Option<u64>,
    /// The review chat, while it runs.
    pub reviewer: Option<i64>,
    /// A design turn was handed to the shell, which has not made its chat yet.
    pub designer_pending: bool,
    /// The chat of its own that writes the design, while it runs.
    pub designer: Option<i64>,
    /// The user asked for another revision after the automatic ones.
    pub forced: bool,
    /// What changed since the previous version is open on the card.
    pub changes_open: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Route {
    Normal,
    Answer(String),
    Start,
    Revise,
}

/// What a message typed now means. Before the shell has looked up the chat's
/// run it is an ordinary message; a finished run is followed by a new request.
pub(crate) fn route(loaded: bool, snapshot: Option<&Snapshot>) -> Route {
    if !loaded {
        return Route::Normal;
    }
    let Some(s) = snapshot else {
        return Route::Start;
    };
    if s.cancelled || s.phase >= Phase::Report {
        return Route::Start;
    }
    if s.phase >= Phase::Planning {
        return Route::Normal;
    }
    match s.open_question() {
        Some(q) => Route::Answer(q.id.clone()),
        None => Route::Revise,
    }
}

/// The design chat owes a contract: every question is answered and none was
/// drafted yet, or a reviewer failed the version and a correction is due.
pub(crate) fn owes_design(s: &Snapshot, forced: bool) -> bool {
    if s.cancelled || s.approved || s.open_question().is_some() {
        return false;
    }
    match s.phase {
        Phase::Request | Phase::Discovery => !s.questions.is_empty() && s.contract.is_none(),
        Phase::Spec => s.findings.is_some() && (forced || s.failed_reviews <= MAX_AUTO_REVISIONS),
        _ => false,
    }
}

/// One line for the goal: the first thing the work will do.
pub(crate) fn goal(contract: &Contract) -> String {
    contract
        .body()
        .will_do
        .iter()
        .chain(std::iter::once(&contract.request_text().to_owned()))
        .find_map(|line| line.lines().map(str::trim).find(|l| !l.is_empty()))
        .unwrap_or_default()
        .to_owned()
}

/// Profile, risk and counts, for the line under the goal.
pub(crate) fn summary(contract: &Contract) -> String {
    let body = contract.body();
    let mut parts = Vec::new();
    if let Some(class) = &body.spec.classification {
        parts.push(format!(
            "{} profile",
            format!("{:?}", class.profile).to_uppercase()
        ));
        parts.push(format!("{:?} risk", class.risk).to_lowercase());
    }
    let count =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    parts.push(count(
        body.requirements.len(),
        "requirement",
        "requirements",
    ));
    parts.push(count(
        body.spec.acceptance.len(),
        "acceptance criterion",
        "acceptance criteria",
    ));
    parts.push(format!("{} out of scope", body.out_of_scope.len()));
    parts.join(" · ")
}

/// The one stage the strip shows.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Stage {
    Hidden,
    Drafting,
    Question,
    Reviewing,
    Revising,
    Stuck,
    Declined,
    Approve,
    Planning,
}

pub(crate) fn stage(s: &Snapshot, designing: bool, forced: bool) -> Stage {
    if s.cancelled || s.phase >= Phase::Tickets {
        return Stage::Hidden;
    }
    if designing {
        return Stage::Drafting;
    }
    if s.open_question().is_some() {
        return Stage::Question;
    }
    match s.phase {
        Phase::Planning => Stage::Planning,
        Phase::Approval if s.contract.is_some() && s.reviewer.as_ref().is_some_and(|v| v.pass) => {
            Stage::Approve
        }
        Phase::SpecReview | Phase::Approval => Stage::Reviewing,
        Phase::Spec if s.findings.is_some() && owes_design(s, forced) => Stage::Revising,
        Phase::Spec if s.findings.is_some() => Stage::Stuck,
        Phase::Spec if s.contract.is_some() => Stage::Declined,
        _ => Stage::Hidden,
    }
}

impl Ui {
    pub(crate) fn visible(&self, designing: bool) -> bool {
        self.error.is_some()
            || self
                .snapshot
                .as_ref()
                .is_some_and(|s| stage(s, designing, self.forced) != Stage::Hidden)
    }
}

impl Conversation {
    /// The project's context while the workflow is on for this chat.
    fn workflow_context(&self, cx: &App) -> Option<std::sync::Arc<gate::Context>> {
        if self.workflow.excluded
            || self.is_remote()
            || self.settings.trazo.is_some()
            || self.settings.plan
            || self.settings.operator
            || self.settings.orchestrator
        {
            return None;
        }
        gate::context(&self.summary.cwd, cx)
    }

    pub(super) fn designing(&self) -> bool {
        (self.busy && self.workflow.turn == Some(Turn::Design))
            || self.workflow.designer_pending
            || self.workflow.designer.is_some()
    }

    /// Where the next design turn runs: in this chat when the role's harness
    /// and model are this chat's, otherwise in a chat of its own.
    fn design_seat(
        &self,
        ctx: &gate::Context,
        snapshot: Option<&Snapshot>,
        key: String,
        prepared: String,
    ) -> Option<DesignTurn> {
        let role = flow::design_role(snapshot);
        let assignment = flow::role_assignment(&ctx.resolved, role);
        let lead_model = self.model.as_deref().or(self.settings.model.as_deref());
        if flow::runs_in_lead(&assignment, &self.summary.provider, lead_model) {
            return None;
        }
        Some(DesignTurn {
            role,
            assignment,
            key,
            prepared,
        })
    }

    /// Whether sending `message` now would give it to a design chat, which
    /// takes the text only.
    pub(super) fn workflow_hands_off(&self, message: &str, cx: &App) -> bool {
        let Some(ctx) = self.workflow_context(cx) else {
            return false;
        };
        let snapshot = self.workflow.snapshot.as_ref();
        let snapshot = match route(self.workflow.loaded, snapshot) {
            Route::Start if snapshot.is_some() && message.trim_end().ends_with('?') => {
                return false;
            }
            Route::Start => None,
            Route::Revise => snapshot,
            _ => return false,
        };
        self.design_seat(&ctx, snapshot, String::new(), String::new())
            .is_some()
    }

    /// The design turn goes to its own chat: the shell makes it and reads its
    /// reply; this chat only shows that the contract is being prepared.
    fn hand_off_design(&mut self, turn: DesignTurn, cx: &mut Context<Self>) {
        self.workflow.after = Some(self.workflow.snapshot.as_ref().map_or(0, |s| s.seq));
        self.workflow.designer_pending = true;
        self.workflow.designer = None;
        self.workflow.error = None;
        self.workflow.notice = None;
        self.workflow.viewing = false;
        cx.emit(WorkflowDesign(turn));
        cx.notify();
    }

    /// What the user typed is part of this chat's history even when another
    /// chat writes the design: the row is shown and saved like any message.
    fn record_user_row(&mut self, text: &str, cx: &mut Context<Self>) {
        let start = self.transcript.read(cx).source_rows().len();
        let row = traziel_core::transcript::Row {
            role: "user".into(),
            text: text.to_owned(),
            first: true,
            sent_at: Some(traziel_core::time::now_ms()),
        };
        self.transcript
            .update(cx, |view, cx| view.patch(start, vec![row.clone()], cx));
        self.summary.has_messages = true;
        let (store, session) = (self.store.clone(), self.summary.id);
        cx.background_executor()
            .spawn(async move {
                let _ = locked(&store).and_then(|mut s| s.write_rows(session, start, &[row]));
            })
            .detach();
    }

    fn design_text(
        &self,
        ctx: &gate::Context,
        request: &str,
        snapshot: Option<&Snapshot>,
        feedback: Option<(&'static str, String)>,
        error: Option<String>,
    ) -> String {
        flow::design_prompt(&flow::DesignContext {
            request,
            project: &self.summary.cwd,
            answers: snapshot.map(Snapshot::answers).unwrap_or_default(),
            previous: snapshot.and_then(|s| s.contract.as_ref()),
            feedback,
            error,
            test_commands: ctx
                .resolved
                .test_commands
                .iter()
                .map(|c| c.command.clone())
                .collect(),
            references: ctx.references.clone(),
            template: Some(&ctx.template),
        })
    }

    /// An open question takes the next message as its answer, as written.
    pub(super) fn workflow_answer(&mut self, message: &str, cx: &mut Context<Self>) -> bool {
        if message.trim().is_empty() || self.workflow_context(cx).is_none() {
            return false;
        }
        let Route::Answer(question) = route(self.workflow.loaded, self.workflow.snapshot.as_ref())
        else {
            return false;
        };
        self.answer_question(question, message.to_owned(), cx);
        true
    }

    fn answer_question(&mut self, question: String, text: String, cx: &mut Context<Self>) {
        // The card goes with the answer; the history keeps what was said.
        if !self.busy {
            let asked = self.workflow.snapshot.as_ref().and_then(|s| {
                let asked = s.questions.iter().find(|q| q.id == question)?;
                Some(asked.text.clone())
            });
            let shown = asked.map_or_else(
                || text.clone(),
                |asked| traziel_core::transcript::answer::encode(&asked, &text),
            );
            self.record_user_row(&shown, cx);
        }
        self.workflow.after = Some(self.workflow.snapshot.as_ref().map_or(0, |s| s.seq));
        self.workflow.notice = None;
        cx.emit(WorkflowAnswer { question, text });
        cx.notify();
    }

    /// Before a typed message starts a turn: with the workflow on it begins
    /// (or changes) the request, and the model is told what the design role
    /// needs instead of the bare message.
    /// Returns whether the design turn went to a chat of its own, in which
    /// case this chat starts no turn.
    pub(super) fn workflow_prepare(&mut self, message: &str, cx: &mut Context<Self>) -> bool {
        self.workflow.prepared = None;
        self.workflow.turn = None;
        let Some(ctx) = self.workflow_context(cx) else {
            return false;
        };
        let route = match route(self.workflow.loaded, self.workflow.snapshot.as_ref()) {
            // "Is it finished?" after the end is about that run, not a new
            // request.
            Route::Start
                if self.workflow.snapshot.is_some() && message.trim_end().ends_with('?') =>
            {
                Route::Normal
            }
            other => other,
        };
        let expanded = self.completion.read(cx).prepare_prompt(message);
        let prepared = match route {
            Route::Start => {
                self.workflow.snapshot = None;
                self.workflow.after = Some(0);
                let prepared = self.design_text(&ctx, &expanded, None, None, None);
                let own = self.design_seat(&ctx, None, "design:start".into(), prepared.clone());
                let handed = own.is_some();
                self.workflow.designer_pending = handed;
                cx.emit(WorkflowStart(message.to_owned(), own));
                if handed {
                    // Before the row is recorded: titling names only an empty chat.
                    self.generate_title(message, cx);
                    self.record_user_row(message, cx);
                    self.workflow.error = None;
                    self.workflow.notice = None;
                    self.workflow.viewing = false;
                    self.workflow.forced = false;
                    cx.notify();
                    return true;
                }
                prepared
            }
            Route::Revise => {
                let snapshot = self.workflow.snapshot.clone();
                let request = snapshot
                    .as_ref()
                    .map(|s| s.request.clone())
                    .unwrap_or_default();
                let prepared = self.design_text(
                    &ctx,
                    &request,
                    snapshot.as_ref(),
                    Some(("The user asks for a change", expanded)),
                    None,
                );
                let key = format!("design:{}", snapshot.as_ref().map_or(0, |s| s.seq));
                if let Some(own) = self.design_seat(&ctx, snapshot.as_ref(), key, prepared.clone())
                {
                    self.record_user_row(message, cx);
                    self.hand_off_design(own, cx);
                    self.workflow.forced = false;
                    return true;
                }
                prepared
            }
            // An ordinary message of a run under way: the model is told where
            // the run really stands, so it never answers from memory.
            Route::Normal | Route::Answer(_) => {
                self.workflow.prepared = self
                    .workflow
                    .snapshot
                    .as_ref()
                    .filter(|s| !s.note.is_empty())
                    .map(|s| format!("{}\n\n{expanded}", s.note));
                return false;
            }
        };
        self.workflow.prepared = Some(prepared);
        self.workflow.turn = Some(Turn::Design);
        self.workflow.error = None;
        self.workflow.notice = None;
        self.workflow.viewing = false;
        self.workflow.forced = false;
        false
    }

    /// What the next launch sends to the provider, once.
    pub(super) fn take_workflow_prompt(&mut self) -> Option<String> {
        self.workflow.prepared.take()
    }

    /// A turn the workflow starts itself. The transcript shows `visible` as
    /// the app's own line; the model gets `prepared`.
    pub(crate) fn launch_workflow_turn(
        &mut self,
        visible: String,
        prepared: String,
        turn: Turn,
        cx: &mut Context<Self>,
    ) {
        if !self.history_ready() || self.stopping {
            self.defer_history_action(
                move |this, cx| this.launch_workflow_turn(visible, prepared, turn, cx),
                cx,
            );
            return;
        }
        self.workflow.prepared = Some(prepared);
        self.workflow.turn = Some(turn);
        self.workflow.error = None;
        self.workflow.notice = None;
        let internal = self.settings.internal_message;
        self.settings.internal_message = true;
        // Files waiting in the composer are not part of this turn.
        let composer = std::mem::take(&mut self.attachments);
        self.launch_prompt(visible, cx);
        self.attachments = composer;
        self.settings.internal_message = internal;
        cx.notify();
    }

    /// The turn ended: its reply is read for what it was asked to produce.
    /// An unusable reply is a short error with Retry, never an action.
    pub(super) fn finish_workflow_turn(&mut self, cx: &mut Context<Self>) {
        let Some(turn) = self.workflow.turn.take() else {
            return;
        };
        self.workflow.prepared = None;
        // A turn that failed has no reply to read: say what failed.
        if self.status != "Ready" {
            let failure = Failure {
                brief: "The turn failed".into(),
                detail: self.status.clone(),
            };
            self.fail_workflow(failure, Retry::Turn(turn));
            cx.notify();
            return;
        }
        let rows = self.transcript.read(cx).source_rows();
        let start = rows
            .iter()
            .rposition(|row| row.role == "user" || row.role == "mono-system");
        let text: String = rows[start.unwrap_or(0)..]
            .iter()
            .filter(|row| row.role == "assistant")
            .map(|row| row.text.as_str())
            .collect();
        let expect = match turn {
            Turn::Design => Expect::Design,
            Turn::Plan => Expect::Plan,
        };
        match reply::read(&text, expect) {
            Ok(reply) => {
                self.workflow.after = Some(self.workflow.snapshot.as_ref().map_or(0, |s| s.seq));
                cx.emit(WorkflowReply(reply));
            }
            Err(failure) => self.fail_workflow(failure, Retry::Turn(turn)),
        }
        cx.notify();
    }

    /// The turn was stopped: nothing it wrote is acted on.
    pub(super) fn cancel_workflow_turn(&mut self) {
        self.workflow.turn = None;
        self.workflow.prepared = None;
    }

    fn fail_workflow(&mut self, failure: Failure, retry: Retry) {
        self.workflow.after = None;
        self.workflow.designer_pending = false;
        self.workflow.designer = None;
        self.workflow.error_open = false;
        self.workflow.error = Some((
            PlanError {
                brief: failure.brief,
                detail: failure.detail,
            },
            retry,
        ));
    }

    pub(crate) fn set_workflow_failure(
        &mut self,
        failure: Failure,
        retry: Retry,
        cx: &mut Context<Self>,
    ) {
        self.fail_workflow(failure, retry);
        cx.notify();
    }

    /// A refusal from the core, shown beside the buttons that caused it.
    pub(crate) fn set_workflow_notice(&mut self, notice: Option<String>, cx: &mut Context<Self>) {
        self.workflow.after = None;
        self.workflow.notice = notice;
        cx.notify();
    }

    pub(crate) fn set_workflow_reviewer(&mut self, session: Option<i64>, cx: &mut Context<Self>) {
        if self.workflow.reviewer != session {
            self.workflow.reviewer = session;
            cx.notify();
        }
    }

    /// The chat that writes the design (`None` once its reply was read).
    pub(crate) fn set_workflow_designer(&mut self, session: Option<i64>, cx: &mut Context<Self>) {
        self.workflow.designer_pending = false;
        if self.workflow.designer != session {
            self.workflow.designer = session;
        }
        cx.notify();
    }

    pub(crate) fn set_workflow_excluded(&mut self) {
        self.workflow.excluded = true;
    }

    /// The shell looked up this chat's run. An older snapshot never replaces
    /// a newer one; a newer one releases the chat to act on it.
    pub(crate) fn set_workflow_snapshot(
        &mut self,
        snapshot: Option<Snapshot>,
        cx: &mut Context<Self>,
    ) {
        self.workflow.loaded = true;
        if let Some(snapshot) = snapshot {
            let current = self.workflow.snapshot.as_ref();
            if current.is_some_and(|c| c.run == snapshot.run && c.seq > snapshot.seq) {
                return;
            }
            if self
                .workflow
                .after
                .is_some_and(|after| snapshot.seq > after)
            {
                self.workflow.after = None;
            }
            if self.workflow.snapshot.as_ref() != Some(&snapshot) {
                self.workflow.notice = None;
            }
            self.workflow.snapshot = Some(snapshot);
        }
        self.workflow_continue(cx);
        cx.notify();
    }

    /// The design chat owes a reply: ask for it, once per state.
    fn workflow_continue(&mut self, cx: &mut Context<Self>) {
        if self.busy
            || self.stopping
            || self.workflow.after.is_some()
            || self.workflow.error.is_some()
            || self.workflow.designer_pending
            || self.workflow.designer.is_some()
        {
            return;
        }
        let (Some(ctx), Some(snapshot)) =
            (self.workflow_context(cx), self.workflow.snapshot.clone())
        else {
            return;
        };
        if !owes_design(&snapshot, self.workflow.forced) {
            return;
        }
        self.workflow.forced = false;
        let findings = snapshot.findings.clone();
        let visible = if findings.is_some() {
            "The review failed. Revising the contract."
        } else {
            "Answers recorded. Drafting the contract."
        };
        let prepared = self.design_text(
            &ctx,
            &snapshot.request,
            Some(&snapshot),
            findings.map(|f| ("The independent reviewer failed this version", f)),
            None,
        );
        let key = format!("design:{}", snapshot.seq);
        if let Some(own) = self.design_seat(&ctx, Some(&snapshot), key, prepared.clone()) {
            self.hand_off_design(own, cx);
            return;
        }
        self.launch_workflow_turn(visible.into(), prepared, Turn::Design, cx);
    }

    /// The approved contract is planned: SMALL in this chat, the rest in a
    /// planner chat the shell makes.
    pub(crate) fn start_plan_turn(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        let Some(contract) = self
            .workflow
            .snapshot
            .as_ref()
            .and_then(|s| s.contract.clone())
        else {
            return;
        };
        let mut prepared = flow::plan_prompt(&contract, "the tickets");
        if let Some(error) = error {
            prepared += &format!(
                "\nYour previous reply could not be used: {error}\nReply again with the plan block.\n"
            );
        }
        self.launch_workflow_turn("Planning the tickets.".into(), prepared, Turn::Plan, cx);
    }

    /// Retry after an error: the same ask, with what went wrong appended.
    pub(crate) fn retry_workflow(&mut self, cx: &mut Context<Self>) {
        let Some((error, retry)) = self.workflow.error.clone() else {
            return;
        };
        if self.busy || self.stopping {
            return;
        }
        self.workflow.error = None;
        self.workflow.error_open = false;
        match retry {
            Retry::Chat(session) => cx.emit(WorkflowRetryReview(session, error.detail)),
            Retry::Start => cx.emit(WorkflowRetryStart),
            Retry::Turn(Turn::Plan) => self.start_plan_turn(Some(error.detail), cx),
            Retry::Turn(Turn::Design) => {
                let (Some(ctx), snapshot) =
                    (self.workflow_context(cx), self.workflow.snapshot.clone())
                else {
                    return;
                };
                let request = snapshot
                    .as_ref()
                    .map(|s| s.request.clone())
                    .unwrap_or_else(|| {
                        self.transcript
                            .read(cx)
                            .last_prompt_text()
                            .unwrap_or_default()
                    });
                let feedback = snapshot
                    .as_ref()
                    .and_then(|s| s.findings.clone())
                    .map(|f| ("The independent reviewer failed this version", f));
                let prepared = self.design_text(
                    &ctx,
                    &request,
                    snapshot.as_ref(),
                    feedback,
                    Some(error.detail),
                );
                let key = format!("design:{}", snapshot.as_ref().map_or(0, |s| s.seq));
                if let Some(own) = self.design_seat(&ctx, snapshot.as_ref(), key, prepared.clone())
                {
                    self.hand_off_design(own, cx);
                    return;
                }
                self.launch_workflow_turn(
                    "Trying the proposal again.".into(),
                    prepared,
                    Turn::Design,
                    cx,
                );
            }
        }
        cx.notify();
    }

    // ----- the strip ------------------------------------------------------

    pub(super) fn workflow_card(
        &mut self,
        max: Pixels,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.workflow.visible(self.designing()) {
            return None;
        }
        let body = if let Some((error, retry)) = self.workflow.error.clone() {
            self.workflow_error(&error, retry, max, cx)
        } else {
            let snapshot = self.workflow.snapshot.clone()?;
            match stage(&snapshot, self.designing(), self.workflow.forced) {
                Stage::Hidden => return None,
                Stage::Drafting => self.workflow_drafting(cx),
                Stage::Planning => self.workflow_busy("Planning the tickets…"),
                Stage::Question => self.question_strip(&snapshot, max, cx),
                Stage::Reviewing => self.reviewing_strip(cx),
                Stage::Revising => self.findings_strip(&snapshot, false, max, cx),
                Stage::Stuck => self.findings_strip(&snapshot, true, max, cx),
                Stage::Declined => self.declined_strip(&snapshot),
                Stage::Approve => self.approval_card(&snapshot, max, cx),
            }
        };
        Some(
            composer_shelf::shelf("workflow-shelf")
                .debug_selector(|| "workflow-shelf".into())
                .child(
                    composer_shelf::card("workflow-card", self.classic_layout)
                        .role(Role::Group)
                        .aria_label("Engineering workflow")
                        .child(body),
                )
                .into_any_element(),
        )
    }

    /// The contract is being written; when another chat writes it, one click
    /// opens that chat.
    fn workflow_drafting(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let label = "Preparing the contract…";
        let mut row = Self::strip_row()
            .id("workflow-busy")
            .role(Role::Status)
            .aria_label(label)
            .child(
                div()
                    .size(px(16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(crate::session_mark::spinner(
                        "workflow-spinner",
                        crate::pulse::Rate::Half,
                    )),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_color(content(0.7))
                    .child(label),
            );
        if let Some(session) = self.workflow.designer {
            row = row.child(Self::button(
                "workflow-open-design",
                "Open chat",
                false,
                cx,
                move |_, window, cx| window.dispatch_action(Box::new(OpenAgent { session }), cx),
            ));
        }
        row.into_any_element()
    }

    /// The user's refusal, with their reason when they gave one, until the
    /// next version replaces it.
    fn declined_strip(&self, snapshot: &Snapshot) -> AnyElement {
        let (label, reason) = match &snapshot.declined {
            Some(declined) => (
                format!("You rejected v{}.", declined.version),
                declined.reason.clone(),
            ),
            None => ("Contract rejected.".to_owned(), None),
        };
        Self::strip_row()
            .id("workflow-declined")
            .debug_selector(|| "workflow-declined".into())
            .role(Role::Status)
            .aria_label(label.clone())
            .child(icon("share", 14.).flex_shrink_0().text_color(content(0.5)))
            .child(div().flex_shrink_0().text_color(content(0.7)).child(label))
            .child(
                div()
                    .id("workflow-declined-reason")
                    .debug_selector(|| "workflow-declined-reason".into())
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_color(content(0.55))
                    .child(match reason {
                        Some(reason) => format!("“{reason}”"),
                        None => "Say what to change in the message box.".into(),
                    }),
            )
            .into_any_element()
    }

    fn workflow_busy(&self, label: &'static str) -> AnyElement {
        Self::strip_row()
            .id("workflow-busy")
            .role(Role::Status)
            .aria_label(label)
            .child(
                div()
                    .size(px(16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(crate::session_mark::spinner(
                        "workflow-spinner",
                        crate::pulse::Rate::Half,
                    )),
            )
            .child(div().text_color(content(0.7)).child(label))
            .into_any_element()
    }

    fn workflow_error(
        &mut self,
        error: &PlanError,
        retry: Retry,
        max: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.workflow.error_open;
        let mut strip = div().flex().flex_col().child(
            Self::strip_row()
                .id("workflow-error")
                .role(Role::Alert)
                .aria_label(error.brief.clone())
                .child(
                    icon("circle-alert", 14.)
                        .flex_shrink_0()
                        .text_color(attention()),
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
                        "workflow-error-details",
                        text::DETAILS,
                        false,
                        cx,
                        |this, _, cx| {
                            this.workflow.error_open = !this.workflow.error_open;
                            cx.notify();
                        },
                    )
                    .aria_expanded(open),
                )
                .child(Self::button(
                    "workflow-retry",
                    text::RETRY,
                    true,
                    cx,
                    move |this, _, cx| {
                        let _ = retry;
                        this.retry_workflow(cx)
                    },
                ))
                .child(Self::button(
                    "workflow-dismiss-error",
                    text::DISMISS,
                    false,
                    cx,
                    |this, _, cx| {
                        this.workflow.error = None;
                        cx.notify();
                    },
                )),
        );
        if open {
            strip = strip.child(self.detail_text("workflow-error-detail", &error.detail, max));
        }
        strip.into_any_element()
    }

    fn detail_text(
        &self,
        id: &'static str,
        detail: &str,
        max: Pixels,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .max_h((max - px(ROW_HEIGHT)).max(px(48.)).min(px(160.)))
            .overflow_y_scroll()
            .py_1()
            .font_family(crate::fonts::mono())
            .text_size(px(12.))
            .line_height(px(18.))
            .text_color(content(0.65))
            .child(detail.to_owned())
    }

    fn question_strip(
        &mut self,
        snapshot: &Snapshot,
        _max: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(question) = snapshot.open_question().cloned() else {
            return div().into_any_element();
        };
        let asked = snapshot.questions.len();
        let at = snapshot
            .questions
            .iter()
            .position(|q| q.id == question.id)
            .map_or(1, |ix| ix + 1);
        let id = question.id.clone();
        let recommended = question.recommended.clone();
        div()
            .id("workflow-question")
            .role(Role::Group)
            .aria_label("Question")
            .flex()
            .flex_col()
            .py_1()
            .child(
                Self::strip_row()
                    .child(icon("circle-alert", 14.).flex_shrink_0().text_color(mark()))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(content(0.45))
                            .child(if asked > 1 {
                                format!("Question {at} of {asked}")
                            } else {
                                "Question".to_owned()
                            }),
                    )
                    .child(div().flex_1())
                    .child(Self::button(
                        "workflow-use-recommended",
                        "Use recommended",
                        true,
                        cx,
                        move |this, _, cx| {
                            this.answer_question(id.clone(), recommended.clone(), cx)
                        },
                    )),
            )
            .child(
                div()
                    .id("workflow-question-text")
                    .max_h(px(66.))
                    .overflow_y_scroll()
                    .text_color(content(0.85))
                    .child(question.text.clone()),
            )
            .child(
                div()
                    .py_1()
                    .text_color(content(0.5))
                    .child(format!("Recommended: {}", question.recommended))
                    .child(div().child("Type your own answer below and send it.")),
            )
            .into_any_element()
    }

    fn reviewing_strip(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let session = self.workflow.reviewer;
        let mut row = Self::strip_row()
            .id("workflow-reviewing")
            .role(Role::Status)
            .aria_label("Independent review")
            .child(
                div()
                    .size(px(16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(crate::session_mark::spinner(
                        "workflow-review-spinner",
                        crate::pulse::Rate::Half,
                    )),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_color(content(0.7))
                    .child("Independent review in progress…"),
            );
        if let Some(session) = session {
            row = row.child(Self::button(
                "workflow-open-review",
                "Open review",
                false,
                cx,
                move |_, window, cx| window.dispatch_action(Box::new(OpenAgent { session }), cx),
            ));
        }
        row.into_any_element()
    }

    /// A failed review: the findings stay one click away while the correction
    /// is written, or until the user decides what to do after the automatic
    /// revisions ran out.
    fn findings_strip(
        &mut self,
        snapshot: &Snapshot,
        stuck: bool,
        max: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.workflow.findings_open;
        let report = snapshot.findings.clone().unwrap_or_default();
        let label = if stuck {
            format!("The review failed {} times", snapshot.failed_reviews)
        } else {
            "The review failed. Preparing a corrected version…".to_owned()
        };
        let mut row = Self::strip_row()
            .id("workflow-findings")
            .role(Role::Alert)
            .aria_label(label.clone())
            .child(
                icon("circle-alert", 14.)
                    .flex_shrink_0()
                    .text_color(danger()),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_color(content(0.8))
                    .child(label),
            )
            .child(
                Self::button(
                    "workflow-findings-details",
                    text::DETAILS,
                    false,
                    cx,
                    |this, _, cx| {
                        this.workflow.findings_open = !this.workflow.findings_open;
                        cx.notify();
                    },
                )
                .aria_expanded(open),
            );
        if stuck {
            row = row.child(Self::button(
                "workflow-revise-again",
                "Revise again",
                true,
                cx,
                |this, _, cx| {
                    this.workflow.forced = true;
                    this.workflow_continue(cx);
                },
            ));
        }
        let mut strip = div().flex().flex_col().child(row);
        if open {
            strip = strip.child(self.detail_text("workflow-findings-detail", &report, max));
        }
        strip.into_any_element()
    }

    /// The decision card: what will be done, the profile and counts, the
    /// reviewer's verdict, and the buttons. The full contract opens in place,
    /// and so does what changed since the previous version.
    fn approval_card(
        &mut self,
        snapshot: &Snapshot,
        max: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(contract) = snapshot.contract.clone() else {
            return div().into_any_element();
        };
        let viewing = self.workflow.viewing;
        let changes_open = self.workflow.changes_open;
        let hash = contract.hash().to_owned();
        let verdict = snapshot
            .reviewer
            .as_ref()
            .map(|v| {
                format!(
                    "Independent review: {}",
                    if v.pass { "PASS" } else { "FAIL" }
                )
            })
            .unwrap_or_default();
        let changed = snapshot.change.as_ref().map(|change| {
            if change.sections.is_empty() {
                format!("Same terms as v{}.", change.from_version)
            } else if change.approved_before {
                format!(
                    "Changed since the version you approved (v{}): {}. Approve again to continue.",
                    change.from_version,
                    change.sections.join(", ")
                )
            } else {
                format!(
                    "Revised since v{}: {}.",
                    change.from_version,
                    change.sections.join(", ")
                )
            }
        });
        // The same identity approves as the one the button sends, so the gate
        // is judged where the click would be.
        let barred = approval_barred(&contract, flow::USER);
        let (decline, approve) = (hash.clone(), hash);
        let mut card = div()
            .id("workflow-approval")
            .role(Role::Group)
            .aria_label("Approve the contract")
            .flex()
            .flex_col()
            .child(
                Self::strip_row()
                    .child(icon("share", 14.).flex_shrink_0().text_color(mark()))
                    .child(
                        div()
                            .id("workflow-goal")
                            .debug_selector(|| "workflow-goal".into())
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_color(content(0.85))
                            .child(goal(&contract)),
                    ),
            );
        // Folded, the card keeps the counts and what changed in view; open,
        // they scroll with the contract so it gets the room.
        let mut facts = vec![
            div()
                .id("workflow-summary")
                .debug_selector(|| "workflow-summary".into())
                .pb_1()
                .text_color(content(0.5))
                .child(format!("{} · {verdict}", summary(&contract)))
                .into_any_element(),
        ];
        if let Some(changed) = changed {
            facts.push(
                div()
                    .id("workflow-changed")
                    .debug_selector(|| "workflow-changed".into())
                    .pb_1()
                    .text_color(attention())
                    .child(changed)
                    .into_any_element(),
            );
        }
        if !viewing {
            card = card.children(facts.drain(..));
        }
        if changes_open && let Some(change) = &snapshot.change {
            card = card.child(changes_view(change, max));
        }
        if let Some(reason) = &barred {
            card = card.child(
                div()
                    .id("workflow-approve-reason")
                    .debug_selector(|| "workflow-approve-reason".into())
                    .role(Role::Alert)
                    .pb_1()
                    .text_color(attention())
                    .child(reason.clone()),
            );
        }
        if let Some(notice) = self.workflow.notice.clone() {
            card = card.child(
                div()
                    .id("workflow-notice")
                    .role(Role::Alert)
                    .pb_1()
                    .text_color(danger())
                    .child(notice),
            );
        }
        let has_note = self.input.read(cx).has_message_text();
        let mut buttons = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap(px(6.))
            .pb_1()
            .child(
                Self::button(
                    "workflow-view-contract",
                    if viewing {
                        "Hide contract"
                    } else {
                        "View contract"
                    },
                    false,
                    cx,
                    |this, _, cx| {
                        this.workflow.viewing = !this.workflow.viewing;
                        cx.notify();
                    },
                )
                .aria_expanded(viewing),
            );
        if snapshot.change.is_some() {
            buttons = buttons.child(
                Self::button(
                    "workflow-view-changes",
                    if changes_open {
                        "Hide changes"
                    } else {
                        "View changes"
                    },
                    false,
                    cx,
                    |this, _, cx| {
                        this.workflow.changes_open = !this.workflow.changes_open;
                        cx.notify();
                    },
                )
                .aria_expanded(changes_open),
            );
        }
        buttons = buttons.child(Self::button(
            "workflow-reject",
            // What is typed in the message box becomes the reason.
            if has_note {
                "Reject with note"
            } else {
                "Reject"
            },
            false,
            cx,
            move |this, _, cx| {
                let reason = if this.input.read(cx).has_message_text() {
                    this.input
                        .update(cx, |input, cx| input.take(cx))
                        .filter(|text| !text.trim().is_empty())
                } else {
                    None
                };
                this.workflow.after = Some(this.workflow.snapshot.as_ref().map_or(0, |s| s.seq));
                cx.emit(WorkflowDecline {
                    hash: decline.clone(),
                    reason,
                });
            },
        ));
        let approve_label = approve_label(Some(snapshot));
        buttons = buttons.child(if let Some(reason) = barred {
            Self::button_off("workflow-approve", approve_label, reason)
        } else {
            Self::button(
                "workflow-approve",
                approve_label,
                true,
                cx,
                move |this, _, cx| {
                    this.workflow.after =
                        Some(this.workflow.snapshot.as_ref().map_or(0, |s| s.seq));
                    cx.emit(WorkflowApprove(approve.clone()));
                },
            )
        });
        card = card.child(buttons);
        if viewing {
            card = card.child(contract_view(&contract, facts, max));
        }
        card.into_any_element()
    }

    /// A button that cannot be pressed: dimmed, announced as disabled, and
    /// without a click handler.
    fn button_off(
        id: &'static str,
        label: &'static str,
        reason: String,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .role(Role::Button)
            .aria_label(format!("{label} (unavailable)"))
            .aria_description(reason)
            .flex_shrink_0()
            .h(px(24.))
            .px(px(8.))
            .rounded_md()
            .flex()
            .items_center()
            .text_size(px(12.))
            .bg(content(0.05))
            .text_color(content(0.3))
            .child(label)
    }
}

/// The user approved an earlier version that has since changed: the same
/// button now says so.
pub(crate) fn approve_label(snapshot: Option<&Snapshot>) -> &'static str {
    if snapshot
        .and_then(|s| s.change.as_ref())
        .is_some_and(|c| c.approved_before)
    {
        "Approve again"
    } else {
        "Approve"
    }
}

/// Why this identity cannot approve this version, if it cannot: the author
/// never approves their own contract. The core refuses it too; the card says
/// so before the click.
pub(crate) fn approval_barred(contract: &Contract, approver: &str) -> Option<String> {
    (contract.author() == approver).then(|| {
        "You wrote this version, so you cannot approve it. Ask for a revision that someone else can approve.".to_owned()
    })
}

/// The added (`+`) and removed (`-`) rule lines, without the unchanged ones.
pub(crate) fn changed_lines(change: &flow::Change) -> Vec<String> {
    change
        .rules
        .iter()
        .filter(|line| matches!(line.chars().next(), Some('+' | '-')))
        .cloned()
        .collect()
}

/// What changed since the previous version, as short as it can be: the
/// sections and the rule lines (`-` removed, `+` added).
fn changes_view(change: &flow::Change, max: Pixels) -> AnyElement {
    let mut view = div()
        .id("workflow-changes")
        .debug_selector(|| "workflow-changes".into())
        .max_h((max - px(ROW_HEIGHT * 3.5)).max(px(72.)).min(px(160.)))
        .overflow_y_scroll()
        .pb_1()
        .text_size(px(12.))
        .line_height(px(18.))
        .child(div().text_color(content(0.6)).child(format!(
            "Since v{}: {}",
            change.from_version,
            change.sections.join(", ")
        )));
    let lines = changed_lines(change);
    view = view.child(
        div()
            .font_family(crate::fonts::mono())
            .children(if lines.is_empty() {
                vec![
                    div()
                        .text_color(content(0.5))
                        .child("The rules did not change."),
                ]
            } else {
                lines
                    .into_iter()
                    .map(|line| {
                        let color = if line.starts_with('+') {
                            positive()
                        } else {
                            danger()
                        };
                        div().text_color(color).child(line)
                    })
                    .collect()
            }),
    );
    view.into_any_element()
}

const ROW_HEIGHT: f32 = 32.;

/// The whole contract, in plain language: what, how it is checked, what is
/// left out, the requirements and acceptance criteria. What changed since the
/// previous version has its own button on the card.
fn contract_view(contract: &Contract, facts: Vec<AnyElement>, max: Pixels) -> AnyElement {
    let body = contract.body();
    let heading = |label: &'static str| {
        div()
            .pt_2()
            .text_size(px(11.))
            .text_color(content(0.45))
            .child(label)
    };
    let lines = |items: Vec<String>| {
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(items.into_iter().map(|line| {
                div()
                    .flex()
                    .gap(px(6.))
                    .text_color(content(0.8))
                    .child(div().flex_shrink_0().text_color(content(0.4)).child("•"))
                    .child(div().min_w_0().flex_1().child(line))
            }))
    };
    let mut view = div()
        .id("workflow-contract")
        .debug_selector(|| "workflow-contract".into())
        .max_h((max - px(ROW_HEIGHT * 3.5)).max(px(96.)))
        .overflow_y_scroll()
        .pb_2()
        .text_size(px(12.))
        .line_height(px(18.))
        .child(heading("What will be done"))
        .child(lines(body.will_do.clone()))
        .child(heading("How it will be checked"))
        .child(lines(body.how_checked.clone()))
        .child(heading("Out of scope"))
        .child(lines(if body.out_of_scope.is_empty() {
            vec!["Nothing is listed.".into()]
        } else {
            body.out_of_scope.clone()
        }))
        .child(heading("Requirements"))
        .child(lines(
            body.requirements
                .iter()
                .map(|r| format!("{}  {}", r.id, r.text))
                .collect(),
        ));
    if !body.spec.acceptance.is_empty() {
        view = view.child(heading("Acceptance criteria")).child(lines(
            body.spec
                .acceptance
                .iter()
                .map(|a| {
                    format!(
                        "{} ({}): given {}, when {}, then {}",
                        a.id,
                        a.requirements.join(", "),
                        a.given,
                        a.when,
                        a.then
                    )
                })
                .collect(),
        ));
    }
    if !contract.rules().is_empty() {
        view = view.child(heading("Rules")).child(lines(
            contract
                .rules()
                .iter()
                .map(|r| format!("{}  {}", r.id, r.text))
                .collect(),
        ));
    }
    view = view.child(div().pt_2().children(facts)).child(
        div()
            .text_size(px(11.))
            .text_color(content(0.4))
            .child(format!(
                "Version {} · {} · template {} v{}",
                contract.version(),
                contract.hash(),
                contract.template().id,
                contract.template().version
            )),
    );
    view.into_any_element()
}

// Strong tones for light themes: the pale ones of dark themes disappear there.
fn attention() -> gpui::Hsla {
    if crate::theme::is_light() {
        rgb(0xb45309).into()
    } else {
        rgb(0xfbbf24).into()
    }
}

fn danger() -> gpui::Hsla {
    if crate::theme::is_light() {
        rgb(0xb91c1c).into()
    } else {
        rgb(0xf87171).into()
    }
}

fn positive() -> gpui::Hsla {
    if crate::theme::is_light() {
        rgb(0x047857).into()
    } else {
        rgb(0x34d399).into()
    }
}

fn mark() -> gpui::Hsla {
    if crate::theme::is_light() {
        rgb(0xa21caf).into()
    } else {
        tint(FUCHSIA_300, 0.8)
    }
}
