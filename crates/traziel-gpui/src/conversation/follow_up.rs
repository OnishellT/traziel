//! Composer.tsx / MessageQueue.tsx's durable follow-ups and saved user draft.
use super::*;
use traziel_core::follow_up::{Message, State};

#[derive(Default)]
pub(super) struct FollowUps {
    pub state: State,
    pub motion: super::composer_shelf::Motion,
    pub persisted: u64,
    pub sending: Option<String>,
    pub requested: Option<String>,
    pub continuations: std::collections::VecDeque<String>,
    pub resuming: bool,
    pub ready: bool,
    pub draft_selected: bool,
    pub edit: Option<QueueEdit>,
    /// Why the last button pressed on a row could not act yet: `(message, reason)`.
    pub notice: Option<(String, SharedString)>,
    /// The long message shown in full.
    pub expanded: Option<String>,
}
/// A row shows this much of its message; the rest opens on demand.
const ROW_CHARS: usize = 160;
/// Laying out more than this on every frame would slow the chat down.
const OPEN_CHARS: usize = 6_000;

/// The first characters of a message on one line, and whether there is more
/// to see than a row holds.
fn row_text(label: &str) -> (String, bool) {
    let mut out = String::new();
    let mut chars = 0;
    for word in label.split_whitespace() {
        if chars > 0 {
            out.push(' ');
            chars += 1;
        }
        for c in word.chars() {
            if chars == ROW_CHARS {
                out.push('\u{2026}');
                return (out, true);
            }
            out.push(c);
            chars += 1;
        }
    }
    let long = chars > 80 || label.trim().contains('\n');
    (out, long)
}
pub(super) struct QueueEdit {
    id: String,
    input: Entity<input::Input>,
    _submit: Subscription,
}

