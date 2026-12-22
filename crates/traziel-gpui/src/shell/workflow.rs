//! Glue between lead chats and the core workflow. A lead chat's strip emits
//! what the user and the design model did; this records it through
//! `traziel_core::workflow::flow` off the UI thread, pushes the resulting
//! snapshot back, and makes the chats the engine asks for (the independent
//! reviewer, a planner, one per ticket) with the same session creation the
//! orchestrator uses. A chat is tagged with its intent key when it is made,
//! so a restart finds it instead of making another, and a chat is known to
//! have finished by its own session events, never by asking it.
use super::*;
use crate::conversation::{
    Unfinished,
    orchestrator_panel::{Agent, Run as StripRun},
    workflow_strip::{
        DesignTurn, Retry, Turn, WorkflowAnswer, WorkflowApprove, WorkflowDecline, WorkflowDesign,
        WorkflowReply, WorkflowResolve, WorkflowRetryReview, WorkflowRetryStart, WorkflowStart,
        WorkflowTakeOver,
    },
};
use crate::workflow::{
    gate,
    reply::{self, Expect, Failure, Reply},
    test_runs::{Finished, TestRuns},
};
use std::path::Path;
use traziel_core::{
    agent::{AccessMode, Settings},
    workflow::{
        audit,
        contract::Decision,
        engine::Intent,
        flow::{self, Snapshot},
        phase::Phase,
        pipeline,
        settings::Resolved,
        standing::Stage,
        store as wstore,
        ticket::Decision as TicketDecision,
    },
};

/// What a chat the workflow made is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Chat {
    Review,
    Plan,
    /// The design role's chat, when its harness is not the lead's.
    Design,
    Worker(String),
    /// Step 10: the independent verifier of one ticket's version.
    Verify(String),
    /// Steps 11 and 14: the independent review of the whole result.
    Audit,
    /// Step 12: the Librarian.
    Librarian,
}

/// A chat the workflow made, found again by its session.
#[derive(Clone, Debug)]
pub(super) struct Child {
    run: String,
    chat: Chat,
}

#[derive(Default)]
pub(super) struct Flow {
    run: Option<String>,
    /// The first turn of these chats has not begun in this process.
    fresh: HashSet<i64>,
    seen_busy: HashSet<i64>,
    done: HashSet<i64>,
    /// Chats that hold their work and wait: out of quota, or stopped by the
    /// user. They continue in their own session.
    waiting: HashSet<i64>,
    /// What changed since the project was last shown, in a line (set when
    /// the lead is reopened).
    resume: Option<String>,
    /// The lines behind it, shown when the reader opens it.
    resume_detail: Vec<String>,
    /// Which attention items were already announced: each new one is
    /// announced once, with one notification.
    announced: traziel_core::workflow::attention::Announced,
    /// The run-level block the user was last told about.
    told: Option<String>,
    /// Imported and not continued here yet.
    held: bool,
    /// Chats told to stop that still wind down, with the stop to record.
    stopping: HashMap<i64, Intent>,
    /// Actions whose chat could not be made; Retry makes them again.
    unmade: Vec<Intent>,
    since: Since,
    /// Wakes when the next ticket reaches its time limit.
    limit: Option<gpui::Task<()>>,
}
/// When this process took up the run: the time a ticket spent with the app
/// closed is not work.
struct Since(u64);
impl Default for Since {
    fn default() -> Self {
        Self(now())
    }
}
impl Flow {
    /// The chat leads an engineering-workflow run.
    pub(super) fn has_run(&self) -> bool {
        self.run.is_some()
    }
}

fn now() -> u64 {
    traziel_core::time::now_ms()
}

/// What a recorded step asks for next.
struct Applied {
    intents: Vec<Intent>,
    /// `(run, ticket)` handed in: its mandatory checks are next.
    check: Vec<(String, String)>,
    /// What moving the run on ran into, once the step itself was recorded.
    problem: Option<String>,
    /// Checks to run again, also where an earlier pass could be reused.
    force: Vec<(String, String)>,
}
impl Applied {
    fn new(intents: Vec<Intent>) -> Self {
        Self {
            intents,
            check: Vec::new(),
            problem: None,
            force: Vec::new(),
        }
    }
    fn checking(mut self, run: &str, ticket: Option<String>) -> Self {
        self.check.extend(ticket.map(|t| (run.to_owned(), t)));
        self
    }
    fn rerun(&mut self, run: &str, reruns: Vec<pipeline::Rerun>) {
        for rerun in reruns {
            let list = if rerun.force {
                &mut self.force
            } else {
                &mut self.check
            };
            list.push((run.to_owned(), rerun.ticket));
        }
    }
}

use crate::workflow::test_runs::HELD;

/// Why a ticket whose chat asked something waits.
const ANSWER_WAIT: &str = "Waiting for you \u{b7} answer in its chat";

/// How a refusal is shown.
#[derive(Clone, Copy)]
enum Refusal {
    /// Beside the buttons that caused it.
    Notice,
    /// As an error with Retry.
    Failure(Retry),
}

impl Shell {
    /// Called for every chat added: starts looking up its run (or the run it
    /// belongs to) and listens to its strip.
    pub(super) fn observe_workflow(
        &mut self,
        view: &Entity<Conversation>,
        id: i64,
        cx: &mut Context<Self>,
    ) {
        let cwd = view.read(cx).summary.cwd.clone();
        gate::refresh(&cwd, &self.store, cx);
        if self.workflow_checks.is_none() {
            self.listen_to_checks(cx);
        }
        self.observations
            .push(cx.subscribe(view, move |this, _, e: &WorkflowStart, cx| {
                this.workflow_start(id, e.0.clone(), e.1.clone(), cx)
            }));
        self.observations
            .push(cx.subscribe(view, move |this, _, e: &WorkflowDesign, cx| {
                this.workflow_spawn_design(id, e.0.clone(), cx)
            }));
        self.observations
            .push(cx.subscribe(view, move |this, _, e: &WorkflowAnswer, cx| {
                let (question, text) = (e.question.clone(), e.text.clone());
                this.workflow_apply(
                    id,
                    Refusal::Notice,
                    move |store, resolved, run| {
                        flow::answer(store, resolved, run, &question, &text, now())?;
                        Ok(Vec::new())
                    },
                    cx,
                )
            }));
        self.observations
            .push(cx.subscribe(view, move |this, _, e: &WorkflowReply, cx| {
                this.workflow_reply(id, e.0.clone(), cx)
            }));
        self.observations
            .push(cx.subscribe(view, move |this, _, e: &WorkflowApprove, cx| {
                let hash = e.0.clone();
                this.workflow_apply(
                    id,
                    Refusal::Notice,
                    move |store, resolved, run| {
                        Ok(
                            flow::approve(store, resolved, run, &hash, flow::USER, now())?
                                .into_iter()
                                .collect(),
                        )
                    },
                    cx,
                )
            }));
        self.observations
            .push(cx.subscribe(view, move |this, _, e: &WorkflowDecline, cx| {
                let (hash, reason) = (e.hash.clone(), e.reason.clone());
                this.workflow_apply(
                    id,
                    Refusal::Notice,
                    move |store, resolved, run| {
                        flow::decline(
                            store,
                            resolved,
                            run,
                            &hash,
                            flow::USER,
                            reason.as_deref(),
                            now(),
                        )?;
                        Ok(Vec::new())
                    },
                    cx,
                )
            }));
        self.observations.push(
            cx.subscribe(view, move |this, _, e: &WorkflowRetryReview, cx| {
                this.workflow_retry_chat(e.0, e.1.clone(), cx)
            }),
        );
        self.observations.push(
            cx.subscribe(view, move |this, _, _: &WorkflowRetryStart, cx| {
                let unmade = std::mem::take(&mut this.workflows.entry(id).or_default().unmade);
                this.workflow_execute(id, unmade, cx)
            }),
        );
        self.observations
            .push(cx.subscribe(view, move |this, _, e: &WorkflowResolve, cx| {
                this.workflow_resolve(id, e.ticket.clone(), e.at, e.decision, cx)
            }));
        self.observations.push(
            cx.subscribe(view, move |this, _, _: &WorkflowTakeOver, cx| {
                this.workflow_take_over(id, cx)
            }),
        );
        // The chat is not in `sessions` yet: its folder comes from the view.
        self.workflow_load(id, cwd, cx);
    }

    /// The end of a handed-in ticket's automatic checks reaches the gate.
    fn listen_to_checks(&mut self, cx: &mut Context<Self>) {
        let runs = TestRuns::shared(&self.store, cx);
        self.workflow_checks = Some(cx.subscribe(&runs, |this, _, done: &Finished, cx| {
            this.workflow_checks_finished(done.0.clone(), cx)
        }));
    }

