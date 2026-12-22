//! Orchestrator's reviewed plans create real native sessions. Dependencies and
//! overlapping file scopes gate dispatch; approvals stay in each worker's chat.
use super::*;
use crate::conversation::{
    Unfinished,
    composer_features::REPORT,
    orchestrator_panel::{Agent, Run as StripRun},
};
use serde::{Deserialize, Serialize};
use traziel_core::{
    agent::Settings,
    orchestration::{self, Finished, Plan, Task},
    store::Store,
    workflow::{context, measure},
};
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum State {
    Pending,
    Starting,
    Running,
    Done,
    Failed,
    Blocked,
}

#[derive(Clone, Serialize, Deserialize)]
struct Assignment {
    task: Task,
    session: Option<i64>,
    state: State,
    report: String,
    /// Why its running chat waits (out of quota, stopped); it still holds the task.
    waiting: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Run {
    /// When it started: names its chats, so a restart never makes one twice.
    id: u64,
    /// Counts the saved versions; an older one never replaces a newer one.
    revision: u64,
    cwd: String,
    provider: String,
    settings: Settings,
    tasks: Vec<Assignment>,
    stopped: bool,
}
impl Run {
    fn key(lead: i64) -> String {
        format!("orchestration-run:{lead}")
    }
    fn chat_key(lead: i64, run: u64, task: &str) -> String {
        format!("orchestration-chat:{lead}:{run}:{task}")
    }
    /// The run `lead` had when the app closed; `None` once it was reported.
    fn stored(store: &Store, lead: i64) -> Result<Option<Self>, String> {
        Ok(store
            .setting(&Self::key(lead))?
            .and_then(|saved| serde_json::from_str(&saved).ok()))
    }
    fn save(&self, store: &Store, lead: i64) -> Result<(), String> {
        if Self::stored(store, lead)?
            .is_some_and(|old| (old.id, old.revision) > (self.id, self.revision))
        {
            return Ok(());
        }
        let run = serde_json::to_string(self).map_err(|e| e.to_string())?;
        store.save_setting(&Self::key(lead), &run)
    }
}

impl Shell {
    pub(super) fn observe_orchestration(
        &mut self,
        view: &Entity<Conversation>,
        id: i64,
        cx: &mut Context<Self>,
    ) {
        use crate::conversation::composer_features::{StartOrchestration, StopOrchestration};
        // A finished run, kept with the lead, is summarized in its history.
        if let Some(summary) = self.orchestration_summaries.get(&id)
            && !summary.tasks.is_empty()
            && !self.orchestrations.contains_key(&id)
        {
            let mut summary = summary.clone();
            summary.live = false;
            view.update(cx, |v, cx| {
                v.set_orchestration_result(
                    StripRun {
                        summary,
                        agents: Vec::new(),
                        review: None,
                        resume: None,
                        standing: None,
                        held: false,
                        resume_detail: Vec::new(),
                    },
                    cx,
                )
            });
        }
        self.observations.push(cx.subscribe(
            view,
            move |this, _, event: &StartOrchestration, cx| {
                this.start_orchestration(id, event.0.clone(), cx)
            },
        ));
        self.restore_orchestration(id, cx);
        self.observations.push(
            cx.subscribe(view, move |this, _, _: &StopOrchestration, cx| {
                this.stop_orchestration(id, cx);
                this.workflow_stop(id, cx);
            }),
        );
    }
    /// Takes up a run the app closed in the middle of: finished tasks keep
    /// their reports, running ones continue in their own chats.
    fn restore_orchestration(&mut self, lead: i64, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let work = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            let Some(mut run) = Run::stored(&store, lead)? else {
                return Ok::<_, String>(None);
            };
            for task in &mut run.tasks {
                // A chat that was made but never asked anything is asked now.
                let asked = match task.session {
                    Some(id) if task.state == State::Running => {
                        !store.load(id).map(|h| h.rows.is_empty()).unwrap_or(true)
                    }
                    _ => false,
                };
                if matches!(task.state, State::Starting | State::Running) && !asked {
                    task.state = State::Pending;
                }
            }
            Ok(Some(run))
        });
        cx.spawn(async move |this, cx| {
            let Ok(Some(run)) = work.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.orchestrations.contains_key(&lead) || !this.sessions.contains_key(&lead) {
                    return;
                }
                let running: Vec<_> = run
                    .tasks
                    .iter()
                    .filter(|t| t.state == State::Running)
                    .filter_map(|t| t.session)
                    .collect();
                if run.tasks.is_empty() {
                    // It ended: only its closing report may have been cut.
                    this.sessions[&lead].update(cx, |v, cx| v.take_up_report(cx));
                    return;
                }
                this.orchestrations.insert(lead, run);
                for id in running {
                    if this.take_up_session(id, cx) {
                        this.orchestration_session_changed(id, cx);
                    }
                }
                this.sessions[&lead].update(cx, |v, cx| v.take_up_turn(cx));
                this.schedule_orchestration(lead, cx);
                cx.notify();
            });
        })
        .detach();
    }
    pub(super) fn start_orchestration(&mut self, lead: i64, plan: Plan, cx: &mut Context<Self>) {
        if self.orchestrations.contains_key(&lead) {
            return;
        }
        // A chat that runs an engineering workflow has one authority over its
        // tickets: the engine. The plain orchestrator never shares its chat.
        if self.workflows.get(&lead).is_some_and(|f| f.has_run()) {
            self.error = Some(
                "This chat runs an engineering workflow; its tickets are tracked by the workflow."
                    .into(),
            );
            cx.notify();
            return;
        }
        if let Err(error) = orchestration::validate(&plan) {
            self.error = Some(error);
            cx.notify();
            return;
        }
        let Some(view) = self.sessions.get(&lead) else {
            return;
        };
        let conversation = view.read(cx);
        if conversation.busy {
            return;
        }
        let cwd = conversation
            .settings
            .worktree_cwd
            .clone()
            .unwrap_or_else(|| conversation.summary.cwd.clone());
        if self.orchestrations.values().any(|run| run.cwd == cwd) {
            self.error = Some("An orchestration is already using this checkout.".into());
            cx.notify();
            return;
        }
        let mut settings = conversation.lead_settings();
        settings.plan = false;
        settings.orchestrator = false;
        settings.operator = false;
        settings.operator_enabled = false;
        settings.handoff = None;
        settings.turns.clear();
        settings.environment.clear();
        settings.attachments.clear();
        let provider = conversation.summary.provider.clone();
        let tasks = plan
            .tasks
            .into_iter()
            .map(|task| Assignment {
                task,
                session: None,
                state: State::Pending,
                report: String::new(),
                waiting: None,
            })
            .collect();
        self.orchestrations.insert(
            lead,
            Run {
                id: traziel_core::time::now_ms(),
                revision: 0,
                cwd,
                provider,
                settings,
                tasks,
                stopped: false,
            },
        );
        self.schedule_orchestration(lead, cx);
    }
    pub(super) fn stop_orchestration(&mut self, lead: i64, cx: &mut Context<Self>) {
        if let Some(run) = self.orchestrations.get_mut(&lead) {
            run.stopped = true;
            for task in &mut run.tasks {
                if matches!(task.state, State::Pending | State::Starting) {
                    task.state = State::Blocked;
                }
                if task.state == State::Running && task.waiting.take().is_some() {
                    task.state = State::Failed;
                    if let Some(view) = task.session.and_then(|id| self.sessions.get(&id)) {
                        view.update(cx, |v, cx| v.release(cx));
                    }
                }
                if task.state == State::Running
                    && let Some(view) = task.session.and_then(|id| self.sessions.get(&id))
                {
                    view.update(cx, |v, cx| v.release(cx));
                }
            }
        }
        self.schedule_orchestration(lead, cx);
    }
    pub(super) fn orchestration_session_changed(&mut self, id: i64, cx: &mut Context<Self>) {
        let leads: Vec<_> = self
            .orchestrations
            .iter()
            .filter(|(lead, run)| **lead == id || run.tasks.iter().any(|t| t.session == Some(id)))
            .map(|(lead, _)| *lead)
            .collect();
        let mut resume = Vec::new();
        for lead in leads {
            if let Some(run) = self.orchestrations.get_mut(&lead) {
                let seen = &mut self.orchestration_seen;
                for task in &mut run.tasks {
                    if task.session == Some(id)
                        && task.state == State::Running
                        && let Some(view) = self.sessions.get(&id)
                    {
                        let chat = view.read(cx);
                        if chat.busy {
                            task.waiting = None;
                            seen.insert(id);
                            continue;
                        }
                        if !chat.settings_loaded() || chat.external_submission_pending() {
                            continue;
                        }
                        let ran = seen.contains(&id);
                        match chat.unfinished() {
                            // The chat keeps the task: it continues in its own
                            // session, and nothing that depends on it starts.
                            Some(Unfinished::Quota { known_reset }) if !run.stopped => {
                                if task.waiting.is_none() && ran {
                                    view.update(cx, |v, cx| v.resume_at_reset(cx));
                                }
                                task.waiting = Some(quota_wait(known_reset).into());
                                continue;
                            }
                            Some(Unfinished::Stopped) if !run.stopped && ran => {
                                task.waiting = Some(STOPPED_WAIT.into());
                                continue;
                            }
                            Some(Unfinished::Stopped | Unfinished::Closed) if !run.stopped => {
                                // The app closed in the middle of the turn.
                                if task.waiting.is_none() {
                                    resume.push(view.clone());
                                }
                                continue;
                            }
                            _ => {}
                        }
                        let (success, report) = chat.external_outcome(cx);
                        task.waiting = None;
                        task.report = report;
                        task.state = if success && chat.unfinished().is_none() {
                            State::Done
                        } else {
                            State::Failed
                        };
                    }
                }
            }
            self.schedule_orchestration(lead, cx);
        }
        for view in resume {
            view.update(cx, |v, cx| v.continue_turn(cx));
        }
    }
    fn schedule_orchestration(&mut self, lead: i64, cx: &mut Context<Self>) {
        let Some(run) = self.orchestrations.get_mut(&lead) else {
            return;
        };
        // Failed dependencies transitively block their dependants.
        loop {
            let failed: HashSet<_> = run
                .tasks
                .iter()
                .filter(|t| matches!(t.state, State::Failed | State::Blocked))
                .map(|t| t.task.id.clone())
                .collect();
            let mut changed = false;
            for task in &mut run.tasks {
                if task.state == State::Pending
                    && task.task.depends_on.iter().any(|id| failed.contains(id))
                {
                    task.state = State::Blocked;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let mut occupied: Vec<Vec<String>> = run
            .tasks
            .iter()
            .filter(|t| matches!(t.state, State::Starting | State::Running))
            .map(|t| t.task.files.clone())
            .collect();
        let completed: HashSet<_> = run
            .tasks
            .iter()
            .filter(|t| t.state == State::Done)
            .map(|t| t.task.id.clone())
            .collect();
        // Each worker is told only about the assignments it depends on; the
        // finished ones are handed over so the prompt can pick them.
        let finished: Vec<Finished> = run
            .tasks
            .iter()
            .filter(|t| t.state == State::Done)
            .map(|t| Finished {
                id: t.task.id.clone(),
                title: t.task.title.clone(),
                report: t.report.clone(),
                depends_on: t.task.depends_on.clone(),
                path: None,
            })
            .collect();
        let mut jobs = Vec::new();
        if !run.stopped {
            for (ix, task) in run.tasks.iter_mut().enumerate() {
                if occupied.len() >= 4 {
                    break;
                }
                if task.state != State::Pending
                    || !task.task.depends_on.iter().all(|id| completed.contains(id))
                    || occupied
                        .iter()
                        .any(|files| orchestration::overlaps(files, &task.task.files))
                {
                    continue;
                }
                task.state = State::Starting;
                occupied.push(task.task.files.clone());
                jobs.push((
                    ix,
                    task.task.clone(),
                    Run::chat_key(lead, run.id, &task.task.id),
                    run.cwd.clone(),
                    run.provider.clone(),
                    run.settings.clone(),
                    finished.clone(),
                ));
            }
        }
        let done = run
            .tasks
            .iter()
            .all(|t| matches!(t.state, State::Done | State::Failed | State::Blocked));
        // The sidebar lists the lead's agents from this, during and after the run.
        let summary = orchestration::Summary {
            live: !done,
            tasks: run
                .tasks
                .iter()
                .map(|t| orchestration::SummaryTask {
                    session: t.session,
                    title: t.task.title.clone(),
                    provider: run.provider.clone(),
                    model: run.settings.model.clone(),
                    status: match t.state {
                        State::Pending | State::Starting => "queued",
                        State::Running => "running",
                        State::Done => "completed",
                        State::Failed => "failed",
                        State::Blocked => "blocked",
                    }
                    .into(),
                    blocker: t.waiting.clone(),
                    ..Default::default()
                })
                .collect(),
        };
        // The strip above the composer reads the same summary, with each task's detail.
        let strip = StripRun {
            summary: summary.clone(),
            agents: run
                .tasks
                .iter()
                .map(|t| Agent {
                    id: t.task.id.clone(),
                    files: t.task.files.clone(),
                    depends_on: t.task.depends_on.clone(),
                    held_back: orchestration::held_back(
                        run.tasks.iter().map(|o| {
                            (
                                o.task.id.as_str(),
                                o.task.depends_on.as_slice(),
                                o.state == State::Done,
                            )
                        }),
                        &t.task.id,
                    ),
                    needs_input: t.state == State::Running
                        && t.session
                            .and_then(|id| self.sessions.get(&id))
                            .is_some_and(|v| v.read(cx).needs_approval()),
                    detail: match t.state {
                        State::Failed => traziel_core::response::limit(&t.report, 600),
                        State::Blocked if run.stopped => "Stopped before it started.".into(),
                        State::Blocked => "A task it depends on did not complete.".into(),
                        _ => t.waiting.clone().unwrap_or_default(),
                    },
                    ..Default::default()
                })
                .collect(),
            review: None,
            resume: None,
            standing: None,
            held: false,
            resume_detail: Vec::new(),
        };
        if self.orchestration_summaries.get(&lead) != Some(&summary) {
            let store = self.store.clone();
            let saved = summary.clone();
            cx.background_executor()
                .spawn(async move {
                    let _ = locked(&store).and_then(|s| s.save_orchestration_summary(lead, &saved));
                })
                .detach();
            self.orchestration_summaries.insert(lead, summary);
            self.invalidate_chrome(cx);
        }
        let Some(run) = self.orchestrations.get_mut(&lead) else {
            return;
        };
        run.revision += 1;
        let (store, saved) = (self.store.clone(), run.clone());
        cx.background_executor()
            .spawn(async move {
                let _ = locked(&store).and_then(|s| saved.save(&s, lead));
            })
            .detach();
        if let Some(view) = self.sessions.get(&lead) {
            view.update(cx, |v, cx| v.set_orchestration_run(Some(strip), cx));
        }
        if done {
            let stopped = run.stopped;
            let reports = run
                .tasks
                .iter()
                .map(|t| {
                    format!(
                        "{} [{}]\n{}",
                        t.task.title,
                        if t.state == State::Done {
                            "completed"
                        } else {
                            "incomplete"
                        },
                        t.report
                    )
                })
                .collect::<Vec<_>>()
                .join("\n\n");
            let ready = self
                .sessions
                .get(&lead)
                .is_some_and(|v| v.read(cx).ready_for_external(cx));
            if stopped || ready {
                if let Some(mut ended) = self.orchestrations.remove(&lead) {
                    // Nothing to take up any more, whatever save comes last.
                    ended.revision += 1;
                    ended.tasks.clear();
                    let store = self.store.clone();
                    cx.background_executor()
                        .spawn(async move {
                            let _ = locked(&store).and_then(|s| ended.save(&s, lead));
                        })
                        .detach();
                }
                if let Some(view) = self.sessions.get(&lead) {
                    view.update(cx, |v, cx| {
                        v.orchestration.plan = None;
                        v.set_orchestration_run(None, cx);
                        if !stopped {
                            v.send_coordinator_report(format!("{REPORT} Summarize and verify the combined results, identify incomplete work and report the outcome to the user. Preserve their changes.\n\n{reports}"), cx);
                        }
                    });
                }
            }
        }
        for (ix, task, chat_key, cwd, provider, mut settings, mut finished) in jobs {
            let store = self.store.clone();
            let Some(view) = self.sessions.get(&lead) else {
                return;
            };
            let project = view.read(cx).summary.cwd.clone();
            let work = cx.background_executor().spawn(async move {
                let root = std::path::Path::new(&cwd)
                    .canonicalize()
                    .map_err(|e| e.to_string())?;
                // Existing symlink parents must not redirect an assignment outside the checkout.
                for file in &task.files {
                    let mut path = root.join(file);
                    while !path.exists() {
                        if !path.pop() {
                            break;
                        }
                    }
                    if !path
                        .canonicalize()
                        .map_err(|e| e.to_string())?
                        .starts_with(&root)
                    {
                        return Err(format!("Assignment scope escapes the checkout: {file}"));
                    }
                }
                let store = locked(&store)?;
                // A chat made just before the app closed is used, not repeated.
                let made = store
                    .setting(&chat_key)?
                    .and_then(|id| id.parse::<i64>().ok());
                let existing = match made {
                    Some(id) => store.sessions()?.into_iter().find(|s| s.id == id),
                    None => None,
                };
                let mut summary = match existing {
                    Some(summary) => summary,
                    None => store.create(&provider, &project)?,
                };
                store.save_setting(&chat_key, &summary.id.to_string())?;
                summary.title = format!("Agent · {}", task.title);
                store.title(summary.id, &summary.title)?;
                settings.worktree_cwd = Some(cwd);
                store.save_agent_settings(summary.id, &settings)?;
                // Full reports stay on disk for whoever needs one; the prompt
                // carries only the direct dependencies' summaries.
                let run_key = format!("orchestration-{lead}");
                if let Some(data) = store.data_dir() {
                    for f in &mut finished {
                        f.path = context::keep_report(data, &run_key, &f.id, &f.report)
                            .map(|p| p.display().to_string());
                    }
                }
                let (prompt, measure) = orchestration::worker_prompt(&task, &finished);
                if let Some(data) = store.data_dir() {
                    let _ = measure::record(
                        data,
                        &run_key,
                        &measure::Entry {
                            ticket: task.id.clone(),
                            role: "worker".into(),
                            attempt: 1,
                            measure,
                        },
                    );
                }
                Ok::<_, String>((summary, settings, prompt))
            });
            cx.spawn(async move |this, cx| {
                let result = work.await;
                let _ = this.update(cx, |this, cx| {
                    match result {
                        Ok((summary, settings, prompt)) => {
                            let id = summary.id;
                            this.add(summary, cx);
                            let start = this.orchestrations.get(&lead).is_some_and(|run| {
                                !run.stopped && run.tasks[ix].state == State::Starting
                            });
                            if start {
                                if let Some(run) = this.orchestrations.get_mut(&lead) {
                                    run.tasks[ix].session = Some(id);
                                    run.tasks[ix].state = State::Running;
                                }
                                this.sessions[&id].update(cx, |v, cx| {
                                    v.install_transfer(settings, Some(prompt), cx)
                                });
                            }
                        }
                        Err(error) => {
                            if let Some(run) = this.orchestrations.get_mut(&lead) {
                                run.tasks[ix].state = State::Failed;
                                run.tasks[ix].report = error;
                            }
                        }
                    }
                    this.invalidate_chrome(cx);
                    this.schedule_orchestration(lead, cx);
                    cx.notify();
                });
            })
            .detach();
        }
    }
}

/// Why a chat out of quota waits, and what makes it continue.
pub(super) fn quota_wait(known_reset: bool) -> &'static str {
    if known_reset {
        "Out of quota \u{b7} continues when the limit resets"
    } else {
        "Out of quota \u{b7} open its chat to resume"
    }
}
pub(super) const STOPPED_WAIT: &str = "Stopped \u{b7} send a message in its chat to continue";

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    #[gpui::test]
    fn reviewed_dispatch_caps_workers_serializes_scopes_and_stops_before_launch(
        cx: &mut TestAppContext,
    ) {
        let (window, _, lead) = crate::shell::tests::window(cx);
        window
            .update(cx, |shell, _, cx| {
                shell.sessions[&lead].update(cx, |v, cx| {
                    v.install_transfer(Settings::default(), None, cx)
                });
                let tasks = ["src", "src/main.rs", "tests", "docs", "examples", "scripts"]
                    .into_iter()
                    .enumerate()
                    .map(|(ix, file)| Task {
                        id: format!("task-{ix}"),
                        title: format!("Assignment {ix}"),
                        prompt: "Inspect and report".into(),
                        files: vec![file.into()],
                        depends_on: Vec::new(),
                    })
                    .collect();
                shell.start_orchestration(
                    lead,
                    Plan {
                        title: "Review".into(),
                        summary: String::new(),
                        tasks,
                    },
                    cx,
                );
                let run = shell.orchestrations.get(&lead).unwrap();
                assert_eq!(
                    run.tasks
                        .iter()
                        .filter(|t| t.state == State::Starting)
                        .count(),
                    4
                );
                assert!(
                    run.tasks[1].state == State::Pending,
                    "overlapping src/main.rs waits for src"
                );
                // The strip above the composer reads the same summary as the sidebar.
                let strip = shell.sessions[&lead]
                    .read(cx)
                    .orchestration
                    .run
                    .clone()
                    .unwrap();
                assert_eq!(strip.summary, shell.orchestration_summaries[&lead]);
                assert_eq!(strip.agents.len(), 6);
                assert_eq!(strip.agents[1].files, vec!["src/main.rs".to_owned()]);
                assert_eq!(strip.counts().waiting, 6, "queued work is a normal wait");
                assert_eq!(
                    strip.headline().tone,
                    crate::conversation::orchestrator_panel::Tone::Normal
                );
                shell.stop_orchestration(lead, cx);
                assert!(!shell.orchestrations.contains_key(&lead));
                // Stopped: the strip releases the composer and the history keeps the result.
                let view = shell.sessions[&lead].read(cx);
                assert!(view.orchestration.run.is_none());
                assert!(view.orchestration.finished.is_some());
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |shell, _, cx| {
                assert!(shell.sessions.values().all(|v| !v.read(cx).busy))
            })
            .unwrap();
    }

    fn assignment(id: &str, session: Option<i64>, state: State, deps: &[&str]) -> Assignment {
        Assignment {
            task: Task {
                id: id.into(),
                title: id.into(),
                prompt: "Work".into(),
                files: vec![format!("src/{id}")],
                depends_on: deps.iter().map(|d| d.to_string()).collect(),
            },
            session,
            state,
            report: String::new(),
            waiting: None,
        }
    }
    #[gpui::test]
    fn deleting_a_lead_with_workers_under_way_does_not_panic(cx: &mut TestAppContext) {
        let (window, _, lead) = crate::shell::tests::window(cx);
        cx.run_until_parked();
        // Workers start at once: never against a real provider.
        unsafe { std::env::set_var("TRAZIEL_CODEX_BINARY", "/bin/false") };
        unsafe { std::env::set_var("TRAZIEL_CLAUDE_BINARY", "/bin/false") };
        window
            .update(cx, |shell, w, cx| {
                shell.sessions[&lead].update(cx, |v, cx| {
                    v.summary.cwd = std::env::temp_dir().to_string_lossy().into_owned();
                    // A lead has a history; a blank last tab cannot be closed.
                    v.summary.has_messages = true;
                    v.install_transfer(Settings::default(), None, cx)
                });
                let task = Task {
                    id: "task".into(),
                    title: "Assignment".into(),
                    prompt: "Inspect and report".into(),
                    files: vec!["src".into()],
                    depends_on: Vec::new(),
                };
                let plan = Plan {
                    title: "Review".into(),
                    summary: String::new(),
                    tasks: vec![task],
                };
                shell.start_orchestration(lead, plan, cx);
                shell.delete_session(lead, w, cx);
            })
            .unwrap();
        cx.run_until_parked();
        // The lead is forgotten once the store has deleted it.
        window
            .update(cx, |shell, _, _| {
                assert!(!shell.orchestrations.contains_key(&lead));
                assert!(!shell.orchestration_summaries.contains_key(&lead));
            })
            .unwrap();
    }

    fn run(tasks: Vec<Assignment>) -> Run {
        Run {
            id: 1,
            revision: 1,
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            // Never a real provider in a test.
            provider: "codex".into(),
            settings: Settings::default(),
            tasks,
            stopped: false,
        }
    }
    fn worker(shell: &mut Shell, cx: &mut Context<Shell>) -> i64 {
        unsafe { std::env::set_var("TRAZIEL_CODEX_BINARY", "/bin/false") };
        let summary = locked(&shell.store)
            .unwrap()
            .create("codex", &std::env::temp_dir().to_string_lossy())
            .unwrap();
        let id = summary.id;
        shell.add(summary, cx);
        shell.sessions[&id].update(cx, |v, cx| {
            v.install_transfer(Settings::default(), None, cx)
        });
        id
    }
    fn change(
        window: &gpui::WindowHandle<Shell>,
        cx: &mut TestAppContext,
        id: i64,
        edit: impl FnOnce(&mut Conversation),
    ) {
        window
            .update(cx, |shell, _, cx| {
                shell.sessions[&id].update(cx, |v, cx| {
                    edit(v);
                    cx.emit(SessionChanged);
                })
            })
            .unwrap();
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_worker_out_of_quota_neither_fails_nor_blocks_what_depends_on_it(cx: &mut TestAppContext) {
        let (window, _, lead) = crate::shell::tests::window(cx);
        cx.run_until_parked();
        let id = window
            .update(cx, |shell, _, cx| {
                let id = worker(shell, cx);
                shell.orchestrations.insert(
                    lead,
                    run(vec![
                        assignment("a", Some(id), State::Running, &[]),
                        assignment("b", None, State::Pending, &["a"]),
                    ]),
                );
                id
            })
            .unwrap();
        cx.run_until_parked();
        // The chat was only made: what it says so far is not an answer.
        change(&window, cx, id, |v| v.busy = true);
        change(&window, cx, id, |v| {
            v.busy = false;
            v.settings.usage_limit = Some(traziel_core::usage::Limit {
                resets_at: Some(traziel_core::usage::now_ms() + 3_600_000),
                resume_at_reset: false,
            });
        });
        window
            .update(cx, |shell, _, cx| {
                let run = &shell.orchestrations[&lead];
                assert!(run.tasks[0].state == State::Running);
                assert!(
                    run.tasks[1].state == State::Pending,
                    "still waiting, not blocked"
                );
                assert!(
                    run.tasks[0]
                        .waiting
                        .as_ref()
                        .unwrap()
                        .starts_with("Out of quota")
                );
                let chat = shell.sessions[&id].read(cx);
                assert!(chat.settings.usage_limit.as_ref().unwrap().resume_at_reset);
                // Stopping the run ends it, although that chat has nothing to stop.
                shell.stop_orchestration(lead, cx);
                assert!(!shell.orchestrations.contains_key(&lead));
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |shell, _, _| {
                let store = locked(&shell.store).unwrap();
                let left = Run::stored(&store, lead).unwrap().unwrap();
                assert!(left.tasks.is_empty(), "nothing to take up after a restart");
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_restart_takes_up_the_run_without_repeating_chats_or_finished_work(
        cx: &mut TestAppContext,
    ) {
        let (window, _, lead) = crate::shell::tests::window(cx);
        cx.run_until_parked();
        let (cut, made, chats) = window
            .update(cx, |shell, _, cx| {
                let (cut, made) = (worker(shell, cx), worker(shell, cx));
                let mut store = locked(&shell.store).unwrap();
                let mut history = traziel_core::transcript::Transcript::default();
                for (role, text) in [("user", "Work"), ("assistant", "Half")] {
                    history.begin(role);
                    history.append(text);
                }
                store.write_rows(cut, 0, &history.rows).unwrap();
                store.provider_id(cut, "thread").unwrap();
                let mut settings = Settings::default();
                settings.turns.insert(
                    1,
                    traziel_core::agent::TurnInfo {
                        started_at: Some(1),
                        completed_at: Some(1),
                        ..Default::default()
                    },
                );
                store.save_agent_settings(cut, &settings).unwrap();
                let mut done = assignment("done", None, State::Done, &[]);
                done.report = "Kept".into();
                // `made` got its chat just before the app closed.
                store
                    .save_setting(&Run::chat_key(lead, 1, "made"), &made.to_string())
                    .unwrap();
                run(vec![
                    done,
                    assignment("cut", Some(cut), State::Running, &[]),
                    assignment("made", None, State::Starting, &[]),
                ])
                .save(&store, lead)
                .unwrap();
                drop(store);
                // Read again from the store, as after a restart.
                for id in [cut, made] {
                    shell.sessions.remove(&id);
                }
                let sessions = locked(&shell.store).unwrap().sessions().unwrap();
                for s in sessions.iter().filter(|s| s.id == cut || s.id == made) {
                    shell.session_summaries.insert(s.id, s.clone());
                }
                shell.restore_orchestration(lead, cx);
                (cut, made, sessions.len())
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |shell, _, cx| {
                let store = locked(&shell.store).unwrap();
                assert_eq!(
                    store.sessions().unwrap().len(),
                    chats,
                    "no chat is repeated"
                );
                // Both went on in their own chats (the test's codex ends them
                // at once), and the finished one was left alone.
                let tasks = &shell.orchestration_summaries[&lead].tasks;
                assert_eq!(tasks[0].status, "completed");
                assert_eq!(tasks[1].session, Some(cut));
                assert_eq!(tasks[2].session, Some(made));
                assert!(tasks[2].status != "queued");
                // Its history was read without opening it, so it went on.
                let chat = shell.sessions[&cut].read(cx);
                assert!(chat.history_loaded());
                let rows = chat.transcript.read(cx).source_rows();
                assert!(rows.iter().filter(|r| r.role == "user").count() == 2);
            })
            .unwrap();
        // An older save never replaces a newer one.
        window
            .update(cx, |shell, _, _| {
                let store = locked(&shell.store).unwrap();
                let saved = Run::stored(&store, lead).unwrap().unwrap().revision;
                run(Vec::new()).save(&store, lead).unwrap();
                assert_eq!(Run::stored(&store, lead).unwrap().unwrap().revision, saved);
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_restart_takes_up_the_closing_report_it_cut_and_no_other_turn(cx: &mut TestAppContext) {
        for (role, text, prompts) in [
            (
                "mono-system",
                format!("{REPORT} Summarize.\n\n## csv\nWritten"),
                2,
            ),
            ("user", "Something else".into(), 1),
        ] {
            let (window, _, _) = crate::shell::tests::window(cx);
            cx.run_until_parked();
            let lead = window
                .update(cx, |shell, _, cx| {
                    let lead = worker(shell, cx);
                    let mut store = locked(&shell.store).unwrap();
                    let mut history = traziel_core::transcript::Transcript::default();
                    for (role, text) in [(role, text.as_str()), ("assistant", "Half")] {
                        history.begin(role);
                        history.append(text);
                    }
                    store.write_rows(lead, 0, &history.rows).unwrap();
                    store.provider_id(lead, "thread").unwrap();
                    let mut settings = Settings::default();
                    settings.turns.insert(
                        1,
                        traziel_core::agent::TurnInfo {
                            started_at: Some(1),
                            completed_at: Some(1),
                            ..Default::default()
                        },
                    );
                    store.save_agent_settings(lead, &settings).unwrap();
                    run(Vec::new()).save(&store, lead).unwrap();
                    let summary = store.sessions().unwrap().into_iter().find(|s| s.id == lead);
                    drop(store);
                    shell.sessions.remove(&lead);
                    shell.session_summaries.insert(lead, summary.unwrap());
                    assert!(shell.take_up_session(lead, cx));
                    shell.restore_orchestration(lead, cx);
                    lead
                })
                .unwrap();
            cx.run_until_parked();
            window
                .update(cx, |shell, _, cx| {
                    let rows = shell.sessions[&lead].read(cx).transcript.read(cx);
                    let rows = rows.source_rows();
                    assert_eq!(rows.iter().filter(|r| r.is_prompt()).count(), prompts);
                })
                .unwrap();
        }
    }
}
