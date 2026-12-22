//! The tests of workflow tickets, run and shown live. One entity for the app
//! owns every ticket's grid and the runs in flight; views only read it.
//!
//! Everything slow happens off the UI thread: reading the run and its stored
//! results, the test commands themselves, the evidence logs and recording the
//! result in the engine. A runner thread pushes what it really reported into a
//! queue and, when the queue was empty, wakes one task; that task waits one
//! frame and applies everything that arrived as a single update, so a burst of
//! hundreds of results costs one render, not hundreds.
use crate::runtime::{Database, locked};
use gpui::{App, AppContext, Context, Entity, EventEmitter, Global, Task};
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use traziel_core::workflow::{
    checks::{self, CheckRun, Selection},
    flow,
    grid::{self, Activity, Cancel, Event, Grid, Job, Plan, Recorded},
};

/// The run and the ticket whose checks a grid shows.
pub(crate) type Key = (String, String);

/// One frame: what the runner reports inside it is shown together.
const FRAME: Duration = Duration::from_millis(16);

pub(crate) type Recorder = Box<dyn Fn(&CheckRun) -> Recorded + Send>;
pub(crate) type Sink = Box<dyn Fn(Event) + Send + Sync>;
/// How jobs reach a runner thread; tests replace it to see what was asked.
pub(crate) type Launcher = Arc<dyn Fn(PathBuf, Plan, Vec<Job>, Recorder, Sink) -> Cancel>;

/// Why nothing runs for an imported run.
pub(crate) const HELD: &str =
    "This work was imported and has not been continued here. Choose \"Continue here\" first.";

pub(crate) fn default_launcher() -> Launcher {
    Arc::new(|data_dir, plan, jobs, record, sink| grid::start(data_dir, plan, jobs, record, sink))
}

/// A run of a ticket's checks ended, the workflow's or the user's: the gate
/// reads what they said (`pipeline::settle`) and the verifier step follows.
pub(crate) struct Finished(pub Key);
impl EventEmitter<Finished> for TestRuns {}

#[derive(Default)]
pub(crate) struct Ticket {
    pub plan: Option<Plan>,
    pub grid: Option<Grid>,
    pub loading: bool,
    pub error: Option<String>,
    cancel: Option<Cancel>,
    /// The jobs are queued and the ticket's current version is being read:
    /// the runner has not started yet.
    starting: bool,
    /// What the engine did with each check's latest finished run.
    pub recorded: BTreeMap<String, Recorded>,
    /// The user cancelled the run in flight.
    pub cancelled: bool,
    /// An automatic run waits for the checks to be read: `force` or not.
    pending_auto: Option<bool>,
}
impl Ticket {
    pub fn busy(&self) -> bool {
        self.grid.as_ref().is_some_and(Grid::busy)
    }
}

struct Shared {
    queue: Mutex<Vec<(Key, Event)>>,
    waiting: AtomicBool,
}

pub(crate) struct TestRuns {
    store: Database,
    data_dir: PathBuf,
    tickets: HashMap<Key, Ticket>,
    shared: Arc<Shared>,
    wake: async_channel::Sender<()>,
    launcher: Launcher,
    /// How many times the apply step changed something: the number of
    /// updates views were asked to draw.
    pub updates: u64,
    _pump: Task<()>,
}

struct Handle(Entity<TestRuns>);
impl Global for Handle {}

impl TestRuns {
    /// The app's one instance, made on first use.
    pub(crate) fn shared(store: &Database, cx: &mut App) -> Entity<Self> {
        if let Some(handle) = cx.try_global::<Handle>() {
            return handle.0.clone();
        }
        let data_dir = locked(store)
            .ok()
            .and_then(|s| s.data_dir().map(std::path::Path::to_path_buf))
            .unwrap_or_else(|| std::env::temp_dir().join("traziel-workflow"));
        let entity = cx.new(|cx| Self::new(store.clone(), data_dir, default_launcher(), cx));
        cx.set_global(Handle(entity.clone()));
        entity
    }

    /// The app's one instance with a launcher of the test's own.
    #[cfg(test)]
    pub(crate) fn install(store: &Database, launcher: Launcher, cx: &mut App) -> Entity<Self> {
        let data_dir = locked(store)
            .ok()
            .and_then(|s| s.data_dir().map(std::path::Path::to_path_buf))
            .unwrap_or_else(|| std::env::temp_dir().join("traziel-workflow"));
        let entity = cx.new(|cx| Self::new(store.clone(), data_dir, launcher, cx));
        cx.set_global(Handle(entity.clone()));
        entity
    }

