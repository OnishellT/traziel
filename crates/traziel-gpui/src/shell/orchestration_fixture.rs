//! Orchestrator part of `--fixture` (isolated development data only).
//!
//! `seed` stores a lead chat whose reply carries a 12-task plan block, a chat
//! that only quotes the tag, one with an invalid block, a streaming chat and
//! twelve worker chats, with the finished run's summary. `drive` then puts the
//! strip above the composer in whichever state the stage file names, so every
//! state can be opened and photographed without a provider or a paid request.
use super::*;
use crate::conversation::orchestrator_panel::{Agent, PlanError, Run};
use traziel_core::{
    orchestration::{Plan, Summary, SummaryTask, Task},
    store::Store,
    transcript::Transcript,
};

const LEAD: &str = "Orchestrator · checkout plan";
const QUOTED: &str = "Orchestrator · quoted tag";
const INVALID: &str = "Orchestrator · invalid plan";
const STREAM: &str = "Orchestrator · streaming reply";
const WORKER: &str = "Agent · ";

const TITLES: [&str; 12] = [
    "Map the checkout call sites",
    "Extract the pricing rules into a pure module and cover every currency rounding edge case with focused unit tests",
    "Test runner",
    "Migrate the cart store",
    "Add the coupon validator",
    "Wire the payment adapter",
    "Review accessibility of the form",
    "Write the migration guide",
    "Update the API documentation",
    "Add telemetry events",
    "Run the end-to-end suite",
    "Final review",
];

fn plan(count: usize) -> Plan {
    Plan {
        title: "Refactor the checkout flow and cover it with tests".into(),
        summary: "Split the work by module so independent assignments run together; the end-to-end suite waits for the code changes.".into(),
        tasks: (0..count)
            .map(|ix| Task {
                id: format!("task-{}", ix + 1),
                title: TITLES[ix].into(),
                prompt: format!("Complete assignment {} and report validation.", ix + 1),
                files: vec![["src/checkout", "src/pricing", "tests", "docs"][ix % 4].into()],
                depends_on: if ix >= 8 { vec![format!("task-{}", ix - 5)] } else { Vec::new() },
            })
            .collect(),
    }
}

fn rows(turns: &[(&str, &str)]) -> Vec<traziel_core::transcript::Row> {
    let mut transcript = Transcript::default();
    for (role, text) in turns {
        transcript.begin(role);
        transcript.append(text);
    }
    transcript.rows
}

fn session(db: &mut Store, provider: &str, cwd: &str, title: &str) -> Result<i64, String> {
    let created = db.create(provider, cwd)?;
    db.title(created.id, title)?;
    Ok(created.id)
}

fn block(plan: &Plan) -> String {
    format!(
        "<traziel_orchestration>{}</traziel_orchestration>",
        serde_json::to_string(plan).unwrap_or_default()
    )
}

/// The finished run kept with the lead: ten done, one failed, one never run.
fn finished(workers: &[i64]) -> Summary {
    Summary {
        live: false,
        tasks: (0..12)
            .map(|ix| SummaryTask {
                session: workers.get(ix).copied(),
                title: TITLES[ix].into(),
                provider: "claude".into(),
                model: None,
                status: match ix {
                    10 => "failed",
                    11 => "blocked",
                    _ => "completed",
                }
                .into(),
                ..Default::default()
            })
            .collect(),
    }
}

pub(crate) fn seed(db: &mut Store, cwd: &str) -> Result<(), String> {
    if db.sessions()?.iter().any(|s| s.title == LEAD) {
        return Ok(());
    }
    let plan = plan(12);
    let workers: Vec<i64> = (0..12)
        .map(|ix| {
            let id = session(db, "claude", cwd, &format!("{WORKER}{}", TITLES[ix]))?;
            db.write_rows(
                id,
                0,
                &rows(&[
                    (
                        "user",
                        &format!("You are completing assignment task-{}.", ix + 1),
                    ),
                    (
                        "assistant",
                        "Working on it. Changes and validation are reported below.",
                    ),
                ]),
            )?;
            Ok(id)
        })
        .collect::<Result<_, String>>()?;
    let lead = session(db, "claude", cwd, LEAD)?;
    db.write_rows(
        lead,
        0,
        &rows(&[
            ("user", "Refactor the checkout flow and add tests"),
            (
                "assistant",
                &format!(
                    "I inspected the project and prepared a plan.\n\n{}\n\nReview it and press Start.",
                    block(&plan)
                ),
            ),
        ]),
    )?;
    db.save_orchestration_summary(lead, &finished(&workers))?;
    let quoted = session(db, "claude", cwd, QUOTED)?;
    db.write_rows(
        quoted,
        0,
        &rows(&[
            ("user", "Which tag does the orchestrator use?"),
            (
                "assistant",
                "The plan is wrapped in `<traziel_orchestration>` tags. For example:\n\n```xml\n<traziel_orchestration>{\"title\":\"Example\"}</traziel_orchestration>\n```\n\nThat is all there is to it.",
            ),
        ]),
    )?;
    let invalid = session(db, "claude", cwd, INVALID)?;
    db.write_rows(
        invalid,
        0,
        &rows(&[
            ("user", "Plan a risky change"),
            (
                "assistant",
                "Here is my plan.\n\n<traziel_orchestration>{\"title\":\"\",\"tasks\":[]}</traziel_orchestration>\n\nLet me know.",
            ),
        ]),
    )?;
    let stream = session(db, "claude", cwd, STREAM)?;
    db.write_rows(stream, 0, &rows(&[("user", "Plan the migration")]))?;
    Ok(())
}