    /// Looks up what the store knows of this chat: a lead's run (recovered
    /// without making a second chat), or the run a made chat belongs to.
    fn workflow_load(&mut self, id: i64, cwd: String, cx: &mut Context<Self>) {
        let store = self.store.clone();
        enum Found {
            Nothing,
            Child(String, String),
            Lead(
                Box<Snapshot>,
                flow::Recovered,
                Option<(String, Vec<String>)>,
            ),
        }
        let work = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            if let Some((run, key)) = wstore::session_action(&store, id)? {
                return Ok::<_, String>(Found::Child(run, key));
            }
            let Some(run) = wstore::lead_run(&store, id)? else {
                return Ok(Found::Nothing);
            };
            let resolved = flow::resolved(&store, Path::new(&cwd))?;
            // Imported and not taken over: shown as it was left.
            let recovered = if flow::held(&store, &run)? {
                flow::Recovered::default()
            } else {
                flow::recover(&store, &resolved, &run, now())?
            };
            // Coming back: what changed since the project was last shown.
            let resume = traziel_core::workflow::resume::since_last_seen_for(
                &store,
                Path::new(&cwd),
                Some(&run),
            )
            .ok()
            .flatten()
            .map(|r| (r.brief(), r.details()));
            Ok(Found::Lead(
                Box::new(flow::snapshot(&store, &run)?),
                recovered,
                resume,
            ))
        });
        cx.spawn(async move |this, cx| {
            let found = work.await;
            let _ = this.update(cx, |this, cx| {
                let Some(view) = this.sessions.get(&id).cloned() else {
                    return;
                };
                match found {
                    Ok(Found::Nothing) | Err(_) => {
                        view.update(cx, |v, cx| v.set_workflow_snapshot(None, cx))
                    }
                    Ok(Found::Child(run, key)) => {
                        let chat = if key.starts_with("verify:") {
                            Chat::Verify(key.split(':').nth(1).unwrap_or_default().to_owned())
                        } else if key.starts_with("reconcile:") {
                            Chat::Librarian
                        } else if key.starts_with("audit:") {
                            Chat::Audit
                        } else if key.starts_with("review:") {
                            Chat::Review
                        } else if key.starts_with("plan:") {
                            Chat::Plan
                        } else if key.starts_with("design:") {
                            Chat::Design
                        } else {
                            Chat::Worker(key.rsplit(':').nth(1).unwrap_or_default().to_owned())
                        };
                        view.update(cx, |v, _| v.set_workflow_excluded());
                        this.workflow_children.insert(id, Child { run, chat });
                        this.workflow_child_changed(id, cx);
                    }
                    Ok(Found::Lead(snapshot, recovered, resume)) => {
                        let flow = this.workflows.entry(id).or_default();
                        flow.run = Some(snapshot.run.clone());
                        (flow.resume, flow.resume_detail) = match resume {
                            Some((brief, detail)) => (Some(brief), detail),
                            None => (None, Vec::new()),
                        };
                        // Chats made before the restart: load them, so their
                        // finished turns are seen.
                        let flow = this.workflows.entry(id).or_default();
                        flow.waiting.extend(recovered.waiting);
                        flow.done.extend(recovered.settled);
                        for (intent, session) in recovered.chats {
                            let settled = this.workflows[&id].done.contains(&session);
                            let chat = chat_of(&intent);
                            this.workflow_children.insert(
                                session,
                                Child {
                                    run: snapshot.run.clone(),
                                    chat,
                                },
                            );
                            if !settled && this.take_up_session(session, cx) {
                                this.workflow_child_changed(session, cx);
                            }
                        }
                        view.update(cx, |v, cx| {
                            v.set_workflow_snapshot(Some((*snapshot).clone()), cx)
                        });
                        this.workflow_publish(id, &snapshot, cx);
                        this.workflow_execute(id, recovered.redo, cx);
                        let runs = TestRuns::shared(&this.store, cx);
                        for ticket in recovered.check {
                            let key = (snapshot.run.clone(), ticket);
                            runs.update(cx, |runs, cx| runs.auto_run(&key, false, cx));
                        }
                        if !snapshot.cancelled && !snapshot.held && snapshot.phase < Phase::Report {
                            view.update(cx, |v, cx| v.take_up_turn(cx));
                            if !snapshot.tickets.is_empty() {
                                this.workflow_advance(&snapshot.run, cx);
                            }
                            this.workflow_watch_limit(id, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn workflow_start(
        &mut self,
        lead: i64,
        text: String,
        design: Option<DesignTurn>,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.sessions.get(&lead) else {
            return;
        };
        let cwd = view.read(cx).summary.cwd.clone();
        let store = self.store.clone();
        let work = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            let resolved = flow::resolved(&store, Path::new(&cwd))?;
            let run = flow::start(&store, lead, &cwd, &text, &resolved, now())?;
            flow::snapshot(&store, &run)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                let Some(view) = this.sessions.get(&lead).cloned() else {
                    return;
                };
                match result {
                    Ok(snapshot) => {
                        this.workflows.entry(lead).or_default().run = Some(snapshot.run.clone());
                        view.update(cx, |v, cx| v.set_workflow_snapshot(Some(snapshot), cx));
                        // The recorded request is what the design chat answers.
                        if let Some(design) = design {
                            this.workflow_spawn_design(lead, design, cx);
                        }
                    }
                    Err(error) => view.update(cx, |v, cx| {
                        v.set_workflow_failure(
                            Failure {
                                brief: "The request could not be recorded".into(),
                                detail: error,
                            },
                            Retry::Turn(Turn::Design),
                            cx,
                        )
                    }),
                }
            });
        })
        .detach();
    }

    /// One recorded step: `step` runs on the store, in the background, for the
    /// chat's run; its snapshot goes back to the chat and the chats it asks
    /// for are made.
    fn workflow_apply(
        &mut self,
        lead: i64,
        refusal: Refusal,
        step: impl FnOnce(&traziel_core::store::Store, &Resolved, &str) -> Result<Vec<Intent>, String>
        + Send
        + 'static,
        cx: &mut Context<Self>,
    ) {
        self.workflow_apply_with(
            lead,
            refusal,
            move |store, resolved, run| step(store, resolved, run).map(Applied::new),
            cx,
        )
    }

    /// [`Self::workflow_apply`] for a step that may also hand in tickets,
    /// whose mandatory checks then run.
    fn workflow_apply_with(
        &mut self,
        lead: i64,
        refusal: Refusal,
        step: impl FnOnce(&traziel_core::store::Store, &Resolved, &str) -> Result<Applied, String>
        + Send
        + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.sessions.get(&lead) else {
            return;
        };
        let cwd = view.read(cx).summary.cwd.clone();
        let store = self.store.clone();
        let work = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            let run = wstore::lead_run(&store, lead)?
                .ok_or("This chat has no workflow run; send the request again.")?;
            let resolved = flow::resolved(&store, Path::new(&cwd))?;
            let result = if flow::held(&store, &run)? {
                Err(HELD.to_owned())
            } else {
                step(&store, &resolved, &run)
            };
            // Whatever was recorded, the run goes on as far as it can alone.
            let result = result.map(|mut applied| {
                // The step may have changed the project's settings.
                match flow::resolved(&store, Path::new(&cwd))
                    .and_then(|resolved| flow::advance(&store, &resolved, &run, now()))
                {
                    Ok(due) => {
                        applied.intents.extend(due.intents);
                        applied.rerun(&run, due.reruns);
                    }
                    Err(error) => applied.problem = Some(error),
                }
                applied
            });
            // Whatever happened, the card shows what is stored.
            let snapshot = flow::snapshot(&store, &run).ok();
            Ok::<_, String>((result, snapshot))
        });
        cx.spawn(async move |this, cx| {
            let outcome = work.await;
            let _ = this.update(cx, |this, cx| {
                let Some(view) = this.sessions.get(&lead).cloned() else {
                    return;
                };
                let (result, snapshot) = match outcome {
                    Ok(done) => done,
                    Err(error) => {
                        this.workflow_refuse(&view, refusal, error, cx);
                        return;
                    }
                };
                if let Some(snapshot) = snapshot {
                    view.update(cx, |v, cx| {
                        v.set_workflow_snapshot(Some(snapshot.clone()), cx)
                    });
                    this.workflow_publish(lead, &snapshot, cx);
                }
                // An open board shows what is stored now: a ticket that ran out
                // of retries leaves its column without a manual Refresh.
                if let Some(board) = &this.board {
                    board.update(cx, |board, cx| board.reload(false, cx));
                }
                match result {
                    Ok(applied) => {
                        // Step 9: the handed-in ticket's mandatory checks run
                        // now, on their own thread; the gate follows.
                        let runs = TestRuns::shared(&this.store, cx);
                        for key in applied.check {
                            runs.update(cx, |runs, cx| runs.auto_run(&key, false, cx));
                        }
                        for key in applied.force {
                            runs.update(cx, |runs, cx| runs.auto_run(&key, true, cx));
                        }
                        this.workflow_execute(lead, applied.intents, cx);
                        if let Some(problem) = applied.problem {
                            this.workflow_refuse(&view, Refusal::Notice, problem, cx);
                        }
                    }
                    Err(error) => this.workflow_refuse(&view, refusal, error, cx),
                }
                this.workflow_watch_limit(lead, cx);
            });
        })
        .detach();
    }

    /// Sleeps until the next ticket reaches its time limit, then fails that
    /// attempt and stops its chat. Every recorded step may move that moment,
    /// so each one sets it again; with nothing at work nothing is awake.
    fn workflow_watch_limit(&mut self, lead: i64, cx: &mut Context<Self>) {
        let Some(view) = self.sessions.get(&lead) else {
            return;
        };
        let cwd = view.read(cx).summary.cwd.clone();
        let Some(flow) = self.workflows.get_mut(&lead) else {
            return;
        };
        let Some(run) = flow.run.clone() else {
            return;
        };
        let since = flow.since.0;
        let store = self.store.clone();
        let next = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            let resolved = flow::resolved(&store, Path::new(&cwd))?;
            flow::next_deadline(&store, &resolved, &run, since)
        });
        flow.limit = Some(cx.spawn(async move |this, cx| {
            let Ok(Some(at)) = next.await else {
                return;
            };
            cx.background_executor()
                .timer(std::time::Duration::from_millis(at.saturating_sub(now())))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.workflow_apply(
                    lead,
                    Refusal::Notice,
                    move |store, resolved, run| flow::expire(store, resolved, run, since, now()),
                    cx,
                )
            });
        }));
    }

    /// The user answers a ticket that was handed to them (the strip's row or
    /// the board's detail). The core records the decision once; what it asks
    /// for next (another dispatch, the checks of the version on disk) runs
    /// like it does for any ticket.
    pub(super) fn workflow_resolve(
        &mut self,
        lead: i64,
        ticket: String,
        at: u64,
        decision: TicketDecision,
        cx: &mut Context<Self>,
    ) {
        self.workflow_apply_with(
            lead,
            Refusal::Notice,
            move |store, resolved, run| {
                let done = pipeline::resolve(store, resolved, run, &ticket, at, decision, now())?;
                let intents = done.stops.into_iter().chain(done.next).collect();
                Ok(Applied::new(intents).checking(run, done.check.then_some(ticket)))
            },
            cx,
        );
    }

    /// The same answer from the board, which knows the run, not the lead.
    pub(super) fn workflow_resolve_run(
        &mut self,
        run: &str,
        ticket: String,
        at: u64,
        decision: TicketDecision,
        cx: &mut Context<Self>,
    ) {
        if let Some(lead) = self.workflow_lead_of(run) {
            self.workflow_resolve(lead, ticket, at, decision, cx);
        }
    }

    fn workflow_refuse(
        &mut self,
        view: &Entity<Conversation>,
        refusal: Refusal,
        error: String,
        cx: &mut Context<Self>,
    ) {
        view.update(cx, |v, cx| match refusal {
            Refusal::Notice => v.set_workflow_notice(Some(error), cx),
            Refusal::Failure(retry) => v.set_workflow_failure(
                Failure {
                    brief: match retry {
                        Retry::Chat(_) => "The reply could not be used",
                        Retry::Start => "The chat could not be started",
                        _ => "The proposal could not be used",
                    }
                    .into(),
                    detail: error,
                },
                retry,
                cx,
            ),
        });
    }

    /// A model's reply, read: recorded by the core.
    fn workflow_reply(&mut self, lead: i64, reply: Reply, cx: &mut Context<Self>) {
        match reply {
            Reply::Questions(drafts) => self.workflow_apply(
                lead,
                Refusal::Failure(Retry::Turn(Turn::Design)),
                move |store, resolved, run| {
                    flow::ask(store, resolved, run, lead, &drafts, now())?;
                    Ok(Vec::new())
                },
                cx,
            ),
            Reply::Contract(draft) => self.workflow_apply(
                lead,
                Refusal::Failure(Retry::Turn(Turn::Design)),
                move |store, resolved, run| {
                    let (_, intent) = flow::propose(store, resolved, run, lead, &draft, now())?;
                    Ok(intent.into_iter().collect())
                },
                cx,
            ),
            Reply::Plan(plan, covers) => self.workflow_apply(
                lead,
                Refusal::Failure(Retry::Turn(Turn::Plan)),
                move |store, resolved, run| flow::plan(store, resolved, run, &plan, &covers, now()),
                cx,
            ),
            // Only a reviewer, a verifier or a Librarian chat writes these.
            Reply::Review(_) | Reply::Verdict(_) | Reply::Docs(_) | Reply::Audit(_) => {}
        }
    }

    // ----- making the chats the engine asks for -----------------------------

    fn workflow_execute(&mut self, lead: i64, intents: Vec<Intent>, cx: &mut Context<Self>) {
        for intent in intents {
            match &intent {
                Intent::Plan {
                    separate: false, ..
                } => {
                    if let Some(view) = self.sessions.get(&lead) {
                        view.update(cx, |v, cx| v.start_plan_turn(None, cx));
                    }
                }
                Intent::Review { .. }
                | Intent::Plan { .. }
                | Intent::Dispatch { .. }
                | Intent::Verify { .. }
                | Intent::Audit { .. }
                | Intent::Reconcile { .. } => self.workflow_spawn(lead, intent, cx),
                Intent::Stop { session, .. } => {
                    if let Ok(id) = session.parse() {
                        self.workflow_stop_chat(lead, id, intent, cx);
                    }
                }
                // The chat itself already stopped or continued.
                Intent::Pause { .. } | Intent::Resume { .. } => {}
            }
        }
    }

    /// Stops a chat whose work no longer counts. Until it has really stopped
    /// it may still write, so only then is the stop recorded and its ticket's
    /// files free for the next attempt.
    fn workflow_stop_chat(&mut self, lead: i64, id: i64, stop: Intent, cx: &mut Context<Self>) {
        let flow = self.workflows.entry(lead).or_default();
        flow.done.insert(id);
        flow.waiting.remove(&id);
        flow.stopping.insert(id, stop);
        if let Some(chat) = self.sessions.get(&id) {
            chat.update(cx, |v, cx| v.release(cx));
        }
        self.workflow_chat_stopped(lead, id, cx);
    }

    fn workflow_chat_stopped(&mut self, lead: i64, id: i64, cx: &mut Context<Self>) {
        if self
            .sessions
            .get(&id)
            .is_some_and(|chat| chat.read(cx).winding_down())
        {
            return;
        }
        let Some(stop) = self
            .workflows
            .get_mut(&lead)
            .and_then(|flow| flow.stopping.remove(&id))
        else {
            return;
        };
        self.workflow_apply(
            lead,
            Refusal::Notice,
            move |store, resolved, run| {
                flow::chat_stopped(store, resolved, run, &stop, now())?;
                Ok(Vec::new())
            },
            cx,
        );
    }

    fn workflow_spawn(&mut self, lead: i64, intent: Intent, cx: &mut Context<Self>) {
        let Some(view) = self.sessions.get(&lead) else {
            return;
        };
        let Some(run) = self.workflows.get(&lead).and_then(|f| f.run.clone()) else {
            return;
        };
        let lead_chat = view.read(cx);
        // A lead still being read at start (recovery) has no settings of its
        // own yet: its stored ones are the user's access and model.
        let (cwd, lead_provider, lead_settings, lead_loaded) = (
            lead_chat.summary.cwd.clone(),
            lead_chat.summary.provider.clone(),
            lead_chat.lead_settings(),
            lead_chat.settings_loaded(),
        );
        let (harness, model) = match &intent {
            Intent::Review { harness, model, .. }
            | Intent::Plan { harness, model, .. }
            | Intent::Dispatch { harness, model, .. }
            | Intent::Verify { harness, model, .. }
            | Intent::Audit { harness, model, .. }
            | Intent::Reconcile { harness, model, .. } => (harness.clone(), model.clone()),
            _ => return,
        };
        // Only implementers and the Librarian (documents only) write; the
        // reviewer, the verifier and the planner read.
        let writes = matches!(intent, Intent::Dispatch { .. } | Intent::Reconcile { .. });
        let chat = chat_of(&intent);
        let key = intent.key();
        let store = self.store.clone();
        let task_intent = intent.clone();
        let work = cx.background_executor().spawn(async move {
            // A fix starts from what its closest existing test says of the
            // code as it is: taken once, before the chat can change anything.
            if let Intent::Dispatch {
                ticket, attempt: 1, ..
            } = &task_intent
            {
                baseline_before_dispatch(&store, &cwd, &run, &key, ticket);
            }
            let store = locked(&store)?;
            let lead_settings = if lead_loaded {
                lead_settings
            } else {
                store.agent_settings(lead)?.unwrap_or(lead_settings)
            };
            let settings = chat_settings(&lead_settings, &lead_provider, &harness, model, writes);
            let resolved = flow::resolved(&store, Path::new(&cwd))?;
            let (title, prompt) = chat_prompt(&store, &resolved, &run, &task_intent)?;
            // A chat made before a restart is found by its key, never repeated.
            let existing = wstore::session_for(&store, &run, &key)?;
            if existing.is_none()
                && !flow::chat_wanted(&store, &resolved, &run, &task_intent, now())?
            {
                return Ok(None);
            }
            let summary = match existing {
                Some(_) => None,
                None => {
                    let mut summary = store.create(&harness, &cwd)?;
                    summary.title = title.clone();
                    store.title(summary.id, &title)?;
                    store.save_agent_settings(summary.id, &settings)?;
                    Some(summary)
                }
            };
            let session = summary
                .as_ref()
                .map(|s| s.id)
                .or(existing)
                .ok_or("no session")?;
            let stops = flow::chat_created(&store, &resolved, &run, &task_intent, session, now())?;
            store.save_started_link(session, lead)?;
            // The ticket now names its chat: its agent row is that chat's row.
            let snapshot = flow::snapshot(&store, &run).ok();
            Ok::<_, String>(Some((
                summary, session, settings, prompt, run, title, snapshot, stops,
            )))
        });
        cx.spawn(async move |this, cx| {
            let made = work.await;
            let _ = this.update(cx, |this, cx| {
                match made {
                    // Given up while its chat was on its way: none was made.
                    Ok(None) => {}
                    Ok(Some((summary, session, settings, prompt, run, title, snapshot, stops))) => {
                        if !stops.is_empty() {
                            this.workflow_execute(lead, stops, cx);
                            return;
                        }
                        this.workflow_leads.insert(lead);
                        this.started_by.insert(session, lead);
                        let fresh = summary.is_some();
                        if let Some(summary) = summary {
                            this.add(summary, cx);
                        } else {
                            this.ensure_session(session, cx);
                        }
                        let Some(chat_view) = this.sessions.get(&session).cloned() else {
                            return;
                        };
                        chat_view.update(cx, |v, _| v.set_workflow_excluded());
                        if let Some(snapshot) = snapshot {
                            this.workflow_publish(lead, &snapshot, cx);
                        }
                        // Only a chat made now is a delegation to show; one found
                        // again after a restart is already where it was.
                        if fresh && let Chat::Worker(ticket) = &chat {
                            let label = title.strip_prefix("Agent · ").unwrap_or(&title);
                            this.begin_delegation(lead, &run, ticket, label, session, cx);
                        }
                        this.workflow_children.insert(
                            session,
                            Child {
                                run,
                                chat: chat.clone(),
                            },
                        );
                        let flow = this.workflows.entry(lead).or_default();
                        flow.fresh.insert(session);
                        chat_view
                            .update(cx, |v, cx| v.install_transfer(settings, Some(prompt), cx));
                        if chat == Chat::Review
                            && let Some(lead_view) = this.sessions.get(&lead)
                        {
                            lead_view
                                .update(cx, |v, cx| v.set_workflow_reviewer(Some(session), cx));
                        }
                        this.invalidate_chrome(cx);
                    }
                    // A ticket's attempt fails: the engine retries it or hands
                    // it to the user, as after any other failure.
                    Err(error) if matches!(chat, Chat::Worker(_)) => this.workflow_apply(
                        lead,
                        Refusal::Notice,
                        move |store, resolved, run| {
                            flow::chat_failed(store, resolved, run, &intent, &error, now())?;
                            Ok(Vec::new())
                        },
                        cx,
                    ),
                    Err(error) => {
                        this.workflows.entry(lead).or_default().unmade.push(intent);
                        if let Some(view) = this.sessions.get(&lead).cloned() {
                            let refusal = Refusal::Failure(Retry::Start);
                            this.workflow_refuse(&view, refusal, error, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// A ticket was just handed to chat `session`: show it once, from where
    /// the user saw the ticket to the chat's row.
    pub(super) fn begin_delegation(
        &mut self,
        lead: i64,
        run: &str,
        ticket: &str,
        label: &str,
        session: i64,
        cx: &mut Context<Self>,
    ) {
        use crate::delegation_motion::{Began, Delegations, MARK, Spot};
        let board = self.active_app_view == Some(super::app_views::AppView::Board);
        let from = if board {
            vec![Spot::Card(format!("ticket:{run}:{ticket}"))]
        } else {
            vec![
                Spot::Strip(lead, ticket.into()),
                Spot::Strip(lead, String::new()),
                Spot::Row(lead),
            ]
        };
        let reduced = cx.reduce_motion();
        let began = cx.default_global::<Delegations>().begin(
            label,
            session,
            &from,
            vec![Spot::Row(session), Spot::Row(lead)],
            reduced,
            std::time::Instant::now(),
        );
        self.invalidate_chrome(cx);
        // An open board shows the new chat on its card at once.
        if let Some(board) = &self.board {
            board.update(cx, |board, cx| board.reload(false, cx));
        }
        let travel = matches!(began, Began::Travel);
        cx.spawn(async move |this, cx| {
            let wait = |cx: &gpui::AsyncApp, ms: u64| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(ms))
            };
            let mut elapsed = 0;
            if travel {
                elapsed = 1100;
                wait(cx, elapsed).await;
                let _ = this.update(cx, |_, cx| {
                    cx.default_global::<Delegations>()
                        .settle(std::time::Instant::now());
                    cx.notify();
                });
            }
            wait(cx, (MARK.as_millis() as u64).saturating_sub(elapsed) + 50).await;
            let _ = this.update(cx, |this, cx| {
                cx.default_global::<Delegations>()
                    .settle(std::time::Instant::now());
                this.invalidate_chrome(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn workflow_lead_of(&self, run: &str) -> Option<i64> {
        self.workflows
            .iter()
            .find(|(_, f)| f.run.as_deref() == Some(run))
            .map(|(lead, _)| *lead)
    }

    /// The design role's own chat: made once for the turn's key, read-only,
    /// told what the lead chat would have been told. Its reply is read like
    /// any other and recorded by the core.
    fn workflow_spawn_design(&mut self, lead: i64, turn: DesignTurn, cx: &mut Context<Self>) {
        let Some(view) = self.sessions.get(&lead).cloned() else {
            return;
        };
        let Some(run) = self.workflows.get(&lead).and_then(|f| f.run.clone()) else {
            self.workflow_refuse(
                &view,
                Refusal::Failure(Retry::Turn(Turn::Design)),
                "This chat has no workflow run; send the request again.".into(),
                cx,
            );
            return;
        };
        let (cwd, lead_provider, lead_settings) = {
            let lead_chat = view.read(cx);
            (
                lead_chat.summary.cwd.clone(),
                lead_chat.summary.provider.clone(),
                lead_chat.lead_settings(),
            )
        };
        let harness = turn.assignment.harness.clone();
        let settings = chat_settings(
            &lead_settings,
            &lead_provider,
            &harness,
            turn.assignment.model.clone(),
            false,
        );
        let title = match turn.role {
            traziel_core::workflow::settings::Role::Clarify => "Clarify · request",
            _ => "Design · contract",
        }
        .to_owned();
        let key = turn.key.clone();
        let store = self.store.clone();
        let made_settings = settings.clone();
        let work = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            let existing = wstore::session_for(&store, &run, &key)?;
            let summary = match existing {
                Some(_) => None,
                None => {
                    let mut summary = store.create(&harness, &cwd)?;
                    summary.title = title.clone();
                    store.title(summary.id, &title)?;
                    store.save_agent_settings(summary.id, &made_settings)?;
                    Some(summary)
                }
            };
            let session = summary
                .as_ref()
                .map(|s| s.id)
                .or(existing)
                .ok_or("no session")?;
            wstore::tag_session(&store, &run, &key, session)?;
            store.save_started_link(session, lead)?;
            Ok::<_, String>((summary, session, run))
        });
        cx.spawn(async move |this, cx| {
            let made = work.await;
            let _ = this.update(cx, |this, cx| {
                match made {
                    Ok((summary, session, run)) => {
                        this.workflow_leads.insert(lead);
                        this.started_by.insert(session, lead);
                        if let Some(summary) = summary {
                            this.add(summary, cx);
                        } else {
                            this.ensure_session(session, cx);
                        }
                        let Some(chat_view) = this.sessions.get(&session).cloned() else {
                            return;
                        };
                        chat_view.update(cx, |v, _| v.set_workflow_excluded());
                        this.workflow_children.insert(
                            session,
                            Child {
                                run,
                                chat: Chat::Design,
                            },
                        );
                        let flow = this.workflows.entry(lead).or_default();
                        flow.done.remove(&session);
                        flow.seen_busy.remove(&session);
                        flow.fresh.insert(session);
                        chat_view.update(cx, |v, cx| {
                            v.install_transfer(settings, Some(turn.prepared.clone()), cx)
                        });
                        if let Some(lead_view) = this.sessions.get(&lead) {
                            lead_view
                                .update(cx, |v, cx| v.set_workflow_designer(Some(session), cx));
                        }
                        this.invalidate_chrome(cx);
                    }
                    Err(error) => {
                        if let Some(view) = this.sessions.get(&lead).cloned() {
                            this.workflow_refuse(
                                &view,
                                Refusal::Failure(Retry::Turn(Turn::Design)),
                                format!("Could not start the chat: {error}"),
                                cx,
                            );
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ----- seeing a chat finish ---------------------------------------------

    /// Called on every session event: a chat the workflow made is read once
    /// it is idle after its turn.
    pub(super) fn workflow_session_changed(&mut self, id: i64, cx: &mut Context<Self>) {
        if self.workflow_children.contains_key(&id) {
            self.workflow_child_changed(id, cx);
        }
    }

    fn workflow_child_changed(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(child) = self.workflow_children.get(&id).cloned() else {
            return;
        };
        let Some(lead) = self
            .workflows
            .iter()
            .find(|(_, f)| f.run.as_deref() == Some(child.run.as_str()))
            .map(|(lead, _)| *lead)
        else {
            return;
        };
        let Some(view) = self.sessions.get(&id).cloned() else {
            return;
        };
        let flow = self.workflows.entry(lead).or_default();
        if flow.stopping.contains_key(&id) {
            self.workflow_chat_stopped(lead, id, cx);
            return;
        }
        if flow.done.contains(&id) {
            return;
        }
        let chat = view.read(cx);
        let worker = matches!(child.chat, Chat::Worker(_));
        if chat.busy {
            flow.seen_busy.insert(id);
            flow.fresh.remove(&id);
            if worker && chat.needs_approval() {
                // The user's time to answer is not the ticket's.
                if flow.waiting.insert(id) {
                    self.workflow_wait(lead, id, &child.chat, Some(ANSWER_WAIT), cx);
                }
            } else if flow.waiting.remove(&id) {
                self.workflow_wait(lead, id, &child.chat, None, cx);
            }
            return;
        }
        if !chat.ready_for_external(cx) {
            return;
        }
        let ran = flow.seen_busy.contains(&id);
        match chat.unfinished() {
            // Not a failed turn: the chat keeps its work and continues in its
            // own session once the limit resets.
            Some(Unfinished::Quota { known_reset }) => {
                if flow.waiting.insert(id) {
                    if ran {
                        view.update(cx, |v, cx| v.resume_at_reset(cx));
                    }
                    let reason = super::orchestration::quota_wait(known_reset);
                    self.workflow_wait(lead, id, &child.chat, Some(reason), cx);
                }
                return;
            }
            Some(Unfinished::Stopped) if flow.waiting.contains(&id) => return,
            Some(Unfinished::Stopped) if ran && worker => {
                flow.waiting.insert(id);
                let reason = super::orchestration::STOPPED_WAIT;
                self.workflow_wait(lead, id, &child.chat, Some(reason), cx);
                return;
            }
            // The app closed in the middle of this turn: what it wrote is not
            // an answer. It continues where it was, in the same session.
            Some(Unfinished::Stopped | Unfinished::Closed) if !ran => {
                if chat.summary.provider_id.is_some() {
                    view.update(cx, |v, cx| v.continue_turn(cx));
                } else if flow.fresh.insert(id) {
                    self.workflow_restart_chat(lead, id, child, cx);
                }
                return;
            }
            _ => {}
        }
        let rows = chat.transcript.read(cx).source_rows();
        // A design chat may be asked again: only its latest turn counts.
        let from = if child.chat == Chat::Design {
            rows.iter()
                .rposition(|row| row.role == "user" || row.role == "mono-system")
                .unwrap_or(0)
        } else {
            0
        };
        let text: String = rows[from..]
            .iter()
            .filter(|row| row.role == "assistant")
            .map(|row| row.text.as_str())
            .collect();
        let replied = !text.trim().is_empty();
        let ended = replied || flow.seen_busy.contains(&id);
        if !ended {
            if flow.fresh.contains(&id) || child.chat == Chat::Design {
                return;
            }
            // Made before a restart and never started: ask it now, once.
            flow.fresh.insert(id);
            self.workflow_restart_chat(lead, id, child, cx);
            return;
        }
        flow.done.insert(id);
        flow.waiting.remove(&id);
        // The turn's end is a hand-in at most; the engine decides what that is.
        let (success, report) = chat.external_outcome(cx);
        let touched = traziel_core::response::edited_files(rows);
        match child.chat {
            Chat::Review => self.workflow_review_ended(lead, id, &text, cx),
            Chat::Plan => match reply::read(&text, Expect::Plan) {
                Ok(reply) => self.workflow_reply(lead, reply, cx),
                Err(failure) => self.workflow_chat_failed(lead, id, failure, cx),
            },
            // A turn that failed has no proposal: say what failed.
            Chat::Design if !success => self.workflow_chat_failed(
                lead,
                id,
                reply::Failure {
                    brief: "The design chat failed".into(),
                    detail: report,
                },
                cx,
            ),
            Chat::Design => self.workflow_design_ended(lead, id, &text, cx),
            Chat::Verify(_) => self.workflow_verify_ended(lead, id, &text, cx),
            Chat::Librarian => self.workflow_docs_ended(lead, id, &text, cx),
            Chat::Audit => self.workflow_audit_ended(lead, id, &text, cx),
            Chat::Worker(ticket) => {
                self.workflow_worker_ended(lead, id, ticket, success, report, touched, cx)
            }
        }
    }

    /// A chat of the run waits (`Some(reason)`) or works again. A
    /// ticket's chat pauses its ticket; the others hold the run's next step,
    /// so the lead's strip says it.
    fn workflow_wait(
        &mut self,
        lead: i64,
        id: i64,
        chat: &Chat,
        reason: Option<&'static str>,
        cx: &mut Context<Self>,
    ) {
        if let Chat::Worker(ticket) = chat {
            let ticket = ticket.clone();
            self.workflow_apply(
                lead,
                Refusal::Notice,
                move |store, resolved, run| {
                    flow::worker_waits(store, resolved, run, &ticket, id, reason, now())?;
                    Ok(Vec::new())
                },
                cx,
            );
        } else if let Some(view) = self.sessions.get(&lead) {
            let who = match chat {
                Chat::Review => "The contract reviewer",
                Chat::Plan => "The planner",
                Chat::Design => "The design chat",
                Chat::Verify(_) => "The verifier",
                Chat::Audit => "The final reviewer",
                Chat::Librarian | Chat::Worker(_) => "The Librarian",
            };
            let notice = reason.map(|reason| format!("{who}: {reason}"));
            view.update(cx, |v, cx| v.set_workflow_notice(notice, cx));
        }
    }

    /// A ticket's implementer chat ended its turn (step 8). A clean end hands
    /// the version in and its mandatory checks run at once (step 9); anything
    /// else fails the attempt.
    #[allow(clippy::too_many_arguments)]
    fn workflow_worker_ended(
        &mut self,
        lead: i64,
        session: i64,
        ticket: String,
        success: bool,
        report: String,
        touched: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        self.workflow_apply_with(
            lead,
            Refusal::Notice,
            move |store, resolved, run| {
                if !flow::is_current_worker(store, resolved, run, &ticket, session)? {
                    return Ok(Applied::new(Vec::new()));
                }
                // It ended, so it waits for nobody.
                flow::worker_waits(store, resolved, run, &ticket, session, None, now())?;
                let done = flow::worker_finished_touching(
                    store,
                    resolved,
                    run,
                    &ticket,
                    success,
                    &report,
                    &touched,
                    now(),
                )?;
                Ok(Applied::new(done.intents).checking(run, done.submitted.then_some(ticket)))
            },
            cx,
        );
    }

    /// A handed-in ticket's mandatory checks ended. The gate reads them: all
    /// passed and the verifier is asked for; one failed and the attempt
    /// fails with that reason (a retry follows by the engine's rules);
    /// nothing is asked of a model about whether a process ended.
    fn workflow_checks_finished(&mut self, key: (String, String), cx: &mut Context<Self>) {
        let Some(lead) = self.workflow_lead_of(&key.0) else {
            return;
        };
        let ticket = key.1;
        self.workflow_apply(
            lead,
            Refusal::Notice,
            move |store, resolved, run| match pipeline::settle(
                store,
                resolved,
                run,
                &ticket,
                now(),
            )? {
                pipeline::Settled::Retry { next, .. } => Ok(next),
                // Every mandatory check passed: the verifier is asked for.
                pipeline::Settled::Verify(asked) => Ok(asked.into_iter().collect()),
                // Without a command only the user can go on: the strip says so.
                pipeline::Settled::NeedsCommand(_)
                | pipeline::Settled::Waiting(_)
                | pipeline::Settled::Idle(_) => Ok(Vec::new()),
            },
            cx,
        );
    }

    /// The design chat's turn ended: its reply is read like the lead's own
    /// would be. An unusable one is an error with Retry for that chat.
    fn workflow_design_ended(&mut self, lead: i64, id: i64, text: &str, cx: &mut Context<Self>) {
        match reply::read(text, Expect::Design) {
            Ok(reply) => {
                if let Some(view) = self.sessions.get(&lead) {
                    view.update(cx, |v, cx| v.set_workflow_designer(None, cx));
                }
                self.workflow_reply(lead, reply, cx)
            }
            Err(failure) => self.workflow_chat_failed(lead, id, failure, cx),
        }
    }

    fn workflow_review_ended(&mut self, lead: i64, id: i64, text: &str, cx: &mut Context<Self>) {
        match reply::read(text, Expect::Review) {
            Ok(Reply::Review(verdict)) => {
                self.workflow_apply(
                    lead,
                    Refusal::Failure(Retry::Chat(id)),
                    move |store, resolved, run| {
                        flow::review(store, resolved, run, id, &verdict, now()).map(|decision| {
                            let _ = decision == Decision::Pass;
                            Vec::new()
                        })
                    },
                    cx,
                );
                if let Some(view) = self.sessions.get(&lead) {
                    view.update(cx, |v, cx| v.set_workflow_reviewer(None, cx));
                }
            }
            Ok(_) => {}
            Err(failure) => self.workflow_chat_failed(lead, id, failure, cx),
        }
    }

    /// The verifier chat's turn ended: its verdict is read like a review. A
    /// PASS closes the ticket through the core's gate; a FAIL fails the
    /// attempt with the findings and the implementer is asked again.
    fn workflow_verify_ended(&mut self, lead: i64, id: i64, text: &str, cx: &mut Context<Self>) {
        match reply::read(text, Expect::Verdict) {
            Ok(Reply::Verdict(verdict)) => self.workflow_apply(
                lead,
                Refusal::Failure(Retry::Chat(id)),
                move |store, resolved, run| {
                    let judged = flow::record_verdict(store, resolved, run, id, &verdict, now())?;
                    match judged.problem {
                        Some(why) => Err(format!("Verified, but it could not be closed: {why}")),
                        None => Ok(judged.intents),
                    }
                },
                cx,
            ),
            Ok(_) => {}
            Err(failure) => self.workflow_chat_failed(lead, id, failure, cx),
        }
    }

    /// The Librarian's turn ended: the documents are recorded as reconciled
    /// by it and the re-lint and link check run at once on exactly those.
    fn workflow_docs_ended(&mut self, lead: i64, id: i64, text: &str, cx: &mut Context<Self>) {
        match reply::read(text, Expect::Docs) {
            Ok(Reply::Docs(report)) => self.workflow_apply(
                lead,
                Refusal::Failure(Retry::Chat(id)),
                move |store, resolved, run| match flow::record_docs(
                    store,
                    resolved,
                    run,
                    id,
                    &report,
                    now(),
                )? {
                    flow::Reconciled::NeedsDecision(what) => Err(format!(
                        "The Librarian needs a decision before the documents match: {what}"
                    )),
                    flow::Reconciled::Done {
                        passed: false,
                        summary,
                        ..
                    } => Err(format!("The documents were recorded, but {summary}")),
                    _ => Ok(Vec::new()),
                },
                cx,
            ),
            Ok(_) => {}
            Err(failure) => self.workflow_chat_failed(lead, id, failure, cx),
        }
    }

    /// The final reviewer's turn ended: what it says of the tickets working
    /// together and of each criterion no check proves.
    fn workflow_audit_ended(&mut self, lead: i64, id: i64, text: &str, cx: &mut Context<Self>) {
        match reply::read(text, Expect::Audit) {
            Ok(Reply::Audit(draft)) => self.workflow_apply(
                lead,
                Refusal::Failure(Retry::Chat(id)),
                move |store, resolved, run| {
                    audit::record(store, resolved, run, id, &draft, now())?;
                    Ok(Vec::new())
                },
                cx,
            ),
            Ok(_) => {}
            Err(failure) => self.workflow_chat_failed(lead, id, failure, cx),
        }
    }

    /// The user asks for another final review.
    pub(super) fn workflow_audit_again(&mut self, run: &str, cx: &mut Context<Self>) {
        if let Some(lead) = self.workflow_lead_of(run) {
            self.workflow_apply(
                lead,
                Refusal::Notice,
                |store, resolved, run| flow::audit_again(store, resolved, run, now()),
                cx,
            );
        }
    }

    /// The user continues an imported run in this app.
    fn workflow_take_over(&mut self, lead: i64, cx: &mut Context<Self>) {
        let (Some(run), Some(view)) = (
            self.workflows.get(&lead).and_then(|f| f.run.clone()),
            self.sessions.get(&lead).cloned(),
        ) else {
            return;
        };
        let cwd = view.read(cx).summary.cwd.clone();
        let store = self.store.clone();
        let work = cx
            .background_executor()
            .spawn(async move { flow::take_over(&*locked(&store)?, &run) });
        cx.spawn(async move |this, cx| {
            let done = work.await;
            let _ = this.update(cx, |this, cx| match done {
                Ok(()) => this.workflow_load(lead, cwd, cx),
                Err(error) => this.workflow_refuse(&view, Refusal::Notice, error, cx),
            });
        })
        .detach();
    }

    /// Something outside the chats closed a ticket or passed integration (the
    /// review view): the tickets it held back, or the Librarian, come next.
    /// The run's chat was not opened since the start: loading it takes the
    /// run up, without the user having to open it.
    fn workflow_bring_lead(&mut self, run: &str, cx: &mut Context<Self>) {
        let (store, run) = (self.store.clone(), run.to_owned());
        let work = cx
            .background_executor()
            .spawn(async move { wstore::lead_of(&*locked(&store)?, &run) });
        cx.spawn(async move |this, cx| {
            if let Ok(Some(lead)) = work.await {
                let _ = this.update(cx, |this, cx| this.take_up_session(lead, cx));
            }
        })
        .detach();
    }

    pub(super) fn workflow_advance(&mut self, run: &str, cx: &mut Context<Self>) {
        let Some(lead) = self.workflow_lead_of(run) else {
            self.workflow_bring_lead(run, cx);
            return;
        };
        if self.workflows.get(&lead).is_some_and(|f| f.held) {
            // It may have just been continued from its delivery view.
            let cwd = self
                .sessions
                .get(&lead)
                .map(|v| v.read(cx).summary.cwd.clone());
            if let Some(cwd) = cwd {
                self.workflow_load(lead, cwd, cx);
            }
            return;
        }
        self.workflow_apply(
            lead,
            Refusal::Notice,
            // Applying any step moves the run on.
            |_, _, _| Ok(Vec::new()),
            cx,
        );
    }

    fn workflow_chat_failed(
        &mut self,
        lead: i64,
        id: i64,
        failure: Failure,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = self.sessions.get(&lead) {
            view.update(cx, |v, cx| {
                v.set_workflow_failure(failure, Retry::Chat(id), cx)
            });
        }
    }

    /// Asks a made chat to reply again, after a reply that could not be used.
    fn workflow_retry_chat(&mut self, id: i64, detail: String, cx: &mut Context<Self>) {
        let Some(child) = self.workflow_children.get(&id).cloned() else {
            return;
        };
        if let Some(flow) = self
            .workflows
            .values_mut()
            .find(|f| f.run.as_deref() == Some(child.run.as_str()))
        {
            flow.done.remove(&id);
            flow.seen_busy.remove(&id);
            flow.fresh.insert(id);
        }
        let Some(view) = self.sessions.get(&id).cloned() else {
            return;
        };
        let what = match child.chat {
            Chat::Review => "the review block",
            Chat::Plan => "the plan block",
            Chat::Design => "the questions or the contract block",
            Chat::Worker(_) => "your report",
            Chat::Verify(_) => "the verdict block",
            Chat::Audit => "the final review block",
            Chat::Librarian => "the documents block",
        };
        if child.chat == Chat::Design
            && let Some(lead) = self.workflow_lead_of(&child.run)
            && let Some(lead_view) = self.sessions.get(&lead)
        {
            lead_view.update(cx, |v, cx| v.set_workflow_designer(Some(id), cx));
        }
        view.update(cx, |v, cx| {
            v.send_coordinator_report(
                format!(
                    "Your previous reply could not be used: {detail}\nReply again with {what}."
                ),
                cx,
            )
        });
    }

    /// A made chat that exists but never began: its prompt is installed again.
    fn workflow_restart_chat(&mut self, lead: i64, id: i64, child: Child, cx: &mut Context<Self>) {
        let Some(view) = self.sessions.get(&id).cloned() else {
            return;
        };
        let Some(lead_view) = self.sessions.get(&lead) else {
            return;
        };
        let cwd = lead_view.read(cx).summary.cwd.clone();
        let settings = view.read(cx).settings.clone();
        let store = self.store.clone();
        let work = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            let resolved = flow::resolved(&store, Path::new(&cwd))?;
            let key = wstore::session_action(&store, id)?
                .map(|(_, key)| key)
                .ok_or("not a workflow chat")?;
            let state = traziel_core::workflow::engine::State::replay(
                &child.run,
                &traziel_core::workflow::log::EventLog::load(&*store, &child.run)?,
            );
            let intent = state
                .intents
                .get(&key)
                .map(|r| r.intent.clone())
                .ok_or("unknown intent")?;
            chat_prompt(&store, &resolved, &child.run, &intent).map(|(_, prompt)| prompt)
        });
        cx.spawn(async move |this, cx| {
            if let Ok(prompt) = work.await {
                let _ = this.update(cx, |_, cx| {
                    view.update(cx, |v, cx| v.install_transfer(settings, Some(prompt), cx))
                });
            }
        })
        .detach();
    }

    // ----- the strip and the sidebar -----------------------------------------

    /// Tickets of the run feed the same strip and sidebar summary the
    /// orchestrator uses.
    fn workflow_publish(&mut self, lead: i64, snapshot: &Snapshot, cx: &mut Context<Self>) {
        if let Some(flow) = self.workflows.get_mut(&lead) {
            flow.held = snapshot.held;
        }
        if snapshot.tickets.is_empty() {
            return;
        }
        let Some(view) = self.sessions.get(&lead).cloned() else {
            return;
        };
        let (provider, model) = {
            let v = view.read(cx);
            (v.summary.provider.clone(), v.settings.model.clone())
        };
        // The chat that has the ticket, or the last one that had it.
        let session = |ticket: &flow::TicketRow| ticket.delegation.session;
        let summary = traziel_core::orchestration::Summary {
            live: !snapshot.cancelled
                && !snapshot.held
                && snapshot
                    .tickets
                    .iter()
                    .any(|t| matches!(t.column, "Pending" | "In progress" | "In review")),
            tasks: snapshot
                .tickets
                .iter()
                .map(|t| {
                    let d = &t.delegation;
                    // The role's harness, on the role's model or, for the lead's
                    // own harness, the lead's: who works or will work on it.
                    let model = d
                        .model
                        .clone()
                        .or_else(|| (d.harness == provider).then(|| model.clone()).flatten());
                    let provider = d.harness.clone();
                    traziel_core::orchestration::SummaryTask {
                        session: session(t),
                        title: t.title.clone(),
                        provider,
                        model,
                        status: t.work.summary_status().into(),
                        role: Some(d.role.to_owned()),
                        blocker: d.blocker.clone().filter(|_| !snapshot.cancelled),
                    }
                })
                .collect(),
        };
        let strip = StripRun {
            summary: summary.clone(),
            agents: snapshot
                .tickets
                .iter()
                .map(|t| Agent {
                    id: t.id.clone(),
                    files: Vec::new(),
                    depends_on: Vec::new(),
                    needs_input: session(t)
                        .and_then(|id| self.sessions.get(&id))
                        .is_some_and(|v| v.read(cx).needs_approval()),
                    // What went wrong, kept with the result.
                    detail: t
                        .delegation
                        .errors
                        .iter()
                        .rev()
                        .take(3)
                        .rev()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("\n"),
                    escalation: t.delegation.escalation,
                    worker: crate::workflow::delegation::worker_label(
                        t.delegation.role,
                        &t.delegation.harness,
                        t.delegation.model.as_deref(),
                    ),
                    waiting_on: t.delegation.waiting_on.clone(),
                    tests: Some((snapshot.run.clone(), t.id.clone())),
                    held_back: t.held_back,
                    attention: t.attention.clone(),
                })
                .collect(),
            review: Some(snapshot.run.clone()),
            standing: Some(snapshot.standing.clone()),
            held: snapshot.held,
            resume: self.workflows.get(&lead).and_then(|f| f.resume.clone()),
            resume_detail: self
                .workflows
                .get(&lead)
                .map(|f| f.resume_detail.clone())
                .unwrap_or_default(),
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
        // One notification for what is new and needs the user, once: never
        // for progress, never again for what was already announced.
        let announcement = {
            let flow = self.workflows.entry(lead).or_default();
            let fresh = flow.announced.fresh(&snapshot.attention);
            // A block only the user can solve, or the end, said once.
            let standing = &snapshot.standing;
            let told = match standing.stage {
                Stage::Accepted => Some("Accepted: the delivery report is ready".to_owned()),
                _ => standing
                    .blocks
                    .iter()
                    .find(|b| b.act.is_some())
                    .map(|b| format!("{}: {}", standing.headline, b.title)),
            };
            let news = told.clone().filter(|_| flow.told != told);
            flow.told = told;
            traziel_core::workflow::attention::notice(&fresh).or(news)
        };
        if let Some(body) = announcement.filter(|_| !snapshot.cancelled && !snapshot.held) {
            let session = view.read(cx).summary.clone();
            self.deliver_session_notice(
                &session,
                "agentInput",
                &body,
                Some(crate::sound::Cue::Input),
                cx,
            );
        }
        if snapshot.cancelled || snapshot.phase >= Phase::Report {
            // A closed run leaves the compact summary in the history and
            // frees the composer's ledge: nothing is left to stop.
            view.update(cx, |v, cx| {
                v.set_orchestration_run(None, cx);
                v.set_orchestration_result(strip, cx);
            });
        } else {
            view.update(cx, |v, cx| v.set_orchestration_run(Some(strip), cx));
        }
    }

    /// Stop on the strip: the run is cancelled and its live chats stop.
    pub(super) fn workflow_stop(&mut self, lead: i64, cx: &mut Context<Self>) {
        let Some(run) = self.workflows.get(&lead).and_then(|f| f.run.clone()) else {
            return;
        };
        let Some(view) = self.sessions.get(&lead) else {
            return;
        };
        let cwd = view.read(cx).summary.cwd.clone();
        let store = self.store.clone();
        let work = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            let resolved = flow::resolved(&store, Path::new(&cwd))?;
            let stopped = flow::stop(&store, &resolved, &run, now())?;
            Ok::<_, String>((stopped, flow::snapshot(&store, &run)?))
        });
        cx.spawn(async move |this, cx| {
            if let Ok((stopped, snapshot)) = work.await {
                let _ = this.update(cx, |this, cx| {
                    for id in stopped {
                        if let Some(chat) = this.sessions.get(&id) {
                            chat.update(cx, |v, cx| v.release(cx));
                        }
                    }
                    if let Some(view) = this.sessions.get(&lead).cloned() {
                        view.update(cx, |v, cx| {
                            v.set_workflow_snapshot(Some(snapshot.clone()), cx);
                            v.set_orchestration_run(None, cx);
                        });
                    }
                    // The sidebar and the summary say how it was left.
                    this.workflow_publish(lead, &snapshot, cx);
                });
            }
        })
        .detach();
    }
}

/// Runs the existing test closest to a fix, when there is one, and keeps the
/// result as the ticket's baseline (tagged, with its log). Only for a chat
/// that does not exist yet, so nothing has changed the code. Blocking: the
/// store is held only to read and to record, never while the test runs. A
/// result that cannot be had is simply no baseline.
fn baseline_before_dispatch(db: &Database, cwd: &str, run: &str, key: &str, ticket: &str) {
    use traziel_core::workflow::reproduce;
    let job = locked(db).ok().and_then(|store| {
        if wstore::session_for(&store, run, key).ok()?.is_some() {
            return None;
        }
        let resolved = flow::resolved(&store, Path::new(cwd)).ok()?;
        reproduce::plan(&store, &resolved, run, ticket)
    });
    let Some(job) = job else { return };
    if let Some(taken) = job.execute()
        && let Ok(store) = locked(db)
    {
        let _ = reproduce::record(&store, &job, &taken, now());
    }
}

/// The settings of a chat the workflow makes: the lead's own when it is the
/// same harness (so the user's model carries over), plain defaults otherwise;
/// the access policy always carries over; never the lead's modes, attachments or handoff.
fn chat_settings(
    lead: &Settings,
    lead_provider: &str,
    harness: &str,
    model: Option<String>,
    writes: bool,
) -> Settings {
    let same = harness == lead_provider;
    let mut settings = if same {
        lead.clone()
    } else {
        // The access policy is the user's, whichever harness does the work.
        Settings {
            worktree_cwd: lead.worktree_cwd.clone(),
            access: lead.access,
            ..Settings::default()
        }
    };
    settings.plan = false;
    settings.orchestrator = false;
    settings.operator = false;
    settings.operator_enabled = false;
    settings.handoff = None;
    settings.turns.clear();
    settings.environment.clear();
    settings.attachments.clear();
    settings.model = model.or(if same { settings.model.clone() } else { None });
    if !writes {
        settings.access = AccessMode::ReadOnly;
    }
    settings
}

fn chat_of(intent: &Intent) -> Chat {
    match intent {
        Intent::Review { .. } => Chat::Review,
        Intent::Plan { .. } => Chat::Plan,
        Intent::Dispatch { ticket, .. } => Chat::Worker(ticket.clone()),
        Intent::Verify { ticket, .. } => Chat::Verify(ticket.clone()),
        Intent::Reconcile { .. } => Chat::Librarian,
        Intent::Audit { .. } => Chat::Audit,
        _ => Chat::Worker(String::new()),
    }
}

/// A made chat's title and the whole of what it is told.
fn chat_prompt(
    store: &traziel_core::store::Store,
    resolved: &Resolved,
    run: &str,
    intent: &Intent,
) -> Result<(String, String), String> {
    use traziel_core::workflow::{engine::State, log::EventLog};
    let state = State::replay(run, &EventLog::load(store, run)?);
    let contracts = wstore::contracts(store, &state.request_id)?;
    match intent {
        Intent::Review { hash, .. } => {
            let contract = contracts
                .iter()
                .find(|c| c.hash() == hash)
                .ok_or("The version to review is missing.")?;
            Ok(("Review · contract".into(), flow::review_prompt(contract)))
        }
        Intent::Plan { hash, .. } => {
            let contract = contracts
                .iter()
                .find(|c| c.hash() == hash)
                .ok_or("The approved contract is missing.")?;
            Ok((
                "Planner · tickets".into(),
                flow::plan_prompt(contract, "the tickets"),
            ))
        }
        Intent::Dispatch { ticket, .. } => {
            let title = state
                .ticket(ticket)
                .map(|t| t.spec.title.clone())
                .unwrap_or_default();
            Ok((
                format!("Agent · {title}"),
                flow::worker_prompt(store, resolved, run, ticket)?,
            ))
        }
        Intent::Verify {
            ticket,
            fingerprint,
            ..
        } => {
            let title = state
                .ticket(ticket)
                .map(|t| t.spec.title.clone())
                .unwrap_or_default();
            Ok((
                format!("Verify · {title}"),
                flow::verifier_prompt(store, resolved, run, ticket, fingerprint)?,
            ))
        }
        Intent::Audit { fingerprint, .. } => Ok((
            "Review · whole result".into(),
            audit::prompt(store, run, fingerprint)?,
        )),
        Intent::Reconcile { .. } => Ok((
            "Docs · reconcile".into(),
            flow::librarian_prompt(store, resolved, run)?,
        )),
        _ => Err("This action has no chat.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use traziel_core::workflow::{
        contract::Contract,
        settings::{Global, Setting},
    };

    #[test]
    fn workers_keep_the_leads_access_policy_even_on_another_harness() {
        let lead = Settings {
            access: AccessMode::AutoAcceptEdits,
            ..Settings::default()
        };
        for harness in ["codex", "claude"] {
            let worker = chat_settings(&lead, "codex", harness, None, true);
            assert_eq!(worker.access, AccessMode::AutoAcceptEdits, "{harness}");
        }
        let reader = chat_settings(&lead, "codex", "claude", None, false);
        assert_eq!(reader.access, AccessMode::ReadOnly, "readers never write");
    }

    const CONTRACT: &str = r#"{"will_do":["Export the report as CSV"],"how_checked":["Unit test"],"out_of_scope":["XLSX"],"requirements":[{"id":"R1","text":"Rows export as CSV","source":"user"}],"rules":[{"id":"RULE1","text":"Stay in the project"}],"spec":{"classification":{"complexity":"low","risk":"low","profile":"SMALL","complexity_reason":"one module","risk_reason":"nothing at risk"},"acceptance":[{"id":"AC1","requirements":["R1"],"kind":"positive","given":"a report","when":"exported","then":"a CSV"},{"id":"AC2","requirements":["R1"],"kind":"negative","given":"nothing","when":"exported","then":"a header"}],"traceability":[{"requirement":"R1","acceptance":["AC1","AC2"],"checks":["unit"]}]}}"#;

    fn draft(rule: &str) -> flow::ContractDraft {
        let mut draft =
            flow::parse_contract(&format!("<{t}>{CONTRACT}</{t}>", t = flow::CONTRACT_TAG))
                .unwrap();
        draft.rules[0].text = rule.into();
        draft
    }

    /// A run for `lead` with versions 1 (passed review) and 2 (rules changed,
    /// under review), made through the core as the app would.
    /// A provider a test starts needs a project folder that exists.
    fn real_folder(shell: &mut Shell, lead: i64, cx: &mut Context<Shell>) {
        let folder = std::env::temp_dir().to_string_lossy().into_owned();
        shell.sessions[&lead].update(cx, |v, _| v.summary.cwd = folder);
    }

    fn run(shell: &mut Shell, lead: i64, cx: &mut Context<Shell>) -> (String, Contract, Contract) {
        real_folder(shell, lead, cx);
        let cwd = shell.sessions[&lead].read(cx).summary.cwd.clone();
        let store = locked(&shell.store).unwrap();
        let mut global = Global::default();
        global.shared.enabled = Setting::Value(true);
        wstore::save_global(&store, &global).unwrap();
        let resolved = flow::resolved(&store, Path::new(&cwd)).unwrap();
        let run = flow::start(&store, lead, &cwd, "Export CSV", &resolved, 1).unwrap();
        let (first, _) = flow::propose(&store, &resolved, &run, lead, &draft("a"), 2).unwrap();
        flow::review(
            &store,
            &resolved,
            &run,
            9,
            &flow::ReviewDraft {
                hash: first.hash().into(),
                decision: traziel_core::workflow::contract::Decision::Pass,
                report: String::new(),
                back_translations: Vec::new(),
            },
            3,
        )
        .unwrap();
        let (second, _) = flow::propose(&store, &resolved, &run, lead, &draft("b"), 4).unwrap();
        drop(store);
        shell.workflows.entry(lead).or_default().run = Some(run.clone());
        (run, first, second)
    }

    #[gpui::test]
    fn a_refused_approval_says_why_on_the_card(cx: &mut TestAppContext) {
        let (window, _, lead) = crate::shell::tests::window(cx);
        let (first, second) = window
            .update(cx, |shell, _, cx| {
                let (run, first, second) = run(shell, lead, cx);
                let _ = run;
                (first, second)
            })
            .unwrap();
        // The old version cannot be approved once a new one exists.
        window
            .update(cx, |shell, _, cx| {
                let view = shell.sessions[&lead].clone();
                let hash = first.hash().to_owned();
                view.update(cx, |_, cx| cx.emit(WorkflowApprove(hash)));
            })
            .unwrap();
        cx.run_until_parked();
        let notice = window
            .update(cx, |shell, _, cx| {
                shell.sessions[&lead].read(cx).workflow.notice.clone()
            })
            .unwrap();
        assert!(notice.unwrap().contains("no longer the current"));
        // The current one is not reviewed yet: still refused, with the reason.
        window
            .update(cx, |shell, _, cx| {
                let view = shell.sessions[&lead].clone();
                let hash = second.hash().to_owned();
                view.update(cx, |_, cx| cx.emit(WorkflowApprove(hash)));
            })
            .unwrap();
        cx.run_until_parked();
        let notice = window
            .update(cx, |shell, _, cx| {
                shell.sessions[&lead].read(cx).workflow.notice.clone()
            })
            .unwrap();
        assert!(notice.unwrap().contains("reviewer"), "not reviewed yet");
        // The author asking to approve their own version is refused too.
        window
            .update(cx, |shell, _, cx| {
                let hash = second.hash().to_owned();
                shell.workflow_apply(
                    lead,
                    Refusal::Notice,
                    move |store, resolved, run| {
                        flow::review(
                            store,
                            resolved,
                            run,
                            9,
                            &flow::ReviewDraft {
                                hash: hash.clone(),
                                decision: traziel_core::workflow::contract::Decision::Pass,
                                report: String::new(),
                                back_translations: Vec::new(),
                            },
                            now(),
                        )?;
                        flow::approve(store, resolved, run, &hash, &flow::author(lead), now())
                            .map(|i| i.into_iter().collect())
                    },
                    cx,
                );
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |shell, _, cx| {
                let view = shell.sessions[&lead].read(cx);
                assert!(
                    view.workflow
                        .notice
                        .as_deref()
                        .unwrap()
                        .contains("author cannot approve")
                );
                let snapshot = view.workflow.snapshot.as_ref().unwrap();
                assert!(!snapshot.approved && !snapshot.user_approved);
            })
            .unwrap();
    }

    #[gpui::test]
    fn the_reviewers_verdict_reaches_the_card_and_a_rule_change_needs_a_new_approval(
        cx: &mut TestAppContext,
    ) {
        let (window, _, lead) = crate::shell::tests::window(cx);
        let second = window
            .update(cx, |shell, _, cx| run(shell, lead, cx).2)
            .unwrap();
        let text = format!(
            "All good.\n<{t}>{{\"hash\":\"{}\",\"decision\":\"PASS\",\"report\":\"ok\"}}</{t}>",
            second.hash(),
            t = flow::REVIEW_TAG
        );
        window
            .update(cx, |shell, _, cx| {
                shell.workflow_review_ended(lead, 9, &text, cx)
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |shell, _, cx| {
                let view = shell.sessions[&lead].read(cx);
                let snapshot = view.workflow.snapshot.as_ref().unwrap();
                assert_eq!(
                    snapshot.phase,
                    traziel_core::workflow::phase::Phase::Approval
                );
                assert!(snapshot.reviewer.as_ref().unwrap().pass);
                // The rule changed from version 1: the card says so and asks again.
                let change = snapshot.change.as_ref().unwrap();
                assert!(change.sections.contains(&"rules") && change.from_version == 1);
                assert!(
                    !snapshot.user_approved,
                    "the old approval does not carry over"
                );
                assert!(view.workflow.visible(false));
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_chat_is_looked_up_as_soon_as_it_is_added(cx: &mut TestAppContext) {
        let (window, other, lead) = crate::shell::tests::window(cx);
        cx.run_until_parked();
        window
            .update(cx, |shell, _, cx| {
                for id in [other, lead] {
                    assert!(
                        shell.sessions[&id].read(cx).workflow.loaded,
                        "without the lookup the first message would never start a run"
                    );
                }
            })
            .unwrap();
    }

    #[gpui::test]
    fn making_the_same_action_twice_finds_its_chat_instead_of_another(cx: &mut TestAppContext) {
        let (window, _, lead) = crate::shell::tests::window(cx);
        let second = window
            .update(cx, |shell, _, cx| run(shell, lead, cx).2)
            .unwrap();
        let intent = Intent::Review {
            hash: second.hash().into(),
            harness: "codex".into(),
            model: None,
        };
        // A chat made here would start its turn: it must never reach a real
        // provider from a test.
        unsafe { std::env::set_var("TRAZIEL_CODEX_BINARY", "/bin/false") };
        let before = window
            .update(cx, |shell, _, _| shell.sessions.len())
            .unwrap();
        for _ in 0..2 {
            let intent = intent.clone();
            window
                .update(cx, |shell, _, cx| shell.workflow_spawn(lead, intent, cx))
                .unwrap();
            cx.run_until_parked();
        }
        window
            .update(cx, |shell, _, cx| {
                assert_eq!(shell.sessions.len(), before + 1, "one chat for one action");
                let store = locked(&shell.store).unwrap();
                let run = shell.workflows[&lead].run.clone().unwrap();
                let made = wstore::session_for(&store, &run, &intent.key())
                    .unwrap()
                    .unwrap();
                assert!(shell.sessions.contains_key(&made));
                assert!(shell.workflow_children.contains_key(&made));
                // After a restart nothing is left to redo for it.
                drop(store);
                let store = locked(&shell.store).unwrap();
                let resolved = flow::resolved(&store, &std::env::temp_dir()).unwrap();
                let recovered = flow::recover(&store, &resolved, &run, 99).unwrap();
                assert!(recovered.redo.is_empty());
                assert_eq!(recovered.chats.len(), 1);
                let _ = cx;
            })
            .unwrap();
    }

    #[test]
    fn only_a_verified_ticket_counts_as_completed_in_the_strip() {
        use traziel_core::workflow::work::Work;
        assert_eq!(Work::Verified.summary_status(), "completed");
        assert_eq!(Work::HandedIn.summary_status(), "handed");
        assert_eq!(Work::InReview.summary_status(), "review");
        assert_eq!(Work::Working.summary_status(), "running");
        assert_eq!(Work::Queued.summary_status(), "queued");
        assert_eq!(Work::Cancelled.summary_status(), "queued");
        assert_eq!(Work::Blocked.summary_status(), "blocked");
        assert_eq!(Work::NeedsYou.summary_status(), "blocked");
    }

    fn design_turn(harness: &str, key: &str) -> DesignTurn {
        DesignTurn {
            role: traziel_core::workflow::settings::Role::Design,
            assignment: traziel_core::workflow::settings::RoleAssignment {
                harness: harness.into(),
                model: None,
            },
            key: key.into(),
            prepared: "Design it".into(),
        }
    }

    #[gpui::test]
    fn a_design_role_with_another_harness_gets_one_chat_of_its_own_and_its_reply_is_recorded(
        cx: &mut TestAppContext,
    ) {
        let (window, _, lead) = crate::shell::tests::window(cx);
        let run = window
            .update(cx, |shell, _, cx| run(shell, lead, cx).0)
            .unwrap();
        // A chat made here would start its turn: never against a real provider.
        unsafe { std::env::set_var("TRAZIEL_CODEX_BINARY", "/bin/false") };
        let before = window
            .update(cx, |shell, _, _| shell.sessions.len())
            .unwrap();
        for _ in 0..2 {
            window
                .update(cx, |shell, _, cx| {
                    shell.workflow_spawn_design(lead, design_turn("codex", "design:7"), cx)
                })
                .unwrap();
            cx.run_until_parked();
        }
        let made = window
            .update(cx, |shell, _, cx| {
                assert_eq!(shell.sessions.len(), before + 1, "one chat for one turn");
                let store = locked(&shell.store).unwrap();
                let made = wstore::session_for(&store, &run, "design:7")
                    .unwrap()
                    .unwrap();
                assert_eq!(shell.sessions[&made].read(cx).summary.provider, "codex");
                assert!(shell.sessions[&made].read(cx).workflow.excluded);
                assert_eq!(shell.workflow_children[&made].chat, Chat::Design);
                // The chat could not run here (no provider), which the lead shows as
                // an error to retry for that chat, not as a card stuck on drafting.
                let view = shell.sessions[&lead].read(cx);
                let (error, retry) = view
                    .workflow
                    .error
                    .clone()
                    .expect("a design that never answered");
                assert_eq!(error.brief, "The design chat failed", "{error:?}");
                assert_eq!(retry, Retry::Chat(made));
                assert!(view.workflow.designer.is_none() && !view.workflow.designer_pending);
                // After a restart the chat is still known as the design chat.
                assert_eq!(
                    wstore::session_action(&store, made).unwrap(),
                    Some((run.clone(), "design:7".into()))
                );
                made
            })
            .unwrap();
        // An unusable reply is an error with Retry for that chat, and records nothing.
        window
            .update(cx, |shell, _, cx| {
                shell.workflow_design_ended(
                    lead,
                    made,
                    "I think we should… <traziel_workflow_contract>{\"will",
                    cx,
                )
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |shell, _, cx| {
                let view = shell.sessions[&lead].read(cx);
                let (error, retry) = view.workflow.error.clone().unwrap();
                assert!(error.brief.contains("cut off"), "{error:?}");
                assert_eq!(retry, Retry::Chat(made));
                assert!(
                    view.workflow.designer.is_none(),
                    "the card is not stuck on drafting"
                );
            })
            .unwrap();
        // A usable one is recorded by the core, as the lead's own would be.
        let questions = format!(
            "<{t}>[{{\"text\":\"Which delimiter?\",\"recommended\":\"comma\"}}]</{t}>",
            t = flow::QUESTIONS_TAG
        );
        window
            .update(cx, |shell, _, cx| {
                shell.workflow_design_ended(lead, made, &questions, cx)
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |shell, _, cx| {
                let view = shell.sessions[&lead].read(cx);
                let snapshot = view.workflow.snapshot.as_ref().unwrap();
                assert_eq!(snapshot.questions.len(), 1);
                assert!(view.workflow.designer.is_none());
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_rejection_with_a_reason_is_recorded_apart_from_the_contract(cx: &mut TestAppContext) {
        let (window, _, lead) = crate::shell::tests::window(cx);
        let (first, second) = window
            .update(cx, |shell, _, cx| {
                let (_, first, second) = run(shell, lead, cx);
                (first, second)
            })
            .unwrap();
        // Review the current version, then reject it with a reason.
        let text = format!(
            "<{t}>{{\"hash\":\"{}\",\"decision\":\"PASS\",\"report\":\"ok\"}}</{t}>",
            second.hash(),
            t = flow::REVIEW_TAG
        );
        window
            .update(cx, |shell, _, cx| {
                shell.workflow_review_ended(lead, 9, &text, cx)
            })
            .unwrap();
        cx.run_until_parked();
        let hash = second.hash().to_owned();
        window
            .update(cx, |shell, _, cx| {
                let view = shell.sessions[&lead].clone();
                view.update(cx, |_, cx| {
                    cx.emit(WorkflowDecline {
                        hash,
                        reason: Some("Too broad".into()),
                    })
                });
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |shell, _, cx| {
                let view = shell.sessions[&lead].read(cx);
                let snapshot = view.workflow.snapshot.as_ref().unwrap();
                let declined = snapshot.declined.as_ref().expect("shown on the card");
                assert_eq!(declined.reason.as_deref(), Some("Too broad"));
                assert_eq!(declined.version, 2);
                // The contract and its approvals are what they were.
                let store = locked(&shell.store).unwrap();
                let contracts = wstore::contracts(&store, second.request_id()).unwrap();
                assert_eq!(contracts, vec![first.clone(), second.clone()]);
                assert!(
                    wstore::approvals(&store, second.request_id())
                        .unwrap()
                        .records()
                        .iter()
                        .all(|a| a.identity != flow::USER)
                );
            })
            .unwrap();
    }

    /// A planned run: its first ticket `a` is to be handed to a chat, which the
    /// returned intent makes; `b` waits for it.
    fn planned(shell: &mut Shell, lead: i64, cx: &mut Context<Shell>) -> (String, Intent) {
        let cwd = shell.sessions[&lead].read(cx).summary.cwd.clone();
        let store = locked(&shell.store).unwrap();
        let mut global = Global::default();
        global.shared.enabled = Setting::Value(true);
        wstore::save_global(&store, &global).unwrap();
        let resolved = flow::resolved(&store, Path::new(&cwd)).unwrap();
        let run = flow::start(&store, lead, &cwd, "Export CSV", &resolved, 1).unwrap();
        let (first, _) = flow::propose(&store, &resolved, &run, lead, &draft("a"), 2).unwrap();
        flow::review(
            &store,
            &resolved,
            &run,
            9,
            &flow::ReviewDraft {
                hash: first.hash().into(),
                decision: traziel_core::workflow::contract::Decision::Pass,
                report: String::new(),
                back_translations: Vec::new(),
            },
            3,
        )
        .unwrap();
        flow::approve(&store, &resolved, &run, first.hash(), flow::USER, 4).unwrap();
        let plan = r#"{"title":"T","summary":"S","tasks":[{"id":"a","title":"Parse the CSV","prompt":"P","files":["src/a"],"depends_on":[],"requirements":["R1"]},{"id":"b","title":"Write the report","prompt":"P","files":["src/b"],"depends_on":["a"]}]}"#;
        let (parsed, covers) =
            flow::parse_plan(&format!("<{t}>{plan}</{t}>", t = flow::PLAN_TAG)).unwrap();
        let intents = flow::plan(&store, &resolved, &run, &parsed, &covers, 5).unwrap();
        let dispatch = intents
            .iter()
            .find(|i| matches!(i, Intent::Dispatch { .. }))
            .unwrap()
            .clone();
        drop(store);
        shell.workflows.entry(lead).or_default().run = Some(run.clone());
        (run, dispatch)
    }

    /// A run whose first ticket `a` was handed to a real chat; `b` waits for it.
    /// Returns the run and the chat that received `a`.
    fn delegated(shell: &mut Shell, lead: i64, cx: &mut Context<Shell>) -> (String, i64) {
        let (run, dispatch) = planned(shell, lead, cx);
        let cwd = shell.sessions[&lead].read(cx).summary.cwd.clone();
        let store = locked(&shell.store).unwrap();
        let resolved = flow::resolved(&store, Path::new(&cwd)).unwrap();
        let mut worker = store.create("claude", &cwd).unwrap();
        worker.title = "Agent · Parse the CSV".into();
        flow::chat_created(&store, &resolved, &run, &dispatch, worker.id, 6).unwrap();
        let snapshot = flow::snapshot(&store, &run).unwrap();
        drop(store);
        let id = worker.id;
        shell.add(worker, cx);
        shell.workflow_publish(lead, &snapshot, cx);
        (run, id)
    }

    #[gpui::test]
    fn a_chat_just_handed_a_ticket_is_its_agent_row_and_no_other(cx: &mut TestAppContext) {
        let (window, _, lead) = crate::shell::tests::window(cx);
        cx.run_until_parked();
        // The chat starts its turn: it must never reach a real provider.
        unsafe { std::env::set_var("TRAZIEL_CLAUDE_BINARY", "/bin/false") };
        window
            .update(cx, |shell, _, cx| {
                real_folder(shell, lead, cx);
                let (_, dispatch) = planned(shell, lead, cx);
                shell.workflow_spawn(lead, dispatch, cx);
            })
            .unwrap();
        // From the first moment the chat is there, before its turn moves on.
        let mut made = false;
        while !made && cx.executor().tick() {
            made = window
                .update(cx, |shell, _, _| {
                    let worker = shell
                        .workflow_children
                        .iter()
                        .find(|(_, c)| matches!(c.chat, Chat::Worker(_)))
                        .map(|(id, _)| *id);
                    if let Some(worker) = worker {
                        assert!(shell.orchestration_worker(worker));
                    }
                    worker.is_some()
                })
                .unwrap();
        }
        assert!(made, "the ticket's chat");
    }

    #[gpui::test]
    fn the_sidebar_and_strip_show_what_who_and_why_from_core_state_and_keep_it(
        cx: &mut TestAppContext,
    ) {
        let (window, _, lead) = crate::shell::tests::window(cx);
        let (worker, saved) = window
            .update(cx, |shell, _, cx| {
                let (_, worker) = delegated(shell, lead, cx);
                (worker, shell.orchestration_summaries[&lead].clone())
            })
            .unwrap();
        cx.run_until_parked();
        // The handed-over ticket: its chat, the role and the harness it runs.
        let a = &saved.tasks[0];
        assert_eq!(a.session, Some(worker));
        assert_eq!(a.title, "Parse the CSV");
        assert_eq!(
            (a.role.as_deref(), a.provider.as_str()),
            (Some("Implement"), "claude")
        );
        assert_eq!(a.blocker, None);
        // The waiting one has no chat yet and says what it waits for.
        let b = &saved.tasks[1];
        assert_eq!((b.session, b.role.as_deref()), (None, Some("Implement")));
        assert_eq!(b.blocker.as_deref(), Some("Waiting for a"));
        window
            .update(cx, |shell, _, cx| {
                let run = shell.sessions[&lead]
                    .read(cx)
                    .orchestration
                    .run
                    .clone()
                    .unwrap();
                assert!(run.agents[0].worker.starts_with("Implement · "));
                assert_eq!(run.agents[1].waiting_on, ["a Parse the CSV"]);
                // What each one holds back comes from the engine, not the strip.
                assert_eq!((run.agents[0].held_back, run.agents[1].held_back), (1, 0));
            })
            .unwrap();
        // Restart: what the store kept is the same link, role and reason.
        let kept = window
            .update(cx, |shell, _, _| {
                locked(&shell.store)
                    .unwrap()
                    .orchestration_summaries()
                    .unwrap()[&lead]
                    .clone()
            })
            .unwrap();
        assert_eq!(kept, saved);
    }

    #[gpui::test]
    fn the_strip_opens_a_tickets_tests_on_the_board(cx: &mut TestAppContext) {
        let (window, _, lead) = crate::shell::tests::window(cx);
        let run = window
            .update(cx, |shell, _, cx| {
                let (run, _) = delegated(shell, lead, cx);
                let agents = shell.sessions[&lead]
                    .read(cx)
                    .orchestration
                    .run
                    .clone()
                    .unwrap()
                    .agents;
                // Every workflow ticket on the strip can open its tests.
                assert_eq!(agents[0].tests, Some((run.clone(), "a".into())));
                assert_eq!(agents[1].tests, Some((run.clone(), "b".into())));
                run
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |shell, window, cx| {
                shell.open_tests(run.clone(), "b".into(), window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |shell, _, cx| {
                assert_eq!(
                    shell.active_app_view,
                    Some(super::super::app_views::AppView::Board)
                );
                let board = shell.board.clone().unwrap();
                assert_eq!(
                    board.read(cx).detail_card(),
                    Some((format!("ticket:{run}:b").as_str(), true)),
                    "the board is on that ticket and shows its tests"
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn the_link_brings_back_a_chat_whose_tab_is_hidden_or_closed(cx: &mut TestAppContext) {
        let (window, _, lead) = crate::shell::tests::window(cx);
        let worker = window
            .update(cx, |shell, _, cx| delegated(shell, lead, cx).1)
            .unwrap();
        cx.run_until_parked();
        for unload in [false, true] {
            window
                .update(cx, |shell, window, cx| {
                    shell.open(lead, window, cx);
                    shell.close_tabs(&[worker], Some(lead), window, cx);
                    assert!(
                        shell.workspace.tab_of(worker).is_none(),
                        "its tab is closed"
                    );
                    if unload {
                        // Not even loaded, as after a restart.
                        shell.sessions.remove(&worker);
                    }
                    assert_eq!(shell.workspace.active, Some(lead));
                })
                .unwrap();
            // The same action every link (strip row, history, Open chat) sends.
            window
                .update(cx, |shell, window, cx| {
                    window.dispatch_action(
                        Box::new(crate::conversation::orchestrator_panel::OpenAgent {
                            session: worker,
                        }),
                        cx,
                    );
                    let _ = shell;
                })
                .unwrap();
            cx.run_until_parked();
            window
                .update(cx, |shell, _, _| {
                    assert_eq!(shell.workspace.active, Some(worker), "unload: {unload}");
                    assert!(shell.workspace.tab_of(worker).is_some());
                    assert!(shell.sessions.contains_key(&worker));
                })
                .unwrap();
        }
    }

    #[gpui::test]
    fn a_delegation_flies_once_and_reduced_motion_only_marks_the_row(cx: &mut TestAppContext) {
        use crate::delegation_motion::Delegations;
        let (window, _, lead) = crate::shell::tests::window(cx);
        let worker = window
            .update(cx, |shell, window, cx| {
                let worker = delegated(shell, lead, cx).1;
                // Listed in the sidebar, as a chat with messages is.
                shell.sessions[&lead].update(cx, |s, _| s.summary.has_messages = true);
                shell.invalidate_chrome(cx);
                shell.open(lead, window, cx);
                worker
            })
            .unwrap();
        cx.refresh().unwrap();
        cx.run_until_parked();
        // Nothing is under way without a delegation: no overlay, no frames.
        cx.update(|cx| {
            let d = cx.default_global::<Delegations>();
            assert!(!d.flying());
            assert!(
                d.has(&crate::delegation_motion::Spot::Row(lead)),
                "the lead's row was painted"
            );
            assert!(crate::delegation_motion::overlay(cx).is_none());
        });
        cx.update(|cx| cx.set_reduce_motion(true));
        window
            .update(cx, |shell, _, cx| {
                shell.begin_delegation(lead, "run", "a", "Parse the CSV", worker, cx)
            })
            .unwrap();
        cx.refresh().unwrap();
        cx.update(|cx| {
            let d = cx.default_global::<Delegations>();
            assert!(!d.flying(), "no travel with reduced motion");
            assert_eq!((d.begun, d.frames), (0, 0), "and no animation frames");
            assert!(
                d.is_marked(worker, std::time::Instant::now()),
                "the row is marked"
            );
            assert!(crate::delegation_motion::overlay(cx).is_none());
        });
        // With motion: from the lead's row to the new chat's, once.
        cx.update(|cx| cx.set_reduce_motion(false));
        window
            .update(cx, |shell, _, cx| {
                shell.begin_delegation(lead, "run", "a", "Parse the CSV", worker, cx)
            })
            .unwrap();
        cx.update(|cx| {
            let d = cx.default_global::<Delegations>();
            assert_eq!(d.begun, 1);
            assert!(d.flying());
            assert!(crate::delegation_motion::overlay(cx).is_some());
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(
                cx.default_global::<Delegations>().frames > 0,
                "it was painted"
            );
        });
        for _ in 0..30 {
            std::thread::sleep(std::time::Duration::from_millis(40));
            cx.refresh().unwrap();
            cx.run_until_parked();
            if !cx.update(|cx| cx.default_global::<Delegations>().flying()) {
                break;
            }
        }
        cx.update(|cx| {
            let d = cx.default_global::<Delegations>();
            assert!(!d.flying(), "it ended by itself");
            assert_eq!(d.begun, 1, "and did not start again");
        });
    }

    // ----- steps 9, 10 and 12 run by the app --------------------------------

    const PLAN_A: &str = r#"{"title":"T","summary":"S","tasks":[{"id":"a","title":"Parse the CSV","prompt":"P","files":["src/a"],"depends_on":[],"requirements":["R1"]}]}"#;

    /// A run whose only ticket `a` is with its implementer's chat. The review
    /// role is on codex (which tests point at `/bin/false`, never a real
    /// provider) and the project has one mandatory check, `unit`.
    fn implementing(shell: &mut Shell, lead: i64, cx: &mut Context<Shell>) -> (String, i64) {
        use traziel_core::workflow::settings::{Project, RoleAssignment, TestCommand};
        unsafe { std::env::set_var("TRAZIEL_CODEX_BINARY", "/bin/false") };
        real_folder(shell, lead, cx);
        let cwd = shell.sessions[&lead].read(cx).summary.cwd.clone();
        let store = locked(&shell.store).unwrap();
        let mut global = Global::default();
        global.shared.enabled = Setting::Value(true);
        // Every chat the app makes here is codex, which never reaches a provider.
        for role in [
            &mut global.shared.roles.review,
            &mut global.shared.roles.implement,
        ] {
            *role = Setting::Value(RoleAssignment {
                harness: "codex".into(),
                model: None,
            });
        }
        wstore::save_global(&store, &global).unwrap();
        wstore::save_project(
            &store,
            Path::new(&cwd),
            &Project {
                test_commands: vec![traziel_core::workflow::settings::TestCommand {
                    id: "unit".into(),
                    command: "true".into(),
                    mandatory: true,
                    inputs: Vec::new(),
                }],
                ..Project::default()
            },
        )
        .unwrap();
        let _ = TestCommand::clone;
        let resolved = flow::resolved(&store, Path::new(&cwd)).unwrap();
        let run = flow::start(&store, lead, &cwd, "Export CSV", &resolved, 1).unwrap();
        let (first, _) = flow::propose(&store, &resolved, &run, lead, &draft("a"), 2).unwrap();
        flow::review(
            &store,
            &resolved,
            &run,
            9,
            &flow::ReviewDraft {
                hash: first.hash().into(),
                decision: traziel_core::workflow::contract::Decision::Pass,
                report: String::new(),
                back_translations: Vec::new(),
            },
            3,
        )
        .unwrap();
        flow::approve(&store, &resolved, &run, first.hash(), flow::USER, 4).unwrap();
        let (parsed, covers) =
            flow::parse_plan(&format!("<{t}>{PLAN_A}</{t}>", t = flow::PLAN_TAG)).unwrap();
        let intents = flow::plan(&store, &resolved, &run, &parsed, &covers, 5).unwrap();
        let dispatch = intents
            .iter()
            .find(|i| matches!(i, Intent::Dispatch { .. }))
            .unwrap();
        let mut worker = store.create("claude", &cwd).unwrap();
        worker.title = "Agent · Parse the CSV".into();
        flow::chat_created(&store, &resolved, &run, dispatch, worker.id, 6).unwrap();
        drop(store);
        let id = worker.id;
        shell.add(worker, cx);
        shell.workflows.entry(lead).or_default().run = Some(run.clone());
        (run, id)
    }

    /// The runner of the app's checks, replaced: the mandatory check `unit`
    /// "ran" and the engine recorded `outcome`, as `grid::start` would.
    fn runner(
        shell: &mut Shell,
        outcome: traziel_core::workflow::ticket::Outcome,
        cx: &mut Context<Shell>,
    ) {
        use crate::workflow::test_runs::Launcher;
        use traziel_core::workflow::{
            engine::{Config, Engine},
            grid::{Cancel, Event as GridEvent},
        };
        let db = shell.store.clone();
        let launcher: Launcher = std::sync::Arc::new(move |_, plan, _, _, sink| {
            let store = locked(&db).unwrap();
            let resolved = flow::resolved(&store, &plan.project).unwrap();
            Engine::open(&*store, Config::from_resolved(&resolved), &plan.run)
                .unwrap()
                .record_check(
                    plan.stamp.as_ref().unwrap(),
                    "unit",
                    outcome,
                    None,
                    Some("ev/unit.log"),
                    Some("it ran"),
                    now(),
                )
                .unwrap();
            drop(store);
            sink(GridEvent::Idle);
            Cancel::default()
        });
        shell.workflow_checks = None;
        TestRuns::install(&shell.store, launcher, cx);
        shell.listen_to_checks(cx);
    }

    /// Lets the chats, the runner's frames (16 ms) and the store reads finish.
    fn settled(cx: &mut TestAppContext) {
        for _ in 0..6 {
            cx.run_until_parked();
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(30));
        }
        cx.run_until_parked();
    }

    fn ticket_of(shell: &Shell, run: &str) -> traziel_core::workflow::ticket::Ticket {
        let store = locked(&shell.store).unwrap();
        traziel_core::workflow::engine::State::replay(
            run,
            &traziel_core::workflow::log::EventLog::load(&*store, run).unwrap(),
        )
        .ticket("a")
        .unwrap()
        .clone()
    }

    fn chat_for(shell: &Shell, run: &str, prefix: &str) -> Option<i64> {
        let store = locked(&shell.store).unwrap();
        let state = traziel_core::workflow::engine::State::replay(
            run,
            &traziel_core::workflow::log::EventLog::load(&*store, run).unwrap(),
        );
        state
            .intents
            .keys()
            .find(|k| k.starts_with(prefix))
            .and_then(|k| wstore::session_for(&store, run, k).unwrap())
    }

    #[gpui::test]
    fn a_finished_implementer_runs_the_checks_then_the_gate_then_one_verifier_chat(
        cx: &mut TestAppContext,
    ) {
        use traziel_core::workflow::ticket::{Outcome, Status};
        let (window, _, lead) = crate::shell::tests::window(cx);
        cx.run_until_parked();
        let (run, worker) = window
            .update(cx, |shell, _, cx| {
                let made = implementing(shell, lead, cx);
                runner(shell, Outcome::Pass, cx);
                made
            })
            .unwrap();
        cx.run_until_parked();
        let before = window
            .update(cx, |shell, _, _| shell.sessions.len())
            .unwrap();
        // The implementer's turn ended: its chat is idle after having worked.
        window
            .update(cx, |shell, _, cx| {
                let _ = worker;
                shell.workflow_worker_ended(
                    lead,
                    worker,
                    "a".into(),
                    true,
                    "Done.".into(),
                    Vec::new(),
                    cx,
                );
            })
            .unwrap();
        settled(cx);
        window
            .update(cx, |shell, _, cx| {
                // Handed in, its check recorded by the runner, the gate read it...
                let ticket = ticket_of(shell, &run);
                assert_eq!(ticket.status, Status::InReview, "{:?}", ticket.errors);
                assert_eq!(ticket.checks["unit"].outcome, Outcome::Pass);
                // ...and the independent verifier has a chat of its own, once.
                let verifier = chat_for(shell, &run, "verify:a:1:").expect("a verifier chat");
                assert_ne!(verifier, worker);
                assert_eq!(shell.sessions.len(), before + 1);
                assert_eq!(
                    shell.workflow_children[&verifier].chat,
                    Chat::Verify("a".into())
                );
                let chat = shell.sessions[&verifier].read(cx);
                assert_eq!(chat.summary.provider, "codex", "the role's harness");
                assert!(chat.workflow.excluded);
                assert_eq!(chat.settings.access, AccessMode::ReadOnly, "it only reads");
                // Another end of the same checks (or a restart) asks nothing new.
                shell.workflow_checks_finished((run.clone(), "a".into()), cx);
            })
            .unwrap();
        settled(cx);
        window
            .update(cx, |shell, _, _| {
                assert_eq!(shell.sessions.len(), before + 1, "one verifier, not two");
            })
            .unwrap();
    }

    /// A runner whose checks end without a result (nothing recorded): the
    /// hand-in has its checks pending.
    fn idle_runner(shell: &mut Shell, cx: &mut Context<Shell>) {
        use crate::workflow::test_runs::Launcher;
        use traziel_core::workflow::grid::{Cancel, Event as GridEvent};
        let launcher: Launcher = std::sync::Arc::new(move |_, _, _, _, sink| {
            sink(GridEvent::Idle);
            Cancel::default()
        });
        shell.workflow_checks = None;
        TestRuns::install(&shell.store, launcher, cx);
        shell.listen_to_checks(cx);
    }

    #[gpui::test]
    fn a_finished_agent_turn_is_handed_in_on_the_strip_never_done_or_verified(
        cx: &mut TestAppContext,
    ) {
        use traziel_core::workflow::ticket::Status;
        let (window, _, lead) = crate::shell::tests::window(cx);
        cx.run_until_parked();
        let (run, worker) = window
            .update(cx, |shell, _, cx| {
                let made = implementing(shell, lead, cx);
                idle_runner(shell, cx);
                made
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |shell, _, cx| {
                shell.workflow_worker_ended(
                    lead,
                    worker,
                    "a".into(),
                    true,
                    "Done.".into(),
                    Vec::new(),
                    cx,
                );
            })
            .unwrap();
        settled(cx);
        window
            .update(cx, |shell, _, cx| {
                let ticket = ticket_of(shell, &run);
                assert_eq!(ticket.status, Status::InReview);
                assert!(ticket.checks.is_empty(), "no check has a result yet");
                // The strip and the sidebar summary say what the engine says.
                let strip = lead_run(shell, lead, cx).expect("a strip");
                let task = &strip.summary.tasks[0];
                assert_eq!(task.status, "handed");
                assert_eq!(task.label(&strip.summary, false), "Checks pending");
                assert_eq!(
                    crate::conversation::orchestrator_panel::status_label(task, true, false),
                    "Checks pending"
                );
                let saved = shell.orchestration_summaries.get(&lead).unwrap();
                assert_eq!(saved.tasks[0].status, "handed");
                assert_ne!(saved.tasks[0].status, "completed");
                assert_eq!(
                    strip.counts().done,
                    0,
                    "nothing is done until the engine closes it"
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_failing_mandatory_check_goes_back_to_the_implementer_and_no_verifier_is_made(
        cx: &mut TestAppContext,
    ) {
        use traziel_core::workflow::ticket::Outcome;
        let (window, _, lead) = crate::shell::tests::window(cx);
        cx.run_until_parked();
        let (run, worker) = window
            .update(cx, |shell, _, cx| {
                let made = implementing(shell, lead, cx);
                runner(shell, Outcome::Fail, cx);
                made
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |shell, _, cx| {
                let _ = worker;
                shell.workflow_worker_ended(
                    lead,
                    worker,
                    "a".into(),
                    true,
                    "Done.".into(),
                    Vec::new(),
                    cx,
                );
            })
            .unwrap();
        settled(cx);
        window
            .update(cx, |shell, _, _| {
                assert!(chat_for(shell, &run, "verify:").is_none());
                let retry = chat_for(shell, &run, "dispatch:a:2").expect("a second attempt");
                assert_ne!(retry, worker);
                let ticket = ticket_of(shell, &run);
                assert!(ticket.errors[0].contains("mandatory checks did not pass"));
            })
            .unwrap();
    }

    fn verdict_reply(run: &str, shell: &Shell, pass: bool, findings: &str) -> String {
        let fp = ticket_of(shell, run).fingerprint().unwrap();
        format!(
            "Looked at it.\n<{t}>{{\"ticket\":\"a\",\"fingerprint\":\"{fp}\",\"verdict\":\"{}\",\"report\":\"checked\",\"findings\":[{findings}]}}</{t}>",
            if pass { "PASS" } else { "FAIL" },
            t = flow::VERDICT_TAG
        )
    }

    /// The run, with the verifier chat made after a handed-in, checked ticket.
    fn verifying(
        window: &gpui::WindowHandle<Shell>,
        cx: &mut TestAppContext,
        lead: i64,
    ) -> (String, i64) {
        use traziel_core::workflow::ticket::Outcome;
        let (run, worker) = window
            .update(cx, |shell, _, cx| {
                let made = implementing(shell, lead, cx);
                runner(shell, Outcome::Pass, cx);
                made
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |shell, _, cx| {
                let _ = worker;
                shell.workflow_worker_ended(
                    lead,
                    worker,
                    "a".into(),
                    true,
                    "Done.".into(),
                    Vec::new(),
                    cx,
                );
            })
            .unwrap();
        settled(cx);
        let verifier = window
            .update(cx, |shell, _, _| {
                chat_for(shell, &run, "verify:a:1:").unwrap()
            })
            .unwrap();
        (run, verifier)
    }

    #[gpui::test]
    fn a_verifiers_fail_records_its_findings_and_the_implementer_is_asked_again(
        cx: &mut TestAppContext,
    ) {
        let (window, _, lead) = crate::shell::tests::window(cx);
        cx.run_until_parked();
        let (run, verifier) = verifying(&window, cx, lead);
        window
            .update(cx, |shell, _, cx| {
                let reply = verdict_reply(
                    &run,
                    shell,
                    false,
                    r#"{"text":"The header row is missing"}"#,
                );
                shell.workflow_verify_ended(lead, verifier, &reply, cx)
            })
            .unwrap();
        settled(cx);
        window
            .update(cx, |shell, _, _| {
                let ticket = ticket_of(shell, &run);
                assert!(ticket.attempts >= 2, "the second attempt began");
                assert!(
                    ticket
                        .errors
                        .iter()
                        .any(|e| e.contains("header row is missing")),
                    "{:?}",
                    ticket.errors
                );
                let again = chat_for(shell, &run, "dispatch:a:2").expect("back to an implementer");
                assert!(shell.workflow_children.contains_key(&again));
                assert!(
                    chat_for(shell, &run, "reconcile:").is_none(),
                    "nothing is done yet"
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn an_unusable_verdict_is_a_short_error_with_retry_and_records_nothing(
        cx: &mut TestAppContext,
    ) {
        let (window, _, lead) = crate::shell::tests::window(cx);
        cx.run_until_parked();
        let (run, verifier) = verifying(&window, cx, lead);
        let good = window
            .update(cx, |shell, _, _| verdict_reply(&run, shell, true, ""))
            .unwrap();
        // Cut off, split in the middle of the JSON, and invalid: never acted on.
        let cut = &good[..good.len() - 40];
        let invalid = good.replace("PASS", "MAYBE");
        for (text, brief) in [(cut.to_owned(), "cut off"), (invalid, "could not be used")] {
            window
                .update(cx, |shell, _, cx| {
                    shell.workflow_verify_ended(lead, verifier, &text, cx)
                })
                .unwrap();
            cx.run_until_parked();
            window
                .update(cx, |shell, _, cx| {
                    let (error, retry) = shell.sessions[&lead]
                        .read(cx)
                        .workflow
                        .error
                        .clone()
                        .expect("an error to retry");
                    assert!(error.brief.contains(brief), "{error:?}");
                    assert_eq!(retry, Retry::Chat(verifier));
                    assert!(ticket_of(shell, &run).verdict.is_none());
                })
                .unwrap();
        }
    }

    #[gpui::test]
    fn a_pass_closes_the_ticket_and_the_librarian_reconciles_then_the_relint_runs(
        cx: &mut TestAppContext,
    ) {
        use traziel_core::workflow::ticket::{Outcome, Status};
        let (window, _, lead) = crate::shell::tests::window(cx);
        cx.run_until_parked();
        let (run, verifier) = verifying(&window, cx, lead);
        window
            .update(cx, |shell, _, cx| {
                let reply = verdict_reply(&run, shell, true, "");
                shell.workflow_verify_ended(lead, verifier, &reply, cx)
            })
            .unwrap();
        settled(cx);
        let before = window
            .update(cx, |shell, _, _| shell.sessions.len())
            .unwrap();
        let librarian = window
            .update(cx, |shell, _, cx| {
                let ticket = ticket_of(shell, &run);
                assert_eq!(ticket.status, Status::Done);
                assert_eq!(
                    ticket.verdict.as_ref().unwrap().verifier,
                    format!("verify:{verifier}")
                );
                let librarian = chat_for(shell, &run, "reconcile:").expect("the Librarian's chat");
                assert_eq!(shell.workflow_children[&librarian].chat, Chat::Librarian);
                assert_eq!(
                    shell.sessions[&librarian].read(cx).summary.provider,
                    "codex"
                );
                // Another ask (a closed ticket seen again, a restart) makes no second chat.
                shell.workflow_advance(&run, cx);
                librarian
            })
            .unwrap();
        settled(cx);
        let docs = format!(
            "Aligned.\n<{t}>{{\"status\":\"RECONCILED\",\"files\":[],\"report\":\"aligned\"}}</{t}>",
            t = flow::DOCS_TAG
        );
        window
            .update(cx, |shell, _, cx| {
                assert_eq!(shell.sessions.len(), before, "still one Librarian");
                shell.workflow_docs_ended(lead, librarian, &docs, cx)
            })
            .unwrap();
        settled(cx);
        window
            .update(cx, |shell, _, _| {
                let store = locked(&shell.store).unwrap();
                let state = traziel_core::workflow::engine::State::replay(
                    &run,
                    &traziel_core::workflow::log::EventLog::load(&*store, &run).unwrap(),
                );
                let docs = state.docs.as_ref().expect("Docs reconciled");
                assert_eq!(docs.identity, format!("librarian:{librarian}"));
                // Step 13 followed by itself, on exactly those documents.
                for id in ["docs-lint", "docs-links"] {
                    assert_eq!(state.doc_checks[id].outcome, Outcome::Pass, "{id}");
                }
                assert!(state.relint_problems().is_empty());
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_restart_finds_the_verifier_chat_instead_of_making_another(cx: &mut TestAppContext) {
        let (window, _, lead) = crate::shell::tests::window(cx);
        cx.run_until_parked();
        let (run, verifier) = verifying(&window, cx, lead);
        let before = window
            .update(cx, |shell, _, _| shell.sessions.len())
            .unwrap();
        window
            .update(cx, |shell, _, cx| {
                let store = locked(&shell.store).unwrap();
                let resolved = flow::resolved(&store, &std::env::temp_dir()).unwrap();
                // After a restart nothing is left to redo, and the chat is known again.
                let back = flow::recover(&store, &resolved, &run, now()).unwrap();
                // (the contract's own review chat was never made in this setup)
                assert!(
                    back.redo
                        .iter()
                        .all(|i| !matches!(i, Intent::Verify { .. } | Intent::Reconcile { .. })),
                    "{:?}",
                    back.redo
                );
                let (intent, id) = back
                    .chats
                    .iter()
                    .find(|(i, _)| matches!(i, Intent::Verify { .. }))
                    .cloned()
                    .expect("the verifier is a known chat");
                assert_eq!(id, verifier);
                drop(store);
                // Even asked to make it again, the same key finds the same chat.
                shell.workflow_spawn(lead, intent, cx);
            })
            .unwrap();
        settled(cx);
        window
            .update(cx, |shell, _, _| assert_eq!(shell.sessions.len(), before))
            .unwrap();
    }

    /// The lead's ticket `a` handed to the user: the environment blocked it.
    fn escalate(shell: &Shell, run: &str) -> u64 {
        use traziel_core::workflow::engine::{Config, Engine};
        let store = locked(&shell.store).unwrap();
        let resolved = flow::resolved(&store, &std::env::temp_dir()).unwrap();
        let mut engine = Engine::open(&*store, Config::from_resolved(&resolved), run).unwrap();
        // The chat that was running is stopped before the user is asked.
        for stop in engine
            .environment_blocked("a", "the plan limit was reached", now())
            .unwrap()
        {
            engine.complete_intent(&stop.key(), None, now()).unwrap();
        }
        engine
            .state()
            .ticket("a")
            .unwrap()
            .escalation
            .clone()
            .unwrap()
            .at
    }

    fn lead_run(shell: &Shell, lead: i64, cx: &gpui::App) -> Option<StripRun> {
        shell.sessions[&lead].read(cx).orchestration.run.clone()
    }

    #[gpui::test]
    fn a_workflow_chat_is_never_shared_with_the_plain_orchestrator(cx: &mut TestAppContext) {
        use traziel_core::orchestration::{Plan, Task};
        let (window, _, lead) = crate::shell::tests::window(cx);
        window
            .update(cx, |shell, _, cx| {
                delegated(shell, lead, cx);
                shell.start_orchestration(
                    lead,
                    Plan {
                        title: "Other".into(),
                        summary: String::new(),
                        tasks: vec![Task {
                            id: "x".into(),
                            title: "X".into(),
                            prompt: "Do".into(),
                            files: vec!["src/x.rs".into()],
                            depends_on: Vec::new(),
                        }],
                    },
                    cx,
                );
                assert!(!shell.orchestrations.contains_key(&lead));
                assert!(
                    shell
                        .error
                        .as_deref()
                        .is_some_and(|e| e.contains("engineering workflow"))
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn reopening_the_lead_says_what_changed_since_it_was_last_shown_once(cx: &mut TestAppContext) {
        let (window, _, lead) = crate::shell::tests::window(cx);
        window
            .update(cx, |shell, _, cx| {
                let (_, worker) = delegated(shell, lead, cx);
                // Still at work: opening the lead has nothing to take up.
                shell.sessions[&worker].update(cx, |v, _| v.busy = true);
            })
            .unwrap();
        cx.run_until_parked();
        let reopen = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, cx| {
                    let cwd = shell.sessions[&lead].read(cx).summary.cwd.clone();
                    shell.workflow_load(lead, cwd, cx);
                })
                .unwrap();
            settled(cx);
            window
                .update(cx, |shell, _, cx| {
                    lead_run(shell, lead, cx).and_then(|run| run.resume)
                })
                .unwrap()
        };
        let first = reopen(cx).expect("the first time shows what happened");
        assert!(first.starts_with("Since you were last here: "), "{first}");
        assert!(
            first.contains("2 new") && !first.contains("handed in"),
            "{first}"
        );
        // Shown once: opened again with nothing new, it says nothing.
        assert_eq!(reopen(cx), None);
    }

    #[gpui::test]
    fn an_escalated_ticket_shows_on_the_strip_and_each_answer_is_recorded_once(
        cx: &mut TestAppContext,
    ) {
        let (window, _, lead) = crate::shell::tests::window(cx);
        cx.run_until_parked();
        let (run, worker) = window
            .update(cx, |shell, _, cx| implementing(shell, lead, cx))
            .unwrap();
        cx.run_until_parked();
        let at = window
            .update(cx, |shell, _, _| escalate(shell, &run))
            .unwrap();
        // Retry: new attempts in new chats (the test's codex cannot start, so
        // the budget runs out again and the user is asked again).
        window
            .update(cx, |shell, _, cx| {
                shell.workflow_resolve(lead, "a".into(), at, TicketDecision::Retry, cx);
            })
            .unwrap();
        settled(cx);
        let (before, attempts) = window
            .update(cx, |shell, _, cx| {
                let ticket = ticket_of(shell, &run);
                let retry = chat_for(shell, &run, "dispatch:a:2").expect("a second attempt");
                assert_ne!(retry, worker);
                assert!(ticket.attempts >= 2, "{:?}", ticket.errors);
                // The old question was answered; the new one is a different one.
                let again = ticket.escalation.as_ref().map(|e| e.at);
                assert!(again.is_some_and(|a| a != at), "asked again: {again:?}");
                let strip = lead_run(shell, lead, cx).expect("the strip follows the core");
                assert_eq!(strip.agents[0].escalation, again);
                (shell.sessions.len(), ticket.attempts)
            })
            .unwrap();
        // Answering the old question again changes nothing.
        window
            .update(cx, |shell, _, cx| {
                shell.workflow_resolve(lead, "a".into(), at, TicketDecision::Retry, cx);
            })
            .unwrap();
        settled(cx);
        window
            .update(cx, |shell, _, _| {
                assert_eq!(shell.sessions.len(), before, "no second chat");
                assert_eq!(ticket_of(shell, &run).attempts, attempts, "no dispatch");
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_ticket_marked_resolved_runs_its_checks_then_one_verifier_and_cancel_gives_it_up(
        cx: &mut TestAppContext,
    ) {
        use traziel_core::workflow::ticket::{Outcome, Status};
        let (window, _, lead) = crate::shell::tests::window(cx);
        cx.run_until_parked();
        let (run, _) = window
            .update(cx, |shell, _, cx| {
                let made = implementing(shell, lead, cx);
                runner(shell, Outcome::Pass, cx);
                made
            })
            .unwrap();
        cx.run_until_parked();
        let at = window
            .update(cx, |shell, _, _| escalate(shell, &run))
            .unwrap();
        // The strip says it is the user's turn, before anything is answered.
        window
            .update(cx, |shell, _, cx| {
                shell.workflow_resolve(lead, "a".into(), at + 1, TicketDecision::Verify, cx);
            })
            .unwrap();
        settled(cx);
        window
            .update(cx, |shell, _, cx| {
                // A wrong escalation is refused in words and changes nothing.
                let notice = shell.sessions[&lead].read(cx).workflow.notice.clone();
                assert!(
                    notice.is_some_and(|n| n.contains("no longer waits")),
                    "the refusal reaches the strip"
                );
                assert_eq!(ticket_of(shell, &run).status, Status::Blocked);
                shell.workflow_resolve(lead, "a".into(), at, TicketDecision::Verify, cx);
            })
            .unwrap();
        settled(cx);
        let verifier = window
            .update(cx, |shell, _, cx| {
                let ticket = ticket_of(shell, &run);
                assert_eq!(ticket.status, Status::InReview, "{:?}", ticket.errors);
                assert_eq!(ticket.checks["unit"].outcome, Outcome::Pass);
                let verifier = chat_for(shell, &run, "verify:a:").expect("a verifier chat");
                assert!(lead_run(shell, lead, cx).is_some());
                // Answered again (a second click): the checks do not rerun.
                shell.workflow_resolve(lead, "a".into(), at, TicketDecision::Verify, cx);
                verifier
            })
            .unwrap();
        settled(cx);
        window
            .update(cx, |shell, _, _| {
                assert_eq!(chat_for(shell, &run, "verify:a:"), Some(verifier));
                let store = locked(&shell.store).unwrap();
                let state = traziel_core::workflow::engine::State::replay(
                    &run,
                    &traziel_core::workflow::log::EventLog::load(&*store, &run).unwrap(),
                );
                assert_eq!(state.decisions.len(), 1);
            })
            .unwrap();

        // Another ticket's escalation, cancelled.
        let (window, _, lead) = crate::shell::tests::window(cx);
        cx.run_until_parked();
        let (run, _) = window
            .update(cx, |shell, _, cx| implementing(shell, lead, cx))
            .unwrap();
        cx.run_until_parked();
        let at = window
            .update(cx, |shell, _, _| escalate(shell, &run))
            .unwrap();
        window
            .update(cx, |shell, _, cx| {
                shell.workflow_resolve(lead, "a".into(), at, TicketDecision::Cancel, cx);
            })
            .unwrap();
        settled(cx);
        window
            .update(cx, |shell, _, _| {
                assert_eq!(ticket_of(shell, &run).status, Status::Cancelled);
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_closed_run_leaves_the_history_summary_and_frees_the_strip(cx: &mut TestAppContext) {
        let (window, _, lead) = crate::shell::tests::window(cx);
        cx.run_until_parked();
        let (run, _) = window
            .update(cx, |shell, _, cx| implementing(shell, lead, cx))
            .unwrap();
        cx.run_until_parked();
        // Running: the strip is there.
        window
            .update(cx, |shell, _, cx| {
                let snapshot = {
                    let store = locked(&shell.store).unwrap();
                    flow::snapshot(&store, &run).unwrap()
                };
                shell.workflow_publish(lead, &snapshot, cx);
                assert!(lead_run(shell, lead, cx).is_some());
                // The same run, closed: only the summary remains.
                let mut closed = snapshot.clone();
                closed.phase = Phase::Report;
                shell.workflow_publish(lead, &closed, cx);
                let view = shell.sessions[&lead].read(cx);
                assert!(lead_run(shell, lead, cx).is_none(), "no Finishing... Stop");
                assert!(!view.orchestration.active());
                let summary = view.orchestration.finished.clone().expect("the summary");
                assert_eq!(
                    summary.review.as_deref(),
                    Some(run.as_str()),
                    "link to the delivery report"
                );
                // Publishing the closed run again keeps it that way.
                shell.workflow_publish(lead, &closed, cx);
                assert!(lead_run(shell, lead, cx).is_none());
            })
            .unwrap();
    }

    /// Moves a chat like a turn would: `edit` changes it, then its event is seen.
    fn chat(
        window: &gpui::WindowHandle<Shell>,
        cx: &mut TestAppContext,
        id: i64,
        edit: impl FnOnce(&mut Conversation, &mut Context<Conversation>),
    ) {
        window
            .update(cx, |shell, _, cx| {
                shell.sessions[&id].update(cx, |v, cx| {
                    edit(v, cx);
                    cx.emit(SessionChanged);
                })
            })
            .unwrap();
        settled(cx);
    }
    fn limited(known: bool) -> traziel_core::usage::Limit {
        traziel_core::usage::Limit {
            resets_at: known.then(|| traziel_core::usage::now_ms() + 3_600_000),
            resume_at_reset: false,
        }
    }
    fn turn(stopped: bool, ended: bool) -> traziel_core::agent::TurnInfo {
        traziel_core::agent::TurnInfo {
            started_at: Some(1),
            // As the shared store reads it back: an end without a duration.
            completed_at: Some(if ended { 2 } else { 1 }),
            duration_known: ended,
            stopped,
            ..Default::default()
        }
    }

    #[gpui::test]
    fn a_worker_out_of_quota_keeps_its_ticket_and_hands_it_in_once_it_continues(
        cx: &mut TestAppContext,
    ) {
        use traziel_core::workflow::ticket::Status;
        let (window, _, lead) = crate::shell::tests::window(cx);
        cx.run_until_parked();
        let (run, worker) = window
            .update(cx, |shell, _, cx| {
                let made = implementing(shell, lead, cx);
                idle_runner(shell, cx);
                // Its first turn is about to begin, as when it was just made.
                shell
                    .workflows
                    .entry(lead)
                    .or_default()
                    .fresh
                    .insert(made.1);
                shell.sessions[&made.1].update(cx, |v, cx| {
                    // Never a real provider in a test; its history is read.
                    v.summary.provider = "codex".into();
                    v.install_transfer(Settings::default(), None, cx)
                });
                made
            })
            .unwrap();
        settled(cx);
        let chats = window
            .update(cx, |shell, _, _| shell.sessions.len())
            .unwrap();
        for round in 1..=2 {
            chat(&window, cx, worker, |v, _| v.busy = true);
            chat(&window, cx, worker, |v, _| {
                v.busy = false;
                v.settings.usage_limit = Some(limited(true));
            });
            // The same event again changes nothing.
            chat(&window, cx, worker, |_, _| {});
            window
                .update(cx, |shell, _, cx| {
                    let ticket = ticket_of(shell, &run);
                    assert_eq!(ticket.status, Status::InProgress, "not a failed attempt");
                    assert_eq!((ticket.attempts, ticket.pauses), (1, round));
                    assert!(ticket.errors.is_empty());
                    assert_eq!(shell.sessions.len(), chats, "no second chat for the ticket");
                    assert!(
                        shell.sessions[&worker]
                            .read(cx)
                            .settings
                            .usage_limit
                            .as_ref()
                            .unwrap()
                            .resume_at_reset,
                        "it continues by itself at the reset"
                    );
                    let strip = lead_run(shell, lead, cx).unwrap();
                    assert!(
                        strip.summary.tasks[0]
                            .blocker
                            .as_ref()
                            .unwrap()
                            .starts_with("Out of quota"),
                        "{:?}",
                        strip.summary.tasks[0]
                    );
                })
                .unwrap();
            chat(&window, cx, worker, |v, _| {
                v.settings.usage_limit = None;
                v.busy = true;
            });
            window
                .update(cx, |shell, _, _| {
                    assert!(ticket_of(shell, &run).paused.is_none())
                })
                .unwrap();
        }
        chat(&window, cx, worker, |v, _| {
            v.busy = false;
            v.settings.turns.insert(1, turn(false, true));
        });
        window
            .update(cx, |shell, _, _| {
                let ticket = ticket_of(shell, &run);
                assert_eq!(ticket.status, Status::InReview);
                assert_eq!(ticket.attempts, 1);
                assert_eq!(shell.sessions.len(), chats);
            })
            .unwrap();
    }

    /// The attempt past its time fails and its chat is stopped; the next one
    /// starts only when that chat no longer writes.
    #[gpui::test]
    fn a_ticket_past_its_time_limit_stops_its_chat_before_the_next_attempt(
        cx: &mut TestAppContext,
    ) {
        use traziel_core::workflow::ticket::Status;
        let (window, _, lead) = crate::shell::tests::window(cx);
        cx.run_until_parked();
        let (run, worker) = window
            .update(cx, |shell, _, cx| {
                let made = implementing(shell, lead, cx);
                idle_runner(shell, cx);
                shell.sessions[&made.1].update(cx, |v, _| v.busy = true);
                shell.workflow_children.insert(
                    made.1,
                    Child {
                        run: made.0.clone(),
                        chat: Chat::Worker("a".into()),
                    },
                );
                // Taken up just now: what came before does not count.
                shell.workflow_advance(&made.0, cx);
                made
            })
            .unwrap();
        settled(cx);
        window
            .update(cx, |shell, _, cx| {
                assert_eq!(ticket_of(shell, &run).status, Status::InProgress);
                assert!(shell.workflows[&lead].limit.is_some());
                shell.workflows.get_mut(&lead).unwrap().since = Since(0);
                shell.workflow_advance(&run, cx);
            })
            .unwrap();
        settled(cx);
        window
            .update(cx, |shell, _, cx| {
                let ticket = ticket_of(shell, &run);
                assert_eq!(ticket.status, Status::Pending);
                assert!(
                    ticket.errors[0].contains("timed out"),
                    "{:?}",
                    ticket.errors
                );
                assert!(!shell.sessions[&worker].read(cx).busy, "it was stopped");
                assert_eq!(chat_for(shell, &run, "dispatch:a:2"), None);
            })
            .unwrap();
        chat(&window, cx, worker, |v, _| v.end_test_stop());
        window
            .update(cx, |shell, _, _| {
                assert!(shell.workflows[&lead].stopping.is_empty());
                // The provider here always fails, so more may have followed.
                assert!(ticket_of(shell, &run).attempts >= 2);
                let next = chat_for(shell, &run, "dispatch:a:2").unwrap();
                assert_ne!(next, worker);
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_ticket_does_not_spend_its_time_while_its_chat_waits_for_the_user(cx: &mut TestAppContext) {
        let (window, _, lead) = crate::shell::tests::window(cx);
        cx.run_until_parked();
        let (run, worker) = window
            .update(cx, |shell, _, cx| {
                let made = implementing(shell, lead, cx);
                idle_runner(shell, cx);
                shell.workflow_children.insert(
                    made.1,
                    Child {
                        run: made.0.clone(),
                        chat: Chat::Worker("a".into()),
                    },
                );
                made
            })
            .unwrap();
        settled(cx);
        chat(&window, cx, worker, |v, _| {
            v.busy = true;
            v.push_test_approval();
        });
        window
            .update(cx, |shell, _, _| {
                let why = ticket_of(shell, &run).paused_why.unwrap();
                assert!(why.starts_with("Waiting for you"), "{why}");
            })
            .unwrap();
        chat(&window, cx, worker, |v, _| v.clear_test_approvals());
        window
            .update(cx, |shell, _, _| {
                assert!(ticket_of(shell, &run).paused.is_none())
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_chat_that_could_not_be_made_offers_to_make_it_again(cx: &mut TestAppContext) {
        let (window, _, lead) = crate::shell::tests::window(cx);
        window
            .update(cx, |shell, _, cx| {
                run(shell, lead, cx);
                // Its contract is gone, so its prompt cannot be written.
                let intent = Intent::Review {
                    hash: "gone".into(),
                    harness: "codex".into(),
                    model: None,
                };
                shell.workflow_execute(lead, vec![intent], cx);
            })
            .unwrap();
        for _ in 0..2 {
            cx.run_until_parked();
            window
                .update(cx, |shell, _, cx| {
                    assert_eq!(shell.workflows[&lead].unmade.len(), 1);
                    let view = shell.sessions[&lead].clone();
                    let (failure, retry) = view.read(cx).workflow.error.clone().unwrap();
                    assert_eq!(failure.brief, "The chat could not be started");
                    assert_eq!(retry, Retry::Start);
                    view.update(cx, |v, cx| v.retry_workflow(cx));
                })
                .unwrap();
        }
    }

    #[gpui::test]
    fn a_stopped_worker_is_not_handed_in_and_an_earlier_attempt_never_answers(
        cx: &mut TestAppContext,
    ) {
        use traziel_core::workflow::ticket::Status;
        let (window, _, lead) = crate::shell::tests::window(cx);
        cx.run_until_parked();
        let (run, worker) = window
            .update(cx, |shell, _, cx| {
                let made = implementing(shell, lead, cx);
                idle_runner(shell, cx);
                // Its first turn is about to begin, as when it was just made.
                shell
                    .workflows
                    .entry(lead)
                    .or_default()
                    .fresh
                    .insert(made.1);
                shell.sessions[&made.1].update(cx, |v, cx| {
                    // Never a real provider in a test; its history is read.
                    v.summary.provider = "codex".into();
                    v.install_transfer(Settings::default(), None, cx)
                });
                made
            })
            .unwrap();
        settled(cx);
        chat(&window, cx, worker, |v, _| v.busy = true);
        chat(&window, cx, worker, |v, _| {
            v.busy = false;
            v.settings.turns.insert(1, turn(true, true));
        });
        window
            .update(cx, |shell, _, cx| {
                let ticket = ticket_of(shell, &run);
                assert_eq!(ticket.status, Status::InProgress);
                assert!(ticket.paused_why.unwrap().starts_with("Stopped"));
                // Another chat, as an earlier attempt's would be after a restart.
                shell.workflow_worker_ended(
                    lead,
                    worker + 100,
                    "a".into(),
                    true,
                    "Old".into(),
                    Vec::new(),
                    cx,
                );
            })
            .unwrap();
        settled(cx);
        window
            .update(cx, |shell, _, _| {
                assert_eq!(ticket_of(shell, &run).status, Status::InProgress)
            })
            .unwrap();
    }

    /// The chat has a provider session and a receipt nothing closed: the app
    /// ended during the turn. Reading it again continues it, once.
    #[gpui::test]
    fn after_a_restart_an_interrupted_worker_continues_in_its_own_chat(cx: &mut TestAppContext) {
        use traziel_core::workflow::ticket::Status;
        let (window, _, lead) = crate::shell::tests::window(cx);
        cx.run_until_parked();
        let (run, worker) = window
            .update(cx, |shell, _, cx| {
                let made = implementing(shell, lead, cx);
                idle_runner(shell, cx);
                // Its first turn is about to begin, as when it was just made.
                shell
                    .workflows
                    .entry(lead)
                    .or_default()
                    .fresh
                    .insert(made.1);
                shell.sessions[&made.1].update(cx, |v, cx| {
                    // Never a real provider in a test; its history is read.
                    v.summary.provider = "codex".into();
                    v.install_transfer(Settings::default(), None, cx)
                });
                made
            })
            .unwrap();
        settled(cx);
        window
            .update(cx, |shell, _, cx| {
                shell.workflow_children.insert(
                    worker,
                    Child {
                        run: run.clone(),
                        chat: Chat::Worker("a".into()),
                    },
                );
                shell.sessions[&worker].update(cx, |v, _| {
                    v.summary.provider_id = Some("thread".into());
                    v.settings.turns.insert(1, turn(false, false));
                });
                let chats = shell.sessions.len();
                shell.workflow_child_changed(worker, cx);
                assert!(shell.sessions[&worker].read(cx).busy, "it continues");
                assert_eq!(shell.sessions.len(), chats);
                assert_eq!(ticket_of(shell, &run).status, Status::InProgress);
                assert!(!shell.workflows[&lead].done.contains(&worker));
            })
            .unwrap();
    }

    /// Opening the lead is enough: the worker's chat is read from the store
    /// and continues although nobody opens it.
    #[gpui::test]
    fn after_a_restart_the_lead_takes_up_a_worker_nobody_opened(cx: &mut TestAppContext) {
        // Never a real provider in a test.
        unsafe { std::env::set_var("TRAZIEL_CODEX_BINARY", "/bin/false") };
        let (window, _, lead) = crate::shell::tests::window(cx);
        cx.run_until_parked();
        let worker = window
            .update(cx, |shell, _, cx| {
                let (_, worker) = implementing(shell, lead, cx);
                idle_runner(shell, cx);
                let mut store = locked(&shell.store).unwrap();
                let mut history = traziel_core::transcript::Transcript::default();
                for (role, text) in [("user", "Work"), ("assistant", "Half")] {
                    history.begin(role);
                    history.append(text);
                }
                store.write_rows(worker, 0, &history.rows).unwrap();
                store.provider_id(worker, "thread").unwrap();
                let mut settings = Settings::default();
                settings.turns.insert(1, turn(false, false));
                store.save_agent_settings(worker, &settings).unwrap();
                let mut saved = store.sessions().unwrap();
                drop(store);
                let mut summary =
                    saved.swap_remove(saved.iter().position(|s| s.id == worker).unwrap());
                summary.provider = "codex".into();
                shell.sessions.remove(&worker);
                shell.session_summaries.insert(worker, summary);
                shell.workflows.clear();
                shell.workflow_children.clear();
                let cwd = shell.sessions[&lead].read(cx).summary.cwd.clone();
                shell.workflow_load(lead, cwd, cx);
                worker
            })
            .unwrap();
        settled(cx);
        window
            .update(cx, |shell, _, cx| {
                let chat = shell.sessions[&worker].read(cx);
                assert!(chat.history_loaded());
                let rows = chat.transcript.read(cx).source_rows();
                assert!(
                    rows.iter()
                        .any(|r| r.role == "user" && r.text.starts_with("Continue")),
                    "{rows:?}"
                );
            })
            .unwrap();
    }
}