    pub(crate) fn new(
        store: Database,
        data_dir: PathBuf,
        launcher: Launcher,
        cx: &mut Context<Self>,
    ) -> Self {
        let shared = Arc::new(Shared {
            queue: Mutex::new(Vec::new()),
            waiting: AtomicBool::new(false),
        });
        let (wake, woken) = async_channel::unbounded::<()>();
        let source = shared.clone();
        let pump = cx.spawn(async move |this, cx| {
            while woken.recv().await.is_ok() {
                // Let the rest of this frame's results arrive, then show
                // them together.
                cx.background_executor().timer(FRAME).await;
                source.waiting.store(false, Ordering::SeqCst);
                let batch = std::mem::take(&mut *source.queue.lock().unwrap());
                if batch.is_empty() {
                    continue;
                }
                if this.update(cx, |this, cx| this.apply(batch, cx)).is_err() {
                    break;
                }
            }
        });
        Self {
            store,
            data_dir,
            tickets: HashMap::new(),
            shared,
            wake,
            launcher,
            updates: 0,
            _pump: pump,
        }
    }

    pub(crate) fn get(&self, key: &Key) -> Option<&Ticket> {
        self.tickets.get(key)
    }

    // ----- loading -----------------------------------------------------------

    /// Reads the ticket's checks and their last stored results (once); a
    /// restart shows the last real state this way.
    pub(crate) fn open(&mut self, key: &Key, cx: &mut Context<Self>) {
        let entry = self.tickets.entry(key.clone()).or_default();
        if entry.grid.is_some() || entry.loading {
            return;
        }
        self.read(key, cx);
    }