fn run(count: usize, now: &str) -> Run {
    let statuses: Vec<(&str, bool)> = (0..count)
        .map(|ix| match (now, ix) {
            ("run1", _) => ("running", false),
            ("run12", ix) => match ix {
                0..=2 => ("completed", false),
                3 => ("running", false),
                _ => ("queued", false),
            },
            ("simultaneous", ix) => match ix {
                0..=1 => ("completed", false),
                2..=5 => ("running", false),
                _ => ("queued", false),
            },
            ("waiting", ix) => {
                if ix < 4 {
                    ("completed", false)
                } else {
                    ("queued", false)
                }
            }
            ("decision", ix) => match ix {
                0..=2 => ("completed", false),
                3 => ("running", true),
                4 | 5 => ("running", false),
                _ => ("queued", false),
            },
            ("failed", ix) => match ix {
                0..=1 => ("completed", false),
                2 => ("failed", false),
                3 | 4 => ("running", false),
                _ => ("queued", false),
            },
            ("blocked", ix) => match ix {
                0 => ("completed", false),
                1 => ("failed", false),
                2 => ("blocked", false),
                3 => ("running", false),
                _ => ("queued", false),
            },
            ("finish", ix) => match ix {
                10 => ("failed", false),
                11 => ("blocked", false),
                _ => ("completed", false),
            },
            _ => ("queued", false),
        })
        .collect();
    let plan = plan(count);
    Run {
        summary: Summary {
            live: now != "finish",
            tasks: plan
                .tasks
                .iter()
                .zip(&statuses)
                .map(|(task, (status, _))| SummaryTask {
                    session: (*status != "queued").then_some(0),
                    title: task.title.clone(),
                    provider: "claude".into(),
                    model: None,
                    status: (*status).into(),
                    ..Default::default()
                })
                .collect(),
        },
        agents: plan
            .tasks
            .iter()
            .zip(&statuses)
            .map(|(task, (status, needs_input))| Agent {
                id: task.id.clone(),
                files: task.files.clone(),
                depends_on: task.depends_on.clone(),
                needs_input: *needs_input,
                detail: match *status {
                    "failed" => "error: the test suite exited with status 1\n  checkout.test.mjs: expected 3 to equal 4".into(),
                    "blocked" => "A task it depends on did not complete.".into(),
                    _ => String::new(),
                },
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

impl Shell {
    /// The fixture chat with this title, opened into memory if it was only listed.
    fn fixture_session(&mut self, title: &str, cx: &mut Context<Self>) -> Option<i64> {
        let id = self
            .session_summaries
            .iter()
            .find(|(_, summary)| summary.title == title)
            .map(|(id, _)| *id)?;
        self.ensure_session(id, cx)?;
        Some(id)
    }

    /// Applies the stage named in the fixture's stage file.
    pub(crate) fn orchestrator_stage(
        &mut self,
        stage: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(lead) = self.fixture_session(LEAD, cx) else {
            return;
        };
        let mut workers: Vec<i64> = self
            .session_summaries
            .iter()
            .filter(|(_, summary)| summary.title.starts_with(WORKER))
            .map(|(id, _)| *id)
            .collect();
        workers.sort_unstable();
        let (kind, argument) = stage.split_once(':').unwrap_or((stage, ""));
        if kind == "open" {
            let title = match argument {
                "lead" => LEAD,
                "quoted" => QUOTED,
                "invalid" => INVALID,
                _ => STREAM,
            };
            if let Some(id) = self.fixture_session(title, cx) {
                self.open(id, window, cx);
            }
            return;
        }
        if kind == "stream" {
            self.fixture_stream(argument.parse().unwrap_or(0), cx);
            return;
        }
        let Some(view) = self.sessions.get(&lead).cloned() else {
            return;
        };
        let attach = |mut run: Run| {
            for (task, worker) in run.summary.tasks.iter_mut().zip(&workers) {
                task.session = task.session.map(|_| *worker);
            }
            run
        };
        view.update(cx, |view, cx| match kind {
            "idle" => view.fixture_orchestration(false, None, None, None, cx),
            "preparing" => view.fixture_orchestration(true, None, None, None, cx),
            "plan1" => view.fixture_orchestration(false, Some(plan(1)), None, None, cx),
            "plan12" => view.fixture_orchestration(false, Some(plan(12)), None, None, cx),
            "error" => view.fixture_orchestration(
                false,
                None,
                Some(PlanError {
                    brief: "The plan could not be used".into(),
                    detail: "Invalid task plan: missing field `title` at line 1 column 2".into(),
                }),
                None,
                cx,
            ),
            // Reader's controls, so a still can show them without a pointer.
            "expand" => {
                view.orchestration.folded = false;
                cx.notify();
            }
            "fold" => {
                view.orchestration.folded = true;
                cx.notify();
            }
            "review" => {
                view.orchestration.reviewing = true;
                cx.notify();
            }
            "groups" => {
                view.orchestration.folded = false;
                view.orchestration
                    .toggle_group(crate::conversation::orchestrator_panel::Group::Waiting);
                view.orchestration
                    .toggle_group(crate::conversation::orchestrator_panel::Group::Done);
                view.orchestration.toggle_agent(0);
                cx.notify();
            }
            "run1" => {
                view.fixture_orchestration(false, None, None, Some(attach(run(1, "run1"))), cx)
            }
            "finish" => {
                view.fixture_orchestration(false, None, None, Some(attach(run(12, "finish"))), cx);
                view.set_orchestration_run(None, cx);
            }
            other => {
                let count = if other == "waiting" { 8 } else { 12 };
                view.fixture_orchestration(false, None, None, Some(attach(run(count, other))), cx)
            }
        });
    }

    /// The streaming chat shows the first `chunks` fragments of a reply, cut
    /// where a tag or its JSON can be split.
    fn fixture_stream(&mut self, chunks: usize, cx: &mut Context<Self>) {
        const CHUNKS: [&str; 9] = [
            "I inspected the project",
            " and prepared a plan.\n\n<traz",
            "iel_orchestr",
            "ation>{\"title\":\"Migrate",
            "\",\"summary\":\"S\",\"tasks\":[{\"id\":\"task-1\",",
            "\"title\":\"A\",\"prompt\":\"P\",\"files\":[\"src\"],\"depends_on\":[]}]}</traziel",
            "_orchestration>",
            "\n\nReview it and press Start.",
            "",
        ];
        let Some(id) = self.fixture_session(STREAM, cx) else {
            return;
        };
        let Some(view) = self.sessions.get(&id).cloned() else {
            return;
        };
        let text: String = CHUNKS[..chunks.min(CHUNKS.len())].concat();
        let mut transcript = Transcript::default();
        transcript.begin("user");
        transcript.append("Plan the migration");
        transcript.begin("assistant");
        transcript.append(&text);
        let live = chunks < CHUNKS.len() - 1;
        view.update(cx, |view, cx| {
            view.transcript.update(cx, |t, cx| {
                t.streaming(live, cx);
                t.patch(0, transcript.rows.clone(), cx);
            });
        });
    }
}

/// Reads the stage file twice a second and applies each new stage.
pub(crate) fn drive(
    shell: gpui::Entity<Shell>,
    window: gpui::AnyWindowHandle,
    file: std::path::PathBuf,
    cx: &mut App,
) {
    let shell = shell.downgrade();
    cx.spawn(async move |cx| {
        let mut last = String::new();
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(300))
                .await;
            let Ok(stage) = std::fs::read_to_string(&file) else {
                continue;
            };
            let stage = stage.trim().to_owned();
            if stage.is_empty() || stage == last {
                continue;
            }
            last.clone_from(&stage);
            let applied = cx.update_window(window, |_, window, cx| {
                shell.update(cx, |shell, cx| shell.orchestrator_stage(&stage, window, cx))
            });
            eprintln!(
                "orchestrator stage {stage}: {}",
                if applied.is_ok() {
                    "applied"
                } else {
                    "window gone"
                }
            );
            if applied.is_err() {
                break;
            }
        }
    })
    .detach();
}