impl Conversation {
    pub(super) fn draft_active(&self, cx: &gpui::App) -> bool {
        self.follow_ups.draft_selected
            || traziel_core::composer::consume_command(&self.input.read(cx).content, "draft")
                .is_some()
    }
    pub(super) fn message(
        &mut self,
        text: String,
        attachments: Vec<std::path::PathBuf>,
        mode: Option<String>,
        cx: &gpui::App,
    ) -> Message {
        static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let prepared = self.completion.read(cx).prepare_prompt(&text);
        Message {
            prepared_prompt: (prepared != text).then_some(prepared),
            id: format!(
                "composer-{}-{}-{}",
                self.summary.id,
                traziel_core::time::now_ms(),
                SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ),
            text,
            attachments,
            mode,
            ..Default::default()
        }
    }
    pub(super) fn save_follow_ups(&mut self, cx: &mut Context<Self>) {
        self.follow_ups.state.revision += 1;
        let mut snapshot = self.follow_ups.state.clone();
        let revision = snapshot.revision;
        let store = self.store.clone();
        let id = self.summary.id;
        let work = cx.background_executor().spawn(async move {
            let directory = locked(&store)?.data_dir().map(Path::to_path_buf);
            snapshot.retain_attachments(id, directory.as_deref())?;
            locked(&store)?.save_follow_ups(id, &snapshot)?;
            Ok::<_, String>(snapshot)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(snapshot) => {
                        if this.follow_ups.state.revision == revision {
                            this.follow_ups.state = snapshot;
                            let draft = this.follow_ups.state.draft.clone();
                            this.transcript
                                .update(cx, |view, cx| view.set_saved_draft(draft, cx));
                        }
                        this.follow_ups.persisted = this.follow_ups.persisted.max(revision);
                        this.pump_follow_ups(cx);
                    }
                    Err(error) if this.follow_ups.state.revision == revision => {
                        this.follow_ups.state.paused = true;
                        this.status = format!("Could not save messages: {error}");
                        if let Some(head) = this.follow_ups.state.messages.first_mut() {
                            head.error = Some(this.status.clone());
                        }
                    }
                    Err(_) => {}
                }
                cx.emit(SessionChanged);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    pub(super) fn enqueue_follow_up(
        &mut self,
        prompt: String,
        mode: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.enqueue_follow_up_inverted(prompt, mode, false, cx);
    }
    /// Whether a plain follow-up sent now steers the turn rather than queuing;
    /// `invert` flips the preference, as Cmd+Enter does.
    pub(super) fn steers_follow_up(&self, invert: bool, cx: &gpui::App) -> bool {
        let prefers_steer = cx
            .try_global::<crate::settings::Preferences>()
            .is_none_or(|prefs| prefs.follow_up == "steer");
        // Once the agent has answered and only background work is left, which
        // may never end (a dev server), queuing would park the message behind
        // it, so hand it to the agent now.
        (prefers_steer != invert || !self.background.tasks.is_empty())
            && Kind::from_id(&self.summary.provider).can_steer()
    }
    /// `invert` flips the follow-up preference for this message (Cmd+Enter).
    pub(super) fn enqueue_follow_up_inverted(
        &mut self,
        prompt: String,
        mode: Option<String>,
        invert: bool,
        cx: &mut Context<Self>,
    ) {
        let attachments = std::mem::take(&mut self.attachments);
        let mut message = self.message(prompt, attachments, mode, cx);
        message.steer = message.can_steer() && self.steers_follow_up(invert, cx);
        if invert && self.busy && message.steer {
            self.follow_ups.requested = Some(message.id.clone());
        }
        self.follow_ups.motion.insert(
            &message.id,
            self.follow_ups.state.messages.is_empty(),
            !cx.reduce_motion(),
        );
        self.follow_ups.state.messages.push(message);
        self.save_follow_ups(cx);
    }
    pub(super) fn save_message_draft(&mut self, cx: &mut Context<Self>) {
        if self.is_remote() {
            self.remote_save_draft(cx);
            return;
        }
        if self.needs_history_restore() {
            self.defer_history_action(|this, cx| this.save_message_draft(cx), cx);
            return;
        }
        if self.busy
            || self.follow_ups.state.draft.is_some()
            || !self.loaded
            || self.attaching
            || self.input.read(cx).is_composing()
        {
            return;
        }
        let raw = self.input.read(cx).content.to_string();
        let text = traziel_core::composer::consume_command(&raw, "draft")
            .unwrap_or(&raw)
            .to_owned();
        if text.trim().is_empty() && self.attachments.is_empty() {
            return;
        }
        self.input.update(cx, |i, cx| i.set_text(String::new(), cx));
        let attachments = std::mem::take(&mut self.attachments);
        let mut message = self.message(text, attachments, None, cx);
        message.at = self.transcript.read(cx).source_rows().len();
        if self.summary.title.starts_with("New ") {
            self.summary.title = message
                .label()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(42)
                .collect();
            let (store, id, title) = (
                self.store.clone(),
                self.summary.id,
                self.summary.title.clone(),
            );
            cx.background_executor()
                .spawn(async move {
                    let _ = locked(&store).and_then(|s| s.title(id, &title));
                })
                .detach();
        }
        if !self.summary.has_messages {
            self.composer_motion.capture(self.composer_anchor.get());
        }
        self.summary.has_messages = true;
        self.follow_ups.draft_selected = false;
        self.settings.plan = false;
        self.settings.operator = false;
        self.settings.orchestrator = false;
        self.save_settings(cx);
        self.follow_ups.state.draft = Some(message.clone());
        self.transcript
            .update(cx, |view, cx| view.introduce_saved_draft(message, cx));
        self.completion
            .update(cx, |completion, cx| completion.dismiss(cx));
        self.save_follow_ups(cx);
        cx.emit(SessionChanged);
    }
    pub(super) fn draft_action(&mut self, send: bool, cx: &mut Context<Self>) {
        if self.is_remote() {
            self.remote_draft_action(send, cx);
            return;
        }
        if self.needs_history_restore() {
            self.defer_history_action(move |this, cx| this.draft_action(send, cx), cx);
            return;
        }
        if send && (!self.loaded || self.preparing_worktree) {
            return;
        }
        let Some(mut message) = self.follow_ups.state.draft.take() else {
            return;
        };
        if send {
            message.steer = cx
                .try_global::<crate::settings::Preferences>()
                .is_none_or(|prefs| prefs.follow_up == "steer")
                && Kind::from_id(&self.summary.provider).can_steer();
            if !self.busy {
                self.follow_ups.requested = Some(message.id.clone());
            }
            self.follow_ups.motion.insert(
                &message.id,
                self.follow_ups.state.messages.is_empty(),
                !cx.reduce_motion(),
            );
            self.follow_ups.state.messages.push(message);
        }
        self.summary.has_messages = !self.transcript.read(cx).source_rows().is_empty() || send;
        self.transcript
            .update(cx, |view, cx| view.set_saved_draft(None, cx));
        self.save_follow_ups(cx);
        cx.emit(SessionChanged);
    }
    pub(super) fn follow_up_delivered(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.follow_ups.sending.as_deref() == Some(id) {
            self.follow_ups.sending = None;
        }
        if self.follow_ups.requested.as_deref() == Some(id) {
            self.follow_ups.requested = None;
        }
        self.follow_ups
            .continuations
            .retain(|message| message != id);
        if self.follow_ups.requested.is_none() {
            self.follow_ups.requested = self.follow_ups.continuations.front().cloned();
        }
        self.follow_ups.notice = None;
        let before = self.follow_ups.state.messages.len();
        self.follow_ups
            .state
            .messages
            .retain(|message| message.id != id);
        if before != self.follow_ups.state.messages.len() {
            self.save_follow_ups(cx);
        }
    }
    pub(super) fn fail_follow_up(&mut self, id: &str, error: String, cx: &mut Context<Self>) {
        if let Some(message) = self
            .follow_ups
            .state
            .messages
            .iter_mut()
            .find(|m| m.id == id)
        {
            message.error = Some(error);
            self.follow_ups.state.paused = true;
            if self
                .follow_ups
                .continuations
                .iter()
                .any(|message| message == id)
            {
                self.follow_ups.continuations.clear();
            }
            if self.follow_ups.sending.as_deref() == Some(id) {
                self.follow_ups.sending = None;
            }
            if self.follow_ups.requested.as_deref() == Some(id) {
                self.follow_ups.requested = None;
            }
            self.save_follow_ups(cx);
        }
    }
    pub(super) fn pump_follow_ups(&mut self, cx: &mut Context<Self>) {
        if self.editing_last_turn.pending() || self.stopping {
            return;
        }
        if !self.history_ready() {
            // Persistence callbacks can arrive while a hidden history reloads.
            // The load completion pumps the durable queue after restoring rows.
            return;
        }
        if self.settings.usage_limit.is_some()
            || self.settings.worktree_removed
            || self.account_switching
            || self.settings.trazo.is_some()
            || !self.loaded
            || self.preparing_worktree
            || (self.follow_ups.state.paused && self.follow_ups.requested.is_none())
            || self.follow_ups.sending.is_some()
            || self.follow_ups.resuming
            || self.follow_ups.persisted < self.follow_ups.state.revision
        {
            return;
        }
        let message = self
            .follow_ups
            .requested
            .as_ref()
            .and_then(|id| self.follow_ups.state.messages.iter().find(|m| &m.id == id))
            .or_else(|| {
                self.busy
                    .then(|| self.follow_ups.state.messages.iter().find(|m| m.steer))
                    .flatten()
            })
            .or_else(|| self.follow_ups.state.messages.first());
        let Some(message) = message.cloned() else {
            return;
        };
        if self
            .follow_ups
            .edit
            .as_ref()
            .is_some_and(|edit| edit.id == message.id)
        {
            return;
        }
        if self.busy {
            let requested = self.follow_ups.requested.as_deref() == Some(message.id.as_str());
            if self.settings.pending_provider_switch.is_some() {
                if requested {
                    self.stop(cx);
                    self.follow_ups.requested = Some(message.id.clone());
                    self.follow_ups.continuations.push_back(message.id);
                }
                return;
            }
            if !message.steer
                || !Kind::from_id(&self.summary.provider).can_steer()
                || !message.can_steer()
                || !self.follow_ups.ready
                || (!requested
                    && self
                        .questions
                        .iter()
                        .any(|(card, _)| card.read(cx).blocks_steering()))
            {
                return;
            }
            if let Some(controls) = &self.controls {
                if controls
                    .send(Control {
                        id: message.id.clone(),
                        decision: Decision::Steer(message.clone()),
                    })
                    .is_ok()
                {
                    self.follow_ups.sending = Some(message.id);
                } else {
                    self.fail_follow_up(
                        &message.id,
                        "The provider disconnected before accepting this message".into(),
                        cx,
                    );
                }
            }
        } else {
            if self.settings.new_worktree && self.settings.worktree_cwd.is_none() {
                self.prepare_worktree(cx);
                return;
            }
            self.follow_ups.sending = Some(message.id.clone());
            let message_id = message.id.clone();
            self.settings.trazo_message_id = Some(message.id.clone());
            self.launch_message(message, cx);
            self.settings.trazo_message_id = None;
            if !self.busy {
                self.fail_follow_up(&message_id, self.status.clone(), cx);
            }
        }
        cx.notify();
    }
    /// Starts `message` with its own one-shot mode, attachments and prompt.
    /// The user's next composer selection must not change a message already
    /// queued, and the message must not take the composer's.
    pub(super) fn launch_message(&mut self, message: Message, cx: &mut Context<Self>) {
        let previous = (
            self.settings.plan,
            self.settings.operator,
            self.settings.orchestrator,
        );
        self.settings.plan = message.mode.as_deref() == Some("plan");
        self.settings.operator = message.mode.as_deref() == Some("operator");
        self.settings.orchestrator = message.mode.as_deref() == Some("orchestrator");
        self.planning_orchestration = self.settings.orchestrator;
        self.orchestration.plan = None;
        self.orchestration.error = None;
        let composer_attachments = std::mem::take(&mut self.attachments);
        self.settings.attachments = message.attachments;
        let previous_prepared = self.settings.prepared_prompt.take();
        self.settings.prepared_prompt = message.prepared_prompt;
        self.launch_prompt(message.text, cx);
        self.settings.prepared_prompt = previous_prepared;
        self.attachments = composer_attachments;
        self.settings.attachments.clear();
        (
            self.settings.plan,
            self.settings.operator,
            self.settings.orchestrator,
        ) = previous;
    }
    fn resume_queue(&mut self, cx: &mut Context<Self>) {
        if self.stopping {
            self.defer_history_action(|this, cx| this.resume_queue(cx), cx);
            return;
        }
        if !self.follow_ups.state.paused || self.follow_ups.state.messages.is_empty() {
            return;
        }
        let interrupted = self.settings.usage_limit.is_some()
            || self.unfinished().is_some()
            || self
                .transcript
                .read(cx)
                .source_rows()
                .last()
                .is_some_and(|row| row.role == "error");
        if self.busy || !interrupted {
            // Nothing to take up: a turn is running or the last one ended
            // well, so only the messages are tried again.
            self.follow_ups.state.paused = false;
            for message in &mut self.follow_ups.state.messages {
                message.error = None;
            }
            self.save_follow_ups(cx);
            return;
        }
        // Resume the interrupted provider turn before releasing its outbox,
        // matching App.tsx's queueStatus = "resuming" continuation.
        self.follow_ups.resuming = true;
        self.launch_own_prompt(CONTINUE.into(), cx);
        if !self.busy {
            self.follow_ups.resuming = false;
            if let Some(why) = self.queue_hold() {
                self.queue_notice(None, why, cx);
            }
        }
        cx.notify();
    }
    /// What holds every queued message back now, when the chat itself does.
    fn queue_hold(&self) -> Option<&'static str> {
        if self.settings.usage_limit.is_some() {
            Some("Out of quota. It is sent when this chat resumes.")
        } else if self.settings.worktree_removed {
            Some("Its worktree was deleted. Select another one to send it.")
        } else if self.account_switching {
            Some("The account is being changed. It is sent after that.")
        } else if self.preparing_worktree {
            Some("The worktree is being prepared. It is sent after that.")
        } else if !self.loaded || !self.history_ready() {
            Some("The conversation is loading. It is sent after that.")
        } else {
            None
        }
    }
    /// Says on the row (or on the first one) why a button did nothing yet.
    fn queue_notice(&mut self, id: Option<&str>, why: &'static str, cx: &mut Context<Self>) {
        let first = self.follow_ups.state.messages.first();
        if let Some(id) = id.or(first.map(|m| m.id.as_str())) {
            self.follow_ups.notice = Some((id.to_owned(), why.into()));
            cx.notify();
        }
    }
    fn steer_queued(&mut self, id: &str, cx: &mut Context<Self>) {
        self.follow_ups.notice = None;
        if self.follow_ups.sending.as_deref() == Some(id) {
            return self.queue_notice(Some(id), SENDING, cx);
        }
        let hold = self.queue_hold();
        let busy = self.busy;
        let Some(message) = self
            .follow_ups
            .state
            .messages
            .iter_mut()
            .find(|m| m.id == id)
        else {
            return;
        };
        if !message.can_steer() && busy {
            let why = "It starts a turn of its own, so it is sent when this one ends.";
            return self.queue_notice(Some(id), why, cx);
        }
        message.steer = true;
        message.error = None;
        self.follow_ups.requested = Some(id.to_owned());
        self.save_follow_ups(cx);
        if let Some(why) = hold {
            self.queue_notice(Some(id), why, cx);
        }
    }
    fn remove_queued(&mut self, id: &str, cx: &mut Context<Self>) {
        self.follow_ups.notice = None;
        if self.follow_ups.sending.as_deref() == Some(id) {
            return self.queue_notice(Some(id), SENDING, cx);
        }
        self.follow_ups.state.messages.retain(|m| m.id != id);
        self.follow_ups.continuations.retain(|m| m != id);
        if self.follow_ups.requested.as_deref() == Some(id) {
            self.follow_ups.requested = self.follow_ups.continuations.front().cloned();
        }
        self.save_follow_ups(cx);
    }
    fn edit_queued(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.follow_ups.notice = None;
        if self.follow_ups.sending.as_ref() == Some(&id) {
            return self.queue_notice(Some(&id), SENDING, cx);
        }
        // Another message being edited is saved first, never dropped.
        self.finish_queue_edit(true, window, cx);
        if self.follow_ups.edit.is_some() {
            return;
        }
        let Some(message) = self
            .follow_ups
            .state
            .messages
            .iter()
            .find(|message| message.id == id)
        else {
            return;
        };
        let text = message.text.clone();
        let input = cx.new(|cx| {
            let mut input = input::Input::queued_message(cx);
            input.set_text(text, cx);
            input
        });
        let submit = cx.subscribe_in(
            &input,
            window,
            |this, _, _: &input::Submitted, window, cx| this.finish_queue_edit(true, window, cx),
        );
        window.focus(&input.focus_handle(cx), cx);
        self.follow_ups.edit = Some(QueueEdit {
            id,
            input,
            _submit: submit,
        });
        cx.notify();
    }
    fn finish_queue_edit(&mut self, save: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = &self.follow_ups.edit else {
            return;
        };
        let id = edit.id.clone();
        if edit.input.read(cx).is_composing() {
            let why = "Finish the character being typed first.";
            return self.queue_notice(Some(&id), why, cx);
        }
        let mut empty = false;
        if save {
            let text = edit.input.read(cx).content.to_string();
            let prepared = self.completion.read(cx).prepare_prompt(&text);
            if let Some(message) = self
                .follow_ups
                .state
                .messages
                .iter_mut()
                .find(|m| m.id == edit.id)
            {
                empty = text.trim().is_empty() && message.attachments.is_empty();
                if !empty {
                    message.replace_text(text, prepared);
                    message.error = None;
                }
            }
        }
        if empty {
            let why = "A message needs some text. Write it, or cancel and remove it.";
            return self.queue_notice(Some(&id), why, cx);
        }
        self.follow_ups.notice = None;
        self.follow_ups.edit = None;
        window.focus(&self.input.focus_handle(cx), cx);
        if save {
            self.save_follow_ups(cx);
        } else {
            self.pump_follow_ups(cx);
        }
        cx.notify();
    }
    pub(super) fn message_queue(
        &self,
        cap: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let width = self.composer_anchor.get().map(|bounds| bounds.size.width);
        self.follow_ups.motion.retain(
            self.follow_ups
                .state
                .messages
                .iter()
                .map(|message| message.id.as_str()),
            !cx.reduce_motion() && width.is_some(),
        );
        if self.follow_ups.state.messages.is_empty() {
            return div().into_any_element();
        }
        let card_width = (width.unwrap_or_default() - px(16.)).max(px(0.));
        let row_width = (card_width - px(22.)).max(px(0.));
        let failed = self
            .follow_ups
            .state
            .messages
            .iter()
            .any(|m| m.error.is_some());
        let paused = if failed {
            "A message couldn't be sent"
        } else if self.settings.usage_limit.is_some() {
            "Queue waits: out of quota"
        } else if self.unfinished() == Some(super::accounts::Unfinished::Closed) {
            "Queue paused: the app closed during a reply"
        } else {
            "Queue paused because you interrupted"
        };
        let hold = self.queue_hold();
        let card = composer_shelf::card("message-queue-card", self.classic_layout)
            .when(self.follow_ups.state.paused && !self.follow_ups.resuming, |d| d.child(
                div().h(px(28.)).flex().items_center().gap_2().border_b_1().border_color(content(0.1))
                    .child(icon("queue-pause", 14.))
                    .child(div().flex_1().min_w_0().truncate().child(paused))
                    .child(queue_button("queue-resume", if failed { "Retry queue" } else { "Resume queue" }, "queue-play").w_auto().px(px(6.)).gap(px(6.)).child(if failed { "Retry" } else { "Resume" }).on_click(cx.listener(|this, _, _, cx| this.resume_queue(cx))))
            ))
            .children(self.follow_ups.state.messages.iter().enumerate().map(|(index, message)| {
                let id = message.id.clone();
                let editing = self.follow_ups.edit.as_ref().filter(|edit| edit.id == id);
                let sending = self.follow_ups.sending.as_ref() == Some(&id);
                let requested = self.follow_ups.requested.as_ref() == Some(&id);
                let label = message.label();
                let (line, long) = row_text(&label);
                let long = long || message.error.as_ref().is_some_and(|e| e.chars().count() > 80);
                // The buttons stay in reach: the text scrolls, not the row.
                let reading = px(168.).min((cap - px(64.)).max(px(48.)));
                let open = long && self.follow_ups.expanded.as_ref() == Some(&id);
                let note = self
                    .follow_ups
                    .notice
                    .as_ref()
                    .filter(|(on, _)| *on == id)
                    .map(|(_, why)| why.clone())
                    .or_else(|| match hold {
                        _ if sending => Some(SENDING.into()),
                        None if requested && !self.follow_ups.state.paused => {
                            Some("Sent as soon as the agent can take it.".into())
                        }
                        _ => None,
                    });
                div()
                    .id(SharedString::from(format!("queued-{id}")))
                    .role(Role::Group)
                    .aria_label(format!("Queued message: {line}"))
                    .min_h(px(32.))
                    .flex()
                    .map(|d| if open { d.items_start() } else { d.items_center() })
                    .gap(px(10.))
                    .when(index > 0, |d| d.border_t_1().border_color(content(0.05)))
                    .child(icon("queue-list", 14.).text_color(content(0.35)).when(open, |d| d.mt(px(6.))))
                    .map(|row| if let Some(edit) = editing {
                        row.child(
                            div().flex_1().min_w_0().flex().flex_col().gap(px(2.)).py(px(2.))
                                .child(div().px(px(6.)).py(px(2.)).rounded_md().border_1().border_color(content(0.3)).bg(content(0.05)).on_action(cx.listener(|this, _: &crate::shell::DismissMenu, window, cx| { this.finish_queue_edit(false, window, cx); cx.stop_propagation(); })).child(edit.input.clone()))
                                .children(note.map(queue_note)),
                        )
                        .child(queue_button("queue-save", "Save queued message", "check").on_click(cx.listener(|this, _, window, cx| this.finish_queue_edit(true, window, cx))))
                        .child(queue_button("queue-cancel", "Cancel queued message edit", "close").on_click(cx.listener(|this, _, window, cx| this.finish_queue_edit(false, window, cx))))
                    } else {
                        let (steer, edit, remove, toggle) = (id.clone(), id.clone(), id.clone(), id);
                        let dim = if sending { 0.4 } else { 1. };
                        row.child(
                            div().flex_1().min_w_0().py_1()
                                .child(
                                    div().id("queued-message-text").role(Role::Label).aria_label(line.clone()).text_color(content(0.75))
                                        .map(|d| if open {
                                            d.max_h(reading).overflow_y_scroll().whitespace_normal().child(open_text(&label))
                                        } else {
                                            d.truncate().child(line)
                                        }),
                                )
                                .when_some(message.error.clone(), |d, error| d.child(div().id("queue-error").role(Role::Alert).text_color(gpui::rgb(0xf87171)).when(!open, |d| d.truncate()).child(if open { open_text(&error) } else { row_text(&error).0 })))
                                .children(note.map(queue_note)),
                        )
                            .when(long, |d| d.child(queue_button("queue-expand", if open { "Show less of this message" } else { "Show the whole message" }, if open { "chevron-up" } else { "chevron-down" }).on_click(cx.listener(move |this, _, _, cx| {
                                let shown = this.follow_ups.expanded.take();
                                this.follow_ups.expanded = (shown.as_ref() != Some(&toggle)).then(|| toggle.clone());
                                cx.notify();
                            }))))
                            .when(Kind::from_id(&self.summary.provider).can_steer(), |d| d.child(queue_button("queue-steer", "Steer queued message", "queue-steer").w_auto().px_2().gap(px(6.)).opacity(dim).child("Steer").on_click(cx.listener(move |this, _, _, cx| this.steer_queued(&steer, cx)))))
                            .child(queue_button("queue-edit", "Edit queued message", "pencil-edit").opacity(dim).on_click(cx.listener(move |this, _, window, cx| this.edit_queued(edit.clone(), window, cx))))
                            .child(queue_button("queue-remove", "Remove queued message", "trash").opacity(dim).on_click(cx.listener(move |this, _, _, cx| this.remove_queued(&remove, cx))))
                    })
                    .map(|row| self.follow_ups.motion.row(&message.id, row, row_width, window))
            }));
        composer_shelf::shelf("message-queue")
            .max_h(cap)
            .overflow_y_scroll()
            .child(self.follow_ups.motion.card(card, card_width, window))
            .into_any_element()
    }
}

const SENDING: &str = "It is being sent now.";

/// The whole message, up to what a frame can lay out without a pause.
fn open_text(text: &str) -> String {
    let mut out: String = text.chars().take(OPEN_CHARS).collect();
    let rest = text.chars().count().saturating_sub(OPEN_CHARS);
    if rest > 0 {
        out.push_str(&format!(
            "\u{2026}\n({rest} more characters; edit the message to see them)"
        ));
    }
    out
}

fn queue_note(why: SharedString) -> gpui::Stateful<gpui::Div> {
    div()
        .id("queue-note")
        .role(Role::Status)
        .aria_label(why.clone())
        .text_size(px(11.))
        .text_color(content(0.5))
        .child(why)
}

fn queue_button(
    id: &'static str,
    label: &'static str,
    glyph: &'static str,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .size(px(24.))
        .flex_shrink_0()
        .rounded_md()
        .flex()
        .items_center()
        .justify_center()
        .text_color(content(0.5))
        .hover(|s| s.bg(content(0.08)).text_color(content(0.9)))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(icon(glyph, 14.))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, WindowHandle};
    use std::sync::Mutex;
    use traziel_core::store::Store;