    fn read(&mut self, key: &Key, cx: &mut Context<Self>) {
        let entry = self.tickets.entry(key.clone()).or_default();
        entry.loading = true;
        entry.error = None;
        let (store, data_dir, key) = (self.store.clone(), self.data_dir.clone(), key.clone());
        let read = cx.background_executor().spawn({
            let key = key.clone();
            async move {
                let plan = {
                    let store = locked(&store)?;
                    grid::plan(&store, &key.0, &key.1)?
                };
                let registry = checks::load_registry(&data_dir, &key.0)?;
                Ok::<_, String>((Grid::new(&plan, &registry), plan))
            }
        });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |this, cx| {
                let entry = this.tickets.entry(key.clone()).or_default();
                entry.loading = false;
                match result {
                    Ok((grid, plan)) => {
                        // A run that started meanwhile already has its rows.
                        if entry.grid.is_none() || !entry.busy() {
                            entry.grid = Some(grid);
                            entry.plan = Some(plan);
                        }
                    }
                    Err(error) => entry.error = Some(error),
                }
                let asked = entry.pending_auto.take();
                let readable = entry.plan.is_some();
                this.updates += 1;
                cx.notify();
                match asked {
                    Some(force) if readable => this.launch_mandatory(&key, force, cx),
                    // The checks could not be read: say so, never hang.
                    Some(_) => cx.emit(Finished(key.clone())),
                    None => {}
                }
            });
        })
        .detach();
    }

    // ----- asking for runs -----------------------------------------------------

    /// The workflow runs the ticket's mandatory checks after its implementer
    /// handed it in (or after a change invalidated them). [`Finished`] says
    /// when the run ended, however it ended.
    pub(crate) fn auto_run(&mut self, key: &Key, force: bool, cx: &mut Context<Self>) {
        let entry = self.tickets.entry(key.clone()).or_default();
        if entry.busy() {
            // The end of the run in flight is told; the flow then asks for
            // what is still missing.
            return;
        }
        entry.pending_auto = Some(force);
        // Always read again: the ticket's checks change when the user allows
        // a command for one that had none.
        if !entry.loading {
            self.read(key, cx);
        }
    }

    fn launch_mandatory(&mut self, key: &Key, force: bool, cx: &mut Context<Self>) {
        let jobs: Vec<Job> = self
            .tickets
            .get(key)
            .and_then(|t| t.plan.as_ref())
            .map(|plan| {
                plan.checks
                    .iter()
                    .filter(|c| c.mandatory && c.command.is_some())
                    .map(|c| Job {
                        check: c.id.clone(),
                        selection: Selection::All,
                        force,
                    })
                    .collect()
            })
            .unwrap_or_default();
        if jobs.is_empty() {
            // Nothing to run: the gate still reads what the ticket has.
            cx.emit(Finished(key.clone()));
            return;
        }
        self.launch(key, jobs, cx);
    }

    /// Every check the project has a command for, in the ticket's order.
    pub(crate) fn run_all(&mut self, key: &Key, force: bool, cx: &mut Context<Self>) {
        let jobs: Vec<Job> = self
            .tickets
            .get(key)
            .and_then(|t| t.plan.as_ref())
            .map(|plan| {
                plan.checks
                    .iter()
                    .filter(|c| c.command.is_some())
                    .map(|c| Job {
                        check: c.id.clone(),
                        selection: Selection::All,
                        force,
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.launch(key, jobs, cx);
    }

    pub(crate) fn run_check(
        &mut self,
        key: &Key,
        check: &str,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        self.launch(
            key,
            vec![Job {
                check: check.into(),
                selection: Selection::All,
                force,
            }],
            cx,
        );
    }

    /// Repeats one test: only that test when the runner can select it,
    /// otherwise its whole group, which the record says.
    pub(crate) fn repeat(&mut self, key: &Key, check: &str, case: &str, cx: &mut Context<Self>) {
        self.launch(
            key,
            vec![Job {
                check: check.into(),
                selection: Selection::Case(case.into()),
                force: true,
            }],
            cx,
        );
    }

    fn launch(&mut self, key: &Key, jobs: Vec<Job>, cx: &mut Context<Self>) {
        let Some(ticket) = self.tickets.get_mut(key) else {
            return;
        };
        let Some(plan) = ticket.plan.clone() else {
            return;
        };
        // One run per ticket at a time: a new request waits for the end of
        // the one in flight instead of competing with it.
        if jobs.is_empty() || ticket.busy() {
            return;
        }
        // The queue shows at once; what the ticket is now is read off the UI
        // thread (the store may be busy) and the runner starts when it is known.
        let grid = ticket
            .grid
            .get_or_insert_with(|| Grid::new(&plan, &Default::default()));
        for job in &jobs {
            grid.queue(&job.check);
        }
        ticket.cancelled = false;
        ticket.recorded.clear();
        ticket.starting = true;
        self.updates += 1;
        cx.notify();
        let store = self.store.clone();
        let read = cx.background_executor().spawn(async move {
            // The results carry what the ticket is at this moment (its
            // attempt and version), not what it was when the plan was read.
            match locked(&store) {
                // An imported run does nothing here until the user continues it.
                Ok(store) if flow::held(&store, &plan.run).unwrap_or(false) => None,
                Ok(store) => {
                    let now = traziel_core::time::now_ms();
                    // Asked for again: they are no longer stopped by the user.
                    let _ = grid::stopped(&store, &plan.run, &plan.ticket, false, now);
                    Some(grid::stamped(&store, &plan, now))
                }
                Err(_) => Some(plan),
            }
        });
        let key = key.clone();
        cx.spawn(async move |this, cx| {
            let plan = read.await;
            let _ = this.update(cx, |this, cx| this.start(&key, plan, jobs, cx));
        })
        .detach();
    }

    /// The plan is stamped: hand the jobs to the runner, unless the user
    /// cancelled while the ticket was being read.
    fn start(&mut self, key: &Key, plan: Option<Plan>, jobs: Vec<Job>, cx: &mut Context<Self>) {
        let Some(ticket) = self.tickets.get_mut(key) else {
            return;
        };
        ticket.starting = false;
        if plan.is_none() {
            for job in &jobs {
                let why = Recorded::Failed(HELD.to_owned());
                ticket.recorded.insert(job.check.clone(), why);
            }
        }
        let Some(plan) = plan.filter(|_| !ticket.cancelled) else {
            if let Some(grid) = ticket.grid.as_mut() {
                for job in &jobs {
                    grid.unqueue(&job.check);
                }
            }
            if ticket.cancelled {
                self.remember_stop(key, cx);
            }
            self.updates += 1;
            cx.notify();
            return;
        };
        let (shared, wake) = (self.shared.clone(), self.wake.clone());
        let sink_key = key.clone();
        let sink: Sink = Box::new(move |event| {
            shared.queue.lock().unwrap().push((sink_key.clone(), event));
            if !shared.waiting.swap(true, Ordering::SeqCst) {
                let _ = wake.try_send(());
            }
        });
        let store = self.store.clone();
        let recording = plan.clone();
        let record: Recorder = Box::new(move |run| match locked(&store) {
            Ok(store) => grid::record(&store, &recording, run, traziel_core::time::now_ms()),
            Err(error) => Recorded::Failed(error),
        });
        ticket.cancel = Some((self.launcher)(
            self.data_dir.clone(),
            plan,
            jobs,
            record,
            sink,
        ));
        self.updates += 1;
        cx.notify();
    }

    /// Stops the ticket's run: the command in flight is killed with its
    /// process group and what was still queued never starts.
    pub(crate) fn cancel(&mut self, key: &Key, cx: &mut Context<Self>) {
        let Some(ticket) = self.tickets.get_mut(key) else {
            return;
        };
        if let Some(cancel) = &ticket.cancel {
            cancel.cancel();
            ticket.cancelled = true;
            self.updates += 1;
            cx.notify();
        } else if ticket.starting {
            // Nothing runs yet: the run is dropped when it would start.
            ticket.cancelled = true;
            self.updates += 1;
            cx.notify();
        }
    }

    // ----- what the runner said -------------------------------------------------

    fn apply(&mut self, batch: Vec<(Key, Event)>, cx: &mut Context<Self>) {
        let mut finished = Vec::new();
        for (key, event) in batch {
            let Some(ticket) = self.tickets.get_mut(&key) else {
                continue;
            };
            let Some(grid) = ticket.grid.as_mut() else {
                continue;
            };
            match event {
                Event::Run(event) => {
                    grid.apply(&event);
                }
                Event::Dropped(check) => grid.unqueue(&check),
                Event::Recorded(check, recorded) => {
                    ticket.recorded.insert(check, recorded);
                }
                Event::Idle => {
                    ticket.cancel = None;
                    // Whoever asked for the run, the gate reads its end.
                    finished.push((key.clone(), ticket.cancelled));
                }
            }
        }
        self.updates += 1;
        cx.notify();
        for (key, cancelled) in finished {
            if cancelled {
                self.remember_stop(&key, cx);
            } else {
                cx.emit(Finished(key));
            }
        }
    }

    /// Writes that the user stopped the checks, then tells the flow, so every
    /// view says so and a restart does not run them by itself.
    fn remember_stop(&self, key: &Key, cx: &mut Context<Self>) {
        let (store, key) = (self.store.clone(), key.clone());
        let write = cx.background_executor().spawn({
            let key = key.clone();
            async move {
                let now = traziel_core::time::now_ms();
                grid::stopped(&*locked(&store)?, &key.0, &key.1, true, now)
            }
        });
        cx.spawn(async move |this, cx| {
            let written = write.await;
            let _ = this.update(cx, |this, cx| {
                if let (Err(error), Some(ticket)) = (written, this.tickets.get_mut(&key)) {
                    ticket.error = Some(error);
                }
                cx.emit(Finished(key));
            });
        })
        .detach();
    }

    /// Hands events to the same queue the runner uses (tests, and anything
    /// that reports for a runner of its own).
    #[cfg(test)]
    pub(crate) fn push(&self, key: &Key, events: impl IntoIterator<Item = Event>) {
        let mut queue = self.shared.queue.lock().unwrap();
        queue.extend(events.into_iter().map(|e| (key.clone(), e)));
        drop(queue);
        if !self.shared.waiting.swap(true, Ordering::SeqCst) {
            let _ = self.wake.try_send(());
        }
    }

    /// Writes the run's delivery report from what is stored, off the UI
    /// thread, and gives its path.
    pub(crate) fn report(
        &self,
        key: &Key,
        cx: &mut Context<Self>,
    ) -> Task<Result<PathBuf, String>> {
        let (store, data_dir, run) = (self.store.clone(), self.data_dir.clone(), key.0.clone());
        cx.background_executor().spawn(async move {
            let text = {
                let store = locked(&store)?;
                traziel_core::workflow::flow::delivery_report(&store, &data_dir, &run)?
            };
            let path = checks::run_dir(&data_dir, &run).join("report.md");
            std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
            std::fs::write(&path, text).map_err(|e| e.to_string())?;
            Ok(path)
        })
    }

    /// The checks of `grid` that are not idle: used by views to show a
    /// spinner only while something really runs.
    pub(crate) fn running(&self, key: &Key) -> bool {
        self.tickets
            .get(key)
            .and_then(|t| t.grid.as_ref())
            .is_some_and(|g| g.rows.iter().any(|r| r.activity == Activity::Running))
    }
}