    fn conversation(cx: &mut TestAppContext) -> WindowHandle<Conversation> {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let summary = store.create("codex", "/tmp").unwrap();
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

    #[gpui::test]
    fn queue_entrances_slide_above_a_stationary_composer_for_the_first_and_later_messages(
        cx: &mut TestAppContext,
    ) {
        use std::time::Duration;
        let window = conversation(cx);
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                view.summary.has_messages = true;
                view.busy = true;
                view.follow_ups.state.paused = true;
                cx.notify();
            })
            .unwrap();
        cx.refresh().unwrap();
        let bounds = |window: WindowHandle<Conversation>, cx: &mut TestAppContext| {
            window
                .update(cx, |view, window, _| {
                    let composer = window
                        .painted_quads()
                        .into_iter()
                        .find(|quad| {
                            (quad.corner_radii.top_left.0 / window.scale_factor() - 12.).abs() < 0.1
                                && quad.bounds.size.width.0 / window.scale_factor() > 300.
                        })
                        .expect("the composer surface must be painted");
                    (
                        f32::from(view.composer_anchor.get().unwrap().top()),
                        composer.bounds.top().0 / window.scale_factor(),
                    )
                })
                .unwrap()
        };
        let (mut queue_top, input_top) = bounds(window, cx);
        for (index, text) in ["First queued message", "A second queued message"]
            .into_iter()
            .enumerate()
        {
            window
                .update(cx, |view, _, cx| {
                    view.enqueue_follow_up(text.into(), None, cx);
                    view.follow_ups.motion.elapsed(Duration::ZERO);
                    cx.notify();
                })
                .unwrap();
            cx.refresh().unwrap();
            let (starting, composer) = bounds(window, cx);
            assert!(
                (composer - input_top).abs() < 1.,
                "the input must stay still"
            );
            assert!(
                (starting - queue_top).abs() < 8.,
                "the entrance starts behind the input"
            );

            window
                .update(cx, |view, _, cx| {
                    view.follow_ups.motion.elapsed(Duration::from_millis(40));
                    cx.notify();
                })
                .unwrap();
            cx.refresh().unwrap();
            let (middle, composer) = bounds(window, cx);
            assert!((composer - input_top).abs() < 1.);
            assert!(middle < starting - 5., "the queue must slide upward");

            window
                .update(cx, |view, _, cx| {
                    view.follow_ups.motion.elapsed(Duration::from_secs(1));
                    cx.notify();
                })
                .unwrap();
            cx.refresh().unwrap();
            let (settled, composer) = bounds(window, cx);
            assert!((composer - input_top).abs() < 1.);
            assert!(
                settled < middle - 5.,
                "the spring must settle into the full row height"
            );
            assert!(queue_top - settled >= if index == 0 { 60. } else { 30. });
            queue_top = settled;
        }
        cx.update(|cx| cx.set_reduce_motion(true));
        window
            .update(cx, |view, _, cx| {
                view.enqueue_follow_up("Reduced motion".into(), None, cx);
                cx.notify();
            })
            .unwrap();
        cx.refresh().unwrap();
        let (settled, composer) = bounds(window, cx);
        assert!((composer - input_top).abs() < 1.);
        assert!(
            queue_top - settled >= 30.,
            "Reduce Motion must reveal the full row immediately"
        );
    }

    #[gpui::test]
    fn submitted_modes_clear_after_queueing_and_do_not_leak_into_the_next_message(
        cx: &mut TestAppContext,
    ) {
        for mode in ["operator", "orchestrator", "plan"] {
            let window = conversation(cx);
            cx.run_until_parked();
            window
                .update(cx, |view, _, cx| {
                    view.busy = true;
                    view.follow_ups.state.paused = true;
                    view.toggle_mode(mode, cx);
                    let selected = view.input.read(cx).content.clone();
                    view.send(cx);
                    assert_eq!(
                        view.input.read(cx).content,
                        selected,
                        "an empty submission keeps its mode"
                    );
                    view.input
                        .update(cx, |i, cx| i.set_text(format!("/{mode} first message"), cx));
                    view.send(cx);
                    assert!(view.input.read(cx).content.is_empty());
                    assert!(
                        !view.settings.plan
                            && !view.settings.operator
                            && !view.settings.orchestrator
                    );
                    view.input
                        .update(cx, |i, cx| i.set_text("ordinary follow-up".into(), cx));
                    view.send(cx);
                    let messages = &view.follow_ups.state.messages;
                    assert_eq!(messages[0].mode.as_deref(), Some(mode));
                    assert_eq!(messages[0].text, "first message");
                    assert_eq!(messages[1].mode, None);
                    assert_eq!(messages[1].text, "ordinary follow-up");
                })
                .unwrap();
            cx.run_until_parked();
            window
                .update(cx, |view, _, _| {
                    let store = locked(&view.store).unwrap();
                    let saved = store.agent_settings(view.summary.id).unwrap().unwrap();
                    assert!(!saved.plan && !saved.operator && !saved.orchestrator);
                    let queue = store.follow_ups(view.summary.id).unwrap();
                    assert_eq!(queue.messages[0].mode.as_deref(), Some(mode));
                    assert_eq!(queue.messages[1].mode, None);
                })
                .unwrap();
        }
    }

    #[gpui::test]
    fn busy_sends_keep_their_order_attachments_and_edits_until_accepted(cx: &mut TestAppContext) {
        let window = conversation(cx);
        let (controls, received) = std::sync::mpsc::channel();
        window
            .update(cx, |view, _, cx| {
                view.busy = true;
                view.controls = Some(controls);
                view.input
                    .update(cx, |i, cx| i.set_text("first".into(), cx));
                view.attachments.push("/tmp/image.png".into());
                view.send(cx);
                view.input
                    .update(cx, |i, cx| i.set_text("second".into(), cx));
                view.send(cx);
                assert!(view.input.read(cx).content.is_empty());
                assert_eq!(
                    view.follow_ups
                        .state
                        .messages
                        .iter()
                        .map(|m| m.text.as_str())
                        .collect::<Vec<_>>(),
                    ["first", "second"]
                );
            })
            .unwrap();
        cx.run_until_parked();
        assert!(received.try_recv().is_err());
        window
            .update(cx, |view, w, cx| {
                let id = view.follow_ups.state.messages[0].id.clone();
                view.edit_queued(id, w, cx);
                view.follow_ups
                    .edit
                    .as_ref()
                    .unwrap()
                    .input
                    .update(cx, |i, cx| i.set_text("edited 🙂\nwith detail".into(), cx));
                view.follow_ups.ready = true;
                view.follow_ups.state.messages[0].steer = true;
                view.pump_follow_ups(cx);
                assert!(
                    received.try_recv().is_err(),
                    "editing the head must block delivery"
                );
                view.finish_queue_edit(true, w, cx);
            })
            .unwrap();
        cx.run_until_parked();
        let control = received.try_recv().unwrap();
        let Decision::Steer(message) = control.decision else {
            panic!("expected steering");
        };
        assert_eq!(message.text, "edited 🙂\nwith detail");
        assert_eq!(
            message.attachments,
            [std::path::PathBuf::from("/tmp/image.png")]
        );
        window
            .update(cx, |view, _, cx| {
                assert_eq!(
                    view.follow_ups.state.messages.len(),
                    2,
                    "a write to the control channel is not an acceptance"
                );
                view.follow_up_delivered(&message.id, cx);
                assert_eq!(view.follow_ups.state.messages[0].text, "second");
                assert!(view.follow_ups.sending.is_none());
            })
            .unwrap();
    }

    #[gpui::test]
    fn stop_pauses_the_queue_and_retires_its_controls(cx: &mut TestAppContext) {
        let window = conversation(cx);
        let (controls, received) = std::sync::mpsc::channel();
        window
            .update(cx, |view, _, cx| {
                view.busy = true;
                view.controls = Some(controls);
                view.input
                    .update(cx, |input, cx| input.set_text("keep this".into(), cx));
                view.send(cx);
                view.stop(cx);
                assert!(view.stopping);
                assert!(view.follow_ups.state.paused);
                assert!(!view.follow_ups.ready);
                assert!(view.controls.is_none());
                assert_eq!(view.follow_ups.state.messages[0].text, "keep this");
            })
            .unwrap();
        cx.run_until_parked();
        assert!(matches!(
            received.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        ));
    }

    #[gpui::test]
    fn a_rejected_steer_keeps_its_text_for_retry(cx: &mut TestAppContext) {
        let window = conversation(cx);
        cx.update(|cx| {
            cx.update_global::<crate::settings::Preferences, _>(|prefs, _| {
                prefs.follow_up = "steer".into()
            });
        });
        let (controls, received) = std::sync::mpsc::channel();
        window
            .update(cx, |view, _, cx| {
                view.busy = true;
                view.controls = Some(controls);
                view.follow_ups.ready = true;
                view.input
                    .update(cx, |input, cx| input.set_text("keep this".into(), cx));
                view.send(cx);
            })
            .unwrap();
        cx.run_until_parked();
        let id = received.try_recv().unwrap().id;
        window
            .update(cx, |view, _, cx| {
                view.fail_follow_up(&id, "Rejected by provider".into(), cx);
                assert!(view.follow_ups.state.paused);
                assert_eq!(view.follow_ups.state.messages[0].text, "keep this");
                assert_eq!(
                    view.follow_ups.state.messages[0].error.as_deref(),
                    Some("Rejected by provider")
                );
            })
            .unwrap();
    }

    fn alternate_send(cx: &mut TestAppContext, follow_up: &str, text: &str) -> bool {
        let window = conversation(cx);
        cx.update(|cx| {
            cx.update_global::<crate::settings::Preferences, _>(|prefs, _| {
                prefs.follow_up = follow_up.into()
            })
        });
        window
            .update(cx, |view, window, cx| {
                view.busy = true;
                view.input
                    .update(cx, |input, cx| input.set_text(text.into(), cx));
                window.focus(&view.input.focus_handle(cx), cx);
            })
            .unwrap();
        cx.run_until_parked();
        let modifier = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        cx.simulate_keystrokes(window.into(), &format!("{modifier}-enter"));
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                assert!(view.input.read(cx).content.is_empty());
                let messages = &view.follow_ups.state.messages;
                assert_eq!(messages.len(), 1);
                assert!(text.ends_with(messages[0].text.as_str()));
                messages[0].steer
            })
            .unwrap()
    }

    #[gpui::test]
    fn the_submit_icon_shows_whether_enter_steers_or_queues(cx: &mut TestAppContext) {
        let window = conversation(cx);
        let action = |cx: &mut TestAppContext, follow_up: &str, alternate: bool| {
            cx.update(|cx| {
                cx.update_global::<crate::settings::Preferences, _>(|prefs, _| {
                    prefs.follow_up = follow_up.into()
                })
            });
            window
                .update(cx, |view, _, cx| view.follow_up_action(alternate, cx))
                .unwrap()
                .map(|(label, _)| label)
        };
        assert_eq!(action(cx, "steer", false), None, "idle sends start a turn");
        window.update(cx, |view, _, _| view.busy = true).unwrap();
        assert_eq!(action(cx, "steer", false), Some("Steer"));
        assert_eq!(action(cx, "steer", true), Some("Queue"));
        assert_eq!(action(cx, "queue", false), Some("Queue"));
        assert_eq!(action(cx, "queue", true), Some("Steer"));
        window
            .update(cx, |view, _, _| view.settings.plan = true)
            .unwrap();
        assert_eq!(
            action(cx, "queue", true),
            Some("Queue"),
            "modes always queue"
        );
    }

    #[gpui::test]
    fn alternate_steer_delivers_past_queued_message(cx: &mut TestAppContext) {
        let window = conversation(cx);
        let (controls, received) = std::sync::mpsc::channel();
        window
            .update(cx, |view, _, cx| {
                view.busy = true;
                view.controls = Some(controls);
                view.follow_ups.ready = true;
                view.input
                    .update(cx, |input, cx| input.set_text("queued".into(), cx));
                view.send(cx);
                view.input
                    .update(cx, |input, cx| input.set_text("steering".into(), cx));
                view.send_follow_up(true, cx);
            })
            .unwrap();
        cx.run_until_parked();
        let control = received
            .try_recv()
            .expect("steering message must be delivered");
        let Decision::Steer(message) = control.decision else {
            panic!("expected steering")
        };
        assert_eq!(message.text, "steering");
        window
            .update(cx, |view, _, cx| {
                view.follow_up_delivered(&message.id, cx);
                assert_eq!(view.follow_ups.state.messages[0].text, "queued");
            })
            .unwrap();
    }

    #[gpui::test]
    fn plain_steer_delivers_past_queued_message(cx: &mut TestAppContext) {
        let window = conversation(cx);
        cx.update(|cx| {
            cx.update_global::<crate::settings::Preferences, _>(|prefs, _| {
                prefs.follow_up = "steer".into()
            })
        });
        let (controls, received) = std::sync::mpsc::channel();
        window
            .update(cx, |view, _, cx| {
                view.busy = true;
                view.controls = Some(controls);
                view.follow_ups.ready = true;
                view.input
                    .update(cx, |input, cx| input.set_text("queued".into(), cx));
                view.send_follow_up(true, cx);
                view.input
                    .update(cx, |input, cx| input.set_text("steering".into(), cx));
                view.send(cx);
            })
            .unwrap();
        cx.run_until_parked();
        let control = received
            .try_recv()
            .expect("steering message must be delivered");
        let Decision::Steer(message) = control.decision else {
            panic!("expected steering")
        };
        assert_eq!(message.text, "steering");
        window
            .update(cx, |view, _, cx| {
                view.follow_up_delivered(&message.id, cx);
                assert_eq!(view.follow_ups.state.messages[0].text, "queued");
            })
            .unwrap();
    }

    #[gpui::test]
    fn modifier_click_inverts_both_follow_up_preferences(cx: &mut TestAppContext) {
        for (preference, expected) in [("steer", false), ("queue", true)] {
            let window = conversation(cx);
            cx.update(|cx| {
                cx.update_global::<crate::settings::Preferences, _>(|prefs, _| {
                    prefs.follow_up = preference.into()
                })
            });
            window
                .update(cx, |view, _, cx| {
                    view.summary.has_messages = true;
                    view.busy = true;
                    view.input
                        .update(cx, |input, cx| input.set_text("message".into(), cx));
                    cx.notify();
                })
                .unwrap();
            let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
            visual.refresh().unwrap();
            let bounds = visual.debug_bounds("send-or-stop").unwrap();
            let modifiers = gpui::Modifiers {
                platform: cfg!(target_os = "macos"),
                control: !cfg!(target_os = "macos"),
                ..Default::default()
            };
            visual.simulate_click(bounds.center(), modifiers);
            visual.run_until_parked();
            window
                .update(visual, |view, _, _| {
                    assert_eq!(view.follow_ups.state.messages[0].steer, expected)
                })
                .unwrap();
        }
    }

    #[gpui::test]
    fn cmd_enter_queues_when_follow_ups_steer(cx: &mut TestAppContext) {
        assert!(!alternate_send(cx, "steer", "after this turn"));
    }

    #[gpui::test]
    fn cmd_enter_steers_when_follow_ups_queue(cx: &mut TestAppContext) {
        assert!(alternate_send(cx, "queue", "change course"));
    }

    #[gpui::test]
    fn cmd_enter_cannot_steer_a_mode_turn(cx: &mut TestAppContext) {
        assert!(!alternate_send(cx, "queue", "/plan sketch it first"));
    }

    #[gpui::test]
    fn draft_commands_save_without_starting_an_agent_and_remove_restores_a_blank(
        cx: &mut TestAppContext,
    ) {
        let window = conversation(cx);
        window
            .update(cx, |view, _, cx| {
                view.input.update(cx, |i, cx| {
                    i.set_text(" /DRAFT Explore this later".into(), cx)
                });
                view.attachments.push("/tmp/note.txt".into());
                view.send(cx);
                assert!(!view.busy);
                assert!(view.summary.has_messages);
                assert!(
                    view.transcript.read(cx).source_rows().is_empty(),
                    "saved drafts must never enter provider history"
                );
                assert_eq!(
                    view.follow_ups.state.draft.as_ref().unwrap().text,
                    "Explore this later"
                );
                assert!(view.input.read(cx).content.is_empty());
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                let saved = locked(&view.store)
                    .unwrap()
                    .follow_ups(view.summary.id)
                    .unwrap();
                assert_eq!(
                    saved.draft.unwrap().attachments,
                    [std::path::PathBuf::from("/tmp/note.txt")]
                );
                view.input
                    .update(cx, |i, cx| i.set_text("my next message".into(), cx));
                view.draft_action(false, cx);
                assert!(!view.summary.has_messages);
                assert_eq!(view.input.read(cx).content, "my next message");
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, _| {
                assert!(!locked(&view.store).unwrap().sessions().unwrap()[0].has_messages);
            })
            .unwrap();
    }

    #[gpui::test]
    fn sending_a_saved_draft_preserves_the_new_composer(cx: &mut TestAppContext) {
        let window = conversation(cx);
        cx.update(|cx| {
            cx.update_global::<crate::settings::Preferences, _>(|prefs, _| {
                prefs.follow_up = "steer".into()
            })
        });
        let (controls, received) = std::sync::mpsc::channel();
        window
            .update(cx, |view, _, cx| {
                view.input
                    .update(cx, |i, cx| i.set_text("/draft send later".into(), cx));
                view.send(cx);
                view.busy = true;
                view.follow_ups.ready = true;
                view.controls = Some(controls);
                view.input
                    .update(cx, |i, cx| i.set_text("keep typing".into(), cx));
                view.attachments.push("/tmp/new-file.txt".into());
                view.draft_action(true, cx);
            })
            .unwrap();
        cx.run_until_parked();
        let control = received.try_recv().unwrap();
        let Decision::Steer(message) = control.decision else {
            panic!("expected saved draft");
        };
        assert_eq!(message.text, "send later");
        assert!(message.attachments.is_empty());
        window
            .update(cx, |view, _, cx| {
                assert_eq!(view.input.read(cx).content, "keep typing");
                assert_eq!(
                    view.attachments,
                    [std::path::PathBuf::from("/tmp/new-file.txt")]
                );
                assert!(view.follow_ups.state.draft.is_none());
            })
            .unwrap();
    }

    fn queued(view: &mut Conversation, ids: &[&str]) {
        view.follow_ups.state.messages = ids
            .iter()
            .map(|id| Message {
                id: id.to_string(),
                text: format!("Message {id}"),
                ..Default::default()
            })
            .collect();
    }

    #[gpui::test]
    fn every_queue_button_acts_or_says_why_not(cx: &mut TestAppContext) {
        let window = conversation(cx);
        window
            .update(cx, |view, window, cx| {
                queued(view, &["one", "two"]);
                let said = |view: &Conversation| {
                    view.follow_ups
                        .notice
                        .as_ref()
                        .map(|(id, why)| format!("{id}: {why}"))
                        .unwrap_or_default()
                };
                // On its way out: nothing can change it any more.
                view.follow_ups.sending = Some("one".into());
                view.steer_queued("one", cx);
                assert!(said(view).starts_with("one: It is being sent"));
                view.follow_ups.notice = None;
                view.remove_queued("one", cx);
                assert!(said(view).starts_with("one: It is being sent"));
                view.follow_ups.notice = None;
                view.edit_queued("one".into(), window, cx);
                assert!(said(view).starts_with("one: It is being sent"));
                assert_eq!(view.follow_ups.state.messages.len(), 2);
                view.follow_ups.sending = None;
                // A mode of its own cannot join a running turn.
                view.busy = true;
                view.follow_ups.state.messages[1].mode = Some("plan".into());
                view.steer_queued("two", cx);
                assert!(said(view).contains("a turn of its own"), "{}", said(view));
                view.follow_ups.state.messages[1].mode = None;
                view.busy = false;
                // Out of quota.
                view.settings.usage_limit = Some(Default::default());
                view.steer_queued("two", cx);
                assert!(said(view).contains("Out of quota"), "{}", said(view));
                assert_eq!(view.follow_ups.requested.as_deref(), Some("two"));
                view.settings.usage_limit = None;
                // Empty text is refused with a reason and the editor stays.
                view.edit_queued("one".into(), window, cx);
                view.follow_ups
                    .edit
                    .as_ref()
                    .unwrap()
                    .input
                    .update(cx, |i, cx| i.set_text(String::new(), cx));
                view.finish_queue_edit(true, window, cx);
                assert!(said(view).contains("needs some text"), "{}", said(view));
                assert!(view.follow_ups.edit.is_some());
                // Opening another editor saves the first one.
                view.follow_ups
                    .edit
                    .as_ref()
                    .unwrap()
                    .input
                    .update(cx, |i, cx| i.set_text("Changed".into(), cx));
                view.edit_queued("two".into(), window, cx);
                assert_eq!(view.follow_ups.state.messages[0].text, "Changed");
                assert_eq!(view.follow_ups.edit.as_ref().unwrap().id, "two");
            })
            .unwrap();
    }

    #[gpui::test]
    fn retry_works_while_a_turn_runs_and_sends_nothing_extra(cx: &mut TestAppContext) {
        let window = conversation(cx);
        window
            .update(cx, |view, _, cx| {
                queued(view, &["one"]);
                view.follow_ups.state.messages[0].error = Some("Not accepted".into());
                view.follow_ups.state.paused = true;
                view.busy = true;
                view.resume_queue(cx);
                assert!(
                    !view.follow_ups.state.paused,
                    "the click released the queue"
                );
                assert!(view.follow_ups.state.messages[0].error.is_none());
                assert!(!view.follow_ups.resuming, "no turn was asked to continue");
            })
            .unwrap();
    }

    #[test]
    fn a_long_message_takes_one_bounded_line_until_it_is_opened() {
        assert_eq!(row_text("Fix  it"), ("Fix it".into(), false));
        assert_eq!(
            row_text("Fix it\nand test"),
            ("Fix it and test".into(), true)
        );
        let huge = "word \n".repeat(200_000);
        let (line, long) = row_text(&huge);
        assert!(long && line.chars().count() == ROW_CHARS + 1 && !line.contains('\n'));
        assert!(open_text(&huge).chars().count() < OPEN_CHARS + 100);
        assert!(open_text(&huge).ends_with("edit the message to see them)"));
    }
}
