//! Engineering-workflow part of `--fixture` (isolated development data only;
//! `main` refuses fixtures with the desktop database).
//!
//! Seeds `<data dir>/workflow-fixture/{alpha,beta}`: a copy of the controlled
//! test battery in `tests/fixtures/engineering-workflow/project`, the workflow
//! settings (global on; alpha inherits everything, beta overrides retries and
//! limits), the formal rules, a request with two local tickets per project and
//! sample chats. Idempotent: running it again on the same data directory
//! creates nothing new, never overwrites settings the user changed there, and
//! never touches the failure switch (`switches/fail`).
use std::path::{Path, PathBuf};
use traziel_core::store::Store;
use traziel_core::transcript::Transcript;
use traziel_core::workflow::{
    self,
    board::{self, Cache, Simulated, Source, TaskInput, Tasks},
    contract::Request,
    engine::{Config, Engine},
    settings::{self, Global, Limits, Project, Setting, Shared, TestCommand},
    ticket::{CheckSpec, TicketSpec},
};

mod ux;

macro_rules! fixture_file {
    ($path:literal) => {
        (
            $path,
            include_str!(concat!(
                "../tests/fixtures/engineering-workflow/project/",
                $path
            )),
        )
    };
}

const FILES: &[(&str, &str)] = &[
    fixture_file!("src/discount.mjs"),
    fixture_file!("tests/discount.test.mjs"),
    fixture_file!("tests/unit.rs"),
    fixture_file!("scripts/links.sh"),
    fixture_file!("docs/guide.md"),
    fixture_file!("formal/statement.md"),
    fixture_file!("formal/examples.test.mjs"),
    fixture_file!("formal/discount_proof.rs"),
];
const FORMAL_RULES: &str =
    include_str!("../tests/fixtures/engineering-workflow/project/formal.json");
const JIRA: &str = include_str!("../tests/fixtures/engineering-workflow/jira.json");
const JIRA_KEY: &str = "PRJ";
const CONTRACT: &str = include_str!("../tests/fixtures/engineering-workflow/contract.json");
const SWITCHES_README: &str = "Create a file named `fail` here to make the node-unit test \
`switchable: fails while switches/fail exists` fail; delete it to make it pass. \
Create `slow` to make `slow: waits while switches/slow exists` wait about a minute, so a run \
can be cancelled while it is going.\n";

pub const PROJECTS: [&str; 2] = ["alpha", "beta"];

/// The canned Jira the task board reads in `--fixture` mode.
pub fn simulated_jira() -> Result<Simulated, String> {
    Simulated::parse(JIRA)
}

#[derive(Debug, Default)]
pub struct Seeded {
    pub root: PathBuf,
    /// What this call created; empty when everything already existed.
    pub created: Vec<String>,
}

pub fn root(data_dir: &Path) -> PathBuf {
    data_dir.join("workflow-fixture")
}

fn test_commands() -> Vec<TestCommand> {
    vec![
        TestCommand {
            id: "node-unit".into(),
            command: "node --test --test-reporter=tap tests/discount.test.mjs".into(),
            mandatory: true,
            inputs: vec!["src".into(), "tests".into(), "switches".into()],
        },
        TestCommand {
            id: "rust-unit".into(),
            command: "mkdir -p target && rustc --edition 2021 --test -o target/unit-tests tests/unit.rs && ./target/unit-tests --test-threads=1".into(),
            mandatory: true,
            inputs: vec!["tests/unit.rs".into()],
        },
        TestCommand {
            id: "links".into(),
            command: "sh scripts/links.sh".into(),
            mandatory: false,
            inputs: vec!["docs".into(), "scripts".into()],
        },
    ]
}

fn project_settings(name: &str) -> Project {
    let mut shared = Shared::default();
    if name == "beta" {
        shared.retries = Setting::Value(1);
        shared.limits = Setting::Value(Limits {
            max_agents: 2,
            ticket_minutes: 30,
        });
    }
    Project {
        shared,
        paths: vec!["src".into(), "tests".into(), "docs".into(), "formal".into()],
        test_commands: test_commands(),
        formal_allowed: Vec::new(),
        jira_project: Some(JIRA_KEY.into()),
    }
}

fn tickets() -> Vec<TicketSpec> {
    let check = |id: &str, mandatory| CheckSpec {
        id: id.into(),
        mandatory,
    };
    vec![
        TicketSpec {
            id: "T1".into(),
            title: "Discount never makes a total negative".into(),
            body: "Keep `discount` at or above zero for any percent and cover it with tests."
                .into(),
            scope: vec!["src/discount.mjs".into(), "tests/discount.test.mjs".into()],
            depends_on: vec![],
            requirements: vec!["I1".into()],
            checks: vec![
                check("node-unit", true),
                check("rust-unit", true),
                check("links", false),
            ],
        },
        TicketSpec {
            id: "T2".into(),
            title: "Document the discount rule".into(),
            body: "Explain the rule in docs/guide.md and link the tests and the statement.".into(),
            scope: vec!["docs/guide.md".into()],
            depends_on: vec!["T1".into()],
            requirements: vec!["I1".into()],
            checks: vec![check("links", true)],
        },
    ]
}

/// Writes `contents` unless the file already holds exactly that.
fn write_if_changed(path: &Path, contents: &str) -> Result<bool, String> {
    if std::fs::read_to_string(path).is_ok_and(|existing| existing == contents) {
        return Ok(false);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(path, contents).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(true)
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn chats(name: &str) -> Vec<(String, Vec<(&'static str, String)>)> {
    let mut out = vec![(
        format!("Workflow · {name} · discount rule"),
        vec![
            (
                "user",
                "Make sure a discount can never push an order total below zero, and document the rule.".to_string(),
            ),
            (
                "assistant",
                format!(
                    "Sample chat from the workflow fixture (local data, no model was called).\n\n\
                     Project `{name}` has the request above, tickets T1 and T2, three test commands \
                     (`node-unit` with TAP, `rust-unit` with libtest, `links` with totals only) and two formal rules.\n\n\
                     To see a failure: create `switches/fail` in the project, run the tests, then delete it and repeat the failed test."
                ),
            ),
        ],
    )];
    if name == "beta" {
        out.push((
            "Workflow · beta · project overrides".into(),
            vec![
                ("user", "Why does beta retry only once?".to_string()),
                (
                    "assistant",
                    "Sample chat from the workflow fixture. Beta overrides two shared workflow settings: \
                     retries = 1 and limits = 2 agents, 30 minutes per ticket. Everything else, including the \
                     template and the roles (Claude Code by default), is inherited from the global settings, like alpha."
                        .to_string(),
                ),
            ],
        ));
    }
    out
}

fn board_tasks(chat: Option<i64>) -> Result<Tasks, String> {
    let task = |title: &str, body: &str, status, assignee: &str| TaskInput {
        title: title.into(),
        body: body.into(),
        status: Some(status),
        assignee: assignee.into(),
        ..TaskInput::default()
    };
    let mut tasks = Tasks::default();
    use workflow::ticket::Status::*;
    let first = tasks.create(
        &TaskInput {
            files: vec!["src/discount.mjs".into(), "tests/discount.test.mjs".into()],
            ..task(
                "Check the discount at 0% and 100%",
                "Run the edge cases by hand and note anything odd before the tests are extended.",
                InProgress,
                "Mara Voss",
            )
        },
        traziel_core::time::now_ms(),
    )?;
    tasks.comment(
        &first,
        "Zero percent leaves the total as it is. 100% gives zero, not negative.",
        traziel_core::time::now_ms(),
    )?;
    tasks.create(
        &TaskInput {
            depends_on: vec![first.clone()],
            files: vec!["docs/guide.md".into()],
            ..task(
                "Write the percent cap into the guide",
                "Say that a discount above 100% is treated as 100%.",
                Pending,
                "Ana Ruiz",
            )
        },
        traziel_core::time::now_ms(),
    )?;
    tasks.create(
        &task(
            "Wait for the legal wording of the refund note",
            "Blocked until legal replies.",
            Blocked,
            "Sam Okoro",
        ),
        traziel_core::time::now_ms(),
    )?;
    tasks.create(
        &task("Fix a typo in the README", "", Done, "Bo Lind"),
        traziel_core::time::now_ms(),
    )?;
    tasks.create(
        &task(
            "Investigate why the exported CSV drops trailing zeros in the discount column when the locale uses a decimal comma and the report is generated by the nightly job",
            "A very long title, to see how a card holds it.",
            Pending,
            "",
        ),
        traziel_core::time::now_ms(),
    )?;
    // A local task that refers to a Jira issue: the board shows one card for it.
    let linked = tasks.create(
        &TaskInput {
            jira: Some("PRJ-2".into()),
            ..task(
                "Prepare the PRJ-2 login fix locally",
                "Local notes for the fix.",
                InReview,
                "Mara Voss",
            )
        },
        traziel_core::time::now_ms(),
    )?;
    if let Some(chat) = chat {
        tasks.link_session(&first, chat);
        tasks.link_session(&linked, chat);
    }
    Ok(tasks)
}

/// Seeds the workflow fixture. Call only with isolated development data.
pub fn seed(data_dir: &Path, db: &mut Store) -> Result<Seeded, String> {
    let root = root(data_dir);
    let mut created = Vec::new();

    if db.setting(workflow::store::GLOBAL_KEY)?.is_none() {
        let global = Global {
            shared: Shared {
                enabled: Setting::Value(true),
                ..Shared::default()
            },
        };
        workflow::store::save_global(db, &global)?;
        created.push("global workflow settings".into());
    }
    let global = workflow::store::global(db)?;
    let mut library = workflow::store::templates(db)?;
    if library.versions().is_empty() {
        library.save(
            "fixture:concise",
            "Concise",
            "# Request\n\n{{request}}\n\n## Plan\n\n{{will_do}}\n\n## Checks\n\n{{how_checked}}\n\n## Not included\n\n{{out_of_scope}}\n",
            now(),
        )?;
        workflow::store::save_templates(db, &library)?;
        created.push("a second contract template".into());
    }

    let mut sessions = db.sessions()?;
    for name in PROJECTS {
        let dir = root.join(name);
        for (path, contents) in FILES {
            if write_if_changed(&dir.join(path), contents)? {
                created.push(format!("{name}/{path}"));
            }
        }
        write_if_changed(
            &traziel_core::workflow::formal::rules_path(&dir),
            FORMAL_RULES,
        )?;
        write_if_changed(&dir.join("switches/README.md"), SWITCHES_README)?;
        let dir = dir.canonicalize().map_err(|e| e.to_string())?;
        let cwd = dir.to_string_lossy().to_string();

        if db.setting(&workflow::store::project_key(&dir))?.is_none() {
            workflow::store::save_project(db, &dir, &project_settings(name))?;
            created.push(format!("{name} project settings"));
        }
        let project = workflow::store::project(db, &dir)?;
        let config = Config::from_resolved(&settings::resolve_all(&global, Some(&project)));

        let run = format!("fixture-{name}");
        let started = Engine::open(&*db, config.clone(), &run)?
            .state()
            .phase
            .is_some();
        if !started {
            let request = Request::new(
                &cwd,
                "Make sure a discount can never push an order total below zero, and document the rule.",
                now(),
            );
            workflow::store::save_request(db, &request)?;
            let mut engine = Engine::start(&*db, config, &run, request.id(), &cwd, now())?;
            for spec in tickets() {
                engine.create_ticket(spec, now())?;
            }
            created.push(format!("{name} request and tickets"));
        }

        for (title, messages) in chats(name) {
            if sessions.iter().any(|s| s.cwd == cwd && s.title == title) {
                continue;
            }
            let session = db.create("claude", &cwd)?;
            db.title(session.id, &title)?;
            let mut transcript = Transcript::default();
            for (role, text) in messages {
                transcript.begin(role);
                transcript.append(&text);
            }
            db.write_rows(session.id, 0, &transcript.rows)?;
            created.push(format!("chat “{title}”"));
            sessions = db.sessions()?;
        }

        // The board: local tasks (one linked to the sample chat) and, for beta,
        // a Jira read from two hours ago so its offline state has data to show.
        if board::load_tasks(db, &dir)?.tasks.is_empty() {
            let chat = chats(name)
                .first()
                .and_then(|(title, _)| sessions.iter().find(|s| s.cwd == cwd && &s.title == title))
                .map(|s| s.id);
            board::save_tasks(db, &dir, &board_tasks(chat)?)?;
            created.push(format!("{name} board tasks"));
        }
        if name == "beta" {
            seed_contracts(db, &dir, &cwd, &mut created)?;
            sessions = db.sessions()?;
        }
        if name == "beta"
            && let Some(harness) = std::env::var("TRAZIEL_FIXTURE_DELEGATION")
                .ok()
                .filter(|h| !h.is_empty())
        {
            seed_delegation(db, &dir, &cwd, &harness, &mut created)?;
            sessions = db.sessions()?;
        }
        if name == "alpha" && std::env::var("TRAZIEL_FIXTURE_CHECKS").is_ok_and(|v| !v.is_empty()) {
            seed_checks(db, &dir, &cwd, &mut created)?;
            sessions = db.sessions()?;
        }
        if name == "alpha"
            && let Some(kind) = std::env::var("TRAZIEL_FIXTURE_REVIEW")
                .ok()
                .filter(|v| !v.is_empty())
        {
            seed_review(db, &dir, &cwd, kind == "formal", &mut created)?;
            sessions = db.sessions()?;
        }
        if name == "beta" && board::load_cache(db, &dir, JIRA_KEY)?.fetched_at.is_none() {
            let issues = simulated_jira()?.issues(JIRA_KEY)?;
            let two_hours = 2 * 60 * 60 * 1000;
            board::save_cache(
                db,
                &dir,
                &Cache {
                    project_key: JIRA_KEY.into(),
                    fetched_at: Some(traziel_core::time::now_ms().saturating_sub(two_hours)),
                    issues,
                    ..Cache::default()
                },
            )?;
            created.push("beta cached Jira read".into());
        }
    }
    if std::env::var("TRAZIEL_FIXTURE_VERIFY").is_ok_and(|v| !v.is_empty()) {
        seed_verify(db, &root, &mut created)?;
    }
    if let Some(harness) = std::env::var("TRAZIEL_FIXTURE_ESCALATED")
        .ok()
        .filter(|v| !v.is_empty())
    {
        seed_escalated(db, &root, &harness, &mut created)?;
    }
    if std::env::var("TRAZIEL_FIXTURE_STALE").is_ok_and(|v| !v.is_empty()) {
        seed_stale(db, &root, &mut created)?;
    }
    if let Some(on) = ux::switches() {
        ux::seed(db, &root, &on, &mut created)?;
    }
    Ok(Seeded { root, created })
}

/// One question and its answer as the chat's whole transcript.
fn write_reply(db: &mut Store, session: i64, ask: &str, reply: &str) -> Result<(), String> {
    let mut transcript = Transcript::default();
    transcript.begin("user");
    transcript.append(ask);
    transcript.begin("assistant");
    transcript.append(reply);
    db.write_rows(session, 0, &transcript.rows)
}

/// An approved, planned run whose ticket was implemented by a (fixture) chat
/// and handed in for checking: its checks are the project's test commands, so
/// the ticket's test grid can run them and the engine records the results.
/// Only with `TRAZIEL_FIXTURE_CHECKS=1`. No model is called.
fn seed_checks(
    db: &mut Store,
    dir: &Path,
    cwd: &str,
    created: &mut Vec<String>,
) -> Result<(), String> {
    use workflow::flow;
    let title = "Workflow \u{b7} alpha \u{b7} ready to check";
    if db
        .sessions()?
        .iter()
        .any(|s| s.cwd == cwd && s.title == title)
    {
        return Ok(());
    }
    let resolved = flow::resolved(db, dir)?;
    // Both chats already have their reply, so the app finds them finished and
    // never asks a model to start them (a chat without a reply would be asked).
    let finished_chat = |db: &mut Store, title: &str, ask: &str, reply: &str| {
        let session = db.create("claude", cwd)?;
        db.title(session.id, title)?;
        write_reply(db, session.id, ask, reply)?;
        Ok::<_, String>(session)
    };
    let reviewer = db.create("claude", cwd)?;
    db.title(reviewer.id, "Review \u{b7} ready to check")?;
    let worker = finished_chat(
        db,
        "Implement \u{b7} floor \u{b7} ready to check",
        "Fixture ticket: nothing to do.",
        "Done. Fixture reply: no model was called.",
    )?;
    let lead = db.create("claude", cwd)?;
    db.title(lead.id, title)?;
    let text = "Add a floor to the discount.";
    let mut transcript = Transcript::default();
    transcript.begin("user");
    transcript.append(text);
    db.write_rows(lead.id, 0, &transcript.rows)?;
    let at = now();
    let run = flow::start(db, lead.id, cwd, text, &resolved, at)?;
    let (contract, intent) = flow::propose(
        db,
        &resolved,
        &run,
        lead.id,
        &contract_draft(|j| j.into())?,
        at,
    )?;
    if let Some(intent) = intent {
        flow::chat_created(db, &resolved, &run, &intent, reviewer.id, at)?;
    }
    // The reviewer's chat holds the verdict the engine already has.
    let verdict = format!(
        "<{tag}>{{\"hash\":\"{}\",\"decision\":\"PASS\",\"report\":\"Every requirement has a check.\"}}</{tag}>",
        contract.hash(),
        tag = flow::REVIEW_TAG
    );
    write_reply(db, reviewer.id, "Review the contract.", &verdict)?;
    flow::review(
        db,
        &resolved,
        &run,
        reviewer.id,
        &flow::ReviewDraft {
            hash: contract.hash().into(),
            decision: workflow::contract::Decision::Pass,
            report: "Every requirement has a check.".into(),
            back_translations: Vec::new(),
        },
        at,
    )?;
    flow::approve(db, &resolved, &run, contract.hash(), flow::USER, at)?;
    let tag = flow::PLAN_TAG;
    let plan = r#"{"title":"Discount floor","summary":"Add the floor.","tasks":[
        {"id":"floor","title":"Add the discount floor","prompt":"Fixture ticket: nothing to do.","files":["src/discount.mjs"],"depends_on":[]}]}"#;
    let (plan, covers) = flow::parse_plan(&format!("<{tag}>{plan}</{tag}>"))?;
    let intents = flow::plan(db, &resolved, &run, &plan, &covers, at)?;
    let dispatch = intents
        .into_iter()
        .find(|i| matches!(i, workflow::engine::Intent::Dispatch { .. }))
        .ok_or("the fixture plan was not dispatched")?;
    flow::chat_created(db, &resolved, &run, &dispatch, worker.id, at)?;
    flow::worker_finished(
        db,
        &resolved,
        &run,
        "floor",
        true,
        "Fixture worker: done (no model was called).",
        at,
    )?;
    created.push(format!(
        "chat \u{201c}{title}\u{201d} (ticket floor waits for its checks)"
    ));
    Ok(())
}

/// A run with two tickets handed in, ready to be reviewed and closed, for the
/// review and delivery view. `floor` has a verdict for its current version but
/// its mandatory checks have not run (closing it fails for that); `cap` has
/// passing checks but its verdict is for an older version, because the file in
/// its scope changed after it (closing it fails for that). Nothing is
/// published and no model is called: every chat already has its reply.
///
/// Only with `TRAZIEL_FIXTURE_REVIEW=1`. With `TRAZIEL_FIXTURE_REVIEW=formal`
/// the contract also holds the invariant `I1`, which the project's formal rules
/// back: the examples can run, the proof tool is not installed.
pub(crate) fn seed_review(
    db: &mut Store,
    dir: &Path,
    cwd: &str,
    formal: bool,
    created: &mut Vec<String>,
) -> Result<String, String> {
    use workflow::engine::{Config, Engine, Intent};
    use workflow::flow;
    use workflow::ticket::Outcome;
    let label = if formal {
        "formal rules to review"
    } else {
        "ready to review"
    };
    let title = format!("Workflow \u{b7} alpha \u{b7} {label}");
    if db
        .sessions()?
        .iter()
        .any(|s| s.cwd == cwd && s.title == title)
    {
        return Ok(String::new());
    }
    let resolved = flow::resolved(db, dir)?;
    let project = Path::new(cwd);
    write_if_changed(&project.join("src/cap.mjs"), "export const cap = 100;\n")?;
    let finished_chat = |db: &mut Store, title: &str| {
        let session = db.create("claude", cwd)?;
        db.title(session.id, title)?;
        write_reply(
            db,
            session.id,
            "Fixture ticket: nothing to do.",
            "Done. Fixture reply: no model was called.",
        )?;
        Ok::<_, String>(session)
    };
    let reviewer = db.create("claude", cwd)?;
    db.title(reviewer.id, &format!("Review \u{b7} {label}"))?;
    let lead = db.create("claude", cwd)?;
    db.title(lead.id, &title)?;
    let text = "Add a floor and a cap to the discount.";
    let mut transcript = Transcript::default();
    transcript.begin("user");
    transcript.append(text);
    db.write_rows(lead.id, 0, &transcript.rows)?;
    let at = now();
    let run = flow::start(db, lead.id, cwd, text, &resolved, at)?;
    let draft = contract_draft(|j| {
        // The project's own check, so the requirement has something to run.
        let j = j.replace("cargo test csv", "node-unit");
        if !formal {
            return j;
        }
        j.replace(
            r#""spec":{"classification""#,
            r#""spec":{"invariants":[{"id":"I1","text":"A discount never makes the total negative or larger than it was","source":"user"}],"classification""#,
        )
        .replace(
            r#"{"id":"AC2","requirements":["R1"],"kind":"negative","given":"an empty report","when":"exported","then":"a header only"}"#,
            r#"{"id":"AC2","requirements":["R1"],"kind":"negative","given":"an empty report","when":"exported","then":"a header only"},{"id":"AC3","requirements":["I1"],"kind":"positive","given":"a total and a percent","when":"discounted","then":"a total between 0 and the original"},{"id":"AC4","requirements":["I1"],"kind":"negative","given":"a percent above 100","when":"discounted","then":"the total is not below 0"}"#,
        )
        .replace(
            r#"{"requirement":"R1","acceptance":["AC1","AC2"],"checks":["node-unit"]}"#,
            r#"{"requirement":"R1","acceptance":["AC1","AC2"],"checks":["node-unit"]},{"requirement":"I1","acceptance":["AC3","AC4"],"checks":["i1-examples"]}"#,
        )
    })?;
    let (contract, intent) = flow::propose(db, &resolved, &run, lead.id, &draft, at)?;
    if let Some(intent) = intent {
        flow::chat_created(db, &resolved, &run, &intent, reviewer.id, at)?;
    }
    let verdict = format!(
        "<{tag}>{{\"hash\":\"{}\",\"decision\":\"PASS\",\"report\":\"Every requirement has a check.\"}}</{tag}>",
        contract.hash(),
        tag = flow::REVIEW_TAG
    );
    write_reply(db, reviewer.id, "Review the contract.", &verdict)?;
    flow::review(
        db,
        &resolved,
        &run,
        reviewer.id,
        &flow::ReviewDraft {
            hash: contract.hash().into(),
            decision: workflow::contract::Decision::Pass,
            report: "Every requirement has a check.".into(),
            back_translations: Vec::new(),
        },
        at,
    )?;
    flow::approve(db, &resolved, &run, contract.hash(), flow::USER, at)?;
    let covers = if formal {
        r#"["R1","I1"]"#
    } else {
        r#"["R1"]"#
    };
    let tag = flow::PLAN_TAG;
    let plan = format!(
        r#"{{"title":"Discount floor and cap","summary":"Add both.","tasks":[
        {{"id":"floor","title":"Add the discount floor","prompt":"Fixture ticket: nothing to do.","files":["src/discount.mjs"],"depends_on":[],"requirements":{covers}}},
        {{"id":"cap","title":"Add the discount cap","prompt":"Fixture ticket: nothing to do.","files":["src/cap.mjs"],"depends_on":[],"requirements":{covers}}}]}}"#
    );
    let (plan, covers) = flow::parse_plan(&format!("<{tag}>{plan}</{tag}>"))?;
    let mut queue = flow::plan(db, &resolved, &run, &plan, &covers, at)?;
    // Each ticket goes to a chat that already has its reply, and is handed
    // in; the ticket that waited for it is dispatched next.
    while let Some(intent) = queue.pop() {
        if let Intent::Dispatch { ticket, .. } = &intent {
            let worker = finished_chat(db, &format!("Implement \u{b7} {ticket} \u{b7} {label}"))?;
            flow::chat_created(db, &resolved, &run, &intent, worker.id, at)?;
            // The chats the app would have made for the review and the plan.
            {
                let mut engine = Engine::open(&*db, Config::from_resolved(&resolved), &run)?;
                let pending = engine.state().pending_intents();
                for other in pending {
                    if !matches!(other, Intent::Dispatch { .. }) {
                        engine.complete_intent(&other.key(), Some("0"), at)?;
                    }
                }
            }
            let ticket = ticket.clone();
            queue.extend(flow::worker_finished(
                db,
                &resolved,
                &run,
                &ticket,
                true,
                "Fixture worker: done (no model was called).",
                at,
            )?);
        }
    }
    // A verifier who did not write the code passed both versions.
    let who = format!("review:{}", reviewer.id);
    for ticket in ["floor", "cap"] {
        workflow::delivery::verify_ticket(
            db,
            &resolved,
            &run,
            ticket,
            &who,
            true,
            "Fixture: looks right.",
            at,
        )?;
    }
    // The file in `cap`'s scope changes, the implementer hands in the new
    // version and its checks pass: the verifier's approval is for the old one.
    write_if_changed(&project.join("src/cap.mjs"), "export const cap = 90;\n")?;
    let mut engine = Engine::open(&*db, Config::from_resolved(&resolved), &run)?;
    let spec = engine
        .state()
        .ticket("cap")
        .ok_or("the fixture ticket cap is missing")?
        .spec
        .clone();
    let fingerprints = workflow::pipeline::fingerprint(project, &spec, &resolved.test_commands)?;
    engine.submit("cap", fingerprints, at)?;
    for check in spec.checks.iter().filter(|c| c.mandatory) {
        let stamp = engine.stamp("cap", at)?;
        engine.record_check(
            &stamp,
            &check.id,
            Outcome::Pass,
            None,
            Some("evidence/fixture.log"),
            Some("Fixture result."),
            at,
        )?;
    }
    // `floor`'s test commands read `src/` too, so its version changed with
    // that file: it is handed in again and the verifier passes the new one.
    // Its mandatory checks have not run on it, which is why it cannot close.
    let floor = engine
        .state()
        .ticket("floor")
        .ok_or("the fixture ticket floor is missing")?
        .spec
        .clone();
    let fresh = workflow::pipeline::fingerprint(project, &floor, &resolved.test_commands)?;
    engine.submit("floor", fresh, at)?;
    workflow::delivery::verify_ticket(
        db,
        &resolved,
        &run,
        "floor",
        &who,
        true,
        "Fixture: looks right.",
        at,
    )?;
    created.push(format!(
        "chat \u{201c}{title}\u{201d} (two tickets to review and close)"
    ));
    Ok(run)
}

/// An approved, planned run whose first ticket has not been handed to a chat
/// yet: opening its lead chat hands it over (the delegation the app shows).
/// Only with `TRAZIEL_FIXTURE_DELEGATION=<harness>`, because the chat that
/// receives the ticket is a real one: use an uninstalled harness id to see the
/// hand-over without any model being called.
fn seed_delegation(
    db: &mut Store,
    dir: &Path,
    cwd: &str,
    harness: &str,
    created: &mut Vec<String>,
) -> Result<(), String> {
    use workflow::flow;
    let title = "Workflow \u{b7} beta \u{b7} ready to delegate";
    if db
        .sessions()?
        .iter()
        .any(|s| s.cwd == cwd && s.title == title)
    {
        return Ok(());
    }
    let mut resolved = flow::resolved(db, dir)?;
    // The role that implements runs the harness asked for.
    if let Some((_, effective)) = resolved
        .roles
        .iter_mut()
        .find(|(role, _)| *role == settings::Role::Implement)
    {
        effective.value = Some(settings::RoleAssignment {
            harness: harness.into(),
            model: None,
        });
    }
    let reviewer = db.create("claude", cwd)?;
    db.title(reviewer.id, "Review \u{b7} ready to delegate")?;
    let lead = db.create("claude", cwd)?;
    db.title(lead.id, title)?;
    let text = "Add a floor to the discount, then document it.";
    let mut transcript = Transcript::default();
    transcript.begin("user");
    transcript.append(text);
    db.write_rows(lead.id, 0, &transcript.rows)?;
    let at = now();
    let run = flow::start(db, lead.id, cwd, text, &resolved, at)?;
    let (contract, intent) = flow::propose(
        db,
        &resolved,
        &run,
        lead.id,
        &contract_draft(|j| j.into())?,
        at,
    )?;
    if let Some(intent) = intent {
        flow::chat_created(db, &resolved, &run, &intent, reviewer.id, at)?;
    }
    flow::review(
        db,
        &resolved,
        &run,
        reviewer.id,
        &flow::ReviewDraft {
            hash: contract.hash().into(),
            decision: workflow::contract::Decision::Pass,
            report: "Every requirement has a check.".into(),
            back_translations: Vec::new(),
        },
        at,
    )?;
    flow::approve(db, &resolved, &run, contract.hash(), flow::USER, at)?;
    let tag = flow::PLAN_TAG;
    let plan = r#"{"title":"Discount floor","summary":"Add the floor, then document it.","tasks":[
        {"id":"floor","title":"Add the discount floor","prompt":"This is a hand-over demo. Reply with exactly: OK. Do not read, run or change anything.","files":["src/discount.mjs"],"depends_on":[]},
        {"id":"docs","title":"Document the floor","prompt":"Reply with exactly: OK. Change nothing.","files":["docs/guide.md"],"depends_on":["floor"]}]}"#;
    let (plan, covers) = flow::parse_plan(&format!("<{tag}>{plan}</{tag}>"))?;
    flow::plan(db, &resolved, &run, &plan, &covers, at)?;
    created.push(format!(
        "chat \u{201c}{title}\u{201d} (hands a ticket to {harness})"
    ));
    Ok(())
}

const VERIFY_CONTRACT: &str = r#"{"will_do":["Make the greeting say hello world"],"how_checked":["A shell check on src/greeting.txt"],"out_of_scope":["Any other file"],"requirements":[{"id":"R1","text":"src/greeting.txt contains exactly the line hello world","source":"user"}],"rules":[{"id":"RULE1","text":"Change only src/greeting.txt"}],"spec":{"classification":{"complexity":"low","risk":"low","profile":"SMALL","complexity_reason":"one line in one file","risk_reason":"nothing at risk"},"acceptance":[{"id":"AC1","requirements":["R1"],"kind":"positive","given":"the greeting says hello","when":"the ticket is done","then":"the file's only line is hello world"},{"id":"AC2","requirements":["R1"],"kind":"negative","given":"the ticket is done","when":"the other files are compared","then":"none of them changed"}],"traceability":[{"requirement":"R1","acceptance":["AC1","AC2"],"checks":["greeting"]}],"references":[{"kind":"glossary","path":"GLOSSARY.md"}]}}"#;

/// Only with `TRAZIEL_FIXTURE_VERIFY=1`. A tiny project of its own with an
/// approved contract and one pending ticket that is not delegated yet: the app
/// recovers it on start and its implementer, the verifier and the Librarian are
/// REAL chats on the effective roles (Claude Code by default). The check is a
/// one-line `grep`, the change is one line, and `GLOSSARY.md` is the document
/// the Librarian has to bring up to date.
fn seed_verify(db: &mut Store, root: &Path, created: &mut Vec<String>) -> Result<(), String> {
    use workflow::flow;
    let dir = root.join("verify");
    write_if_changed(&dir.join("src/greeting.txt"), "hello\n")?;
    write_if_changed(
        &dir.join("GLOSSARY.md"),
        "# Glossary\n\n- **greeting**: the line in [src/greeting.txt](src/greeting.txt) that users see. It says `hello`.\n",
    )?;
    let dir = dir.canonicalize().map_err(|e| e.to_string())?;
    let cwd = dir.to_string_lossy().to_string();
    if db.setting(&workflow::store::project_key(&dir))?.is_none() {
        workflow::store::save_project(
            db,
            &dir,
            &Project {
                paths: vec!["src".into()],
                test_commands: vec![TestCommand {
                    id: "greeting".into(),
                    command: "grep -qx 'hello world' src/greeting.txt".into(),
                    mandatory: true,
                    inputs: vec!["src".into()],
                }],
                ..Project::default()
            },
        )?;
    }
    let title = "Workflow \u{b7} verify \u{b7} greeting";
    if db
        .sessions()?
        .iter()
        .any(|s| s.cwd == cwd && s.title == title)
    {
        return Ok(());
    }
    let resolved = flow::resolved(db, &dir)?;
    let reviewer = db.create("claude", &cwd)?;
    db.title(reviewer.id, "Review \u{b7} greeting")?;
    let lead = db.create("claude", &cwd)?;
    db.title(lead.id, title)?;
    // The implementer, the verifier and the Librarian inherit the lead's
    // access: edits are accepted so a turn never waits for a click.
    db.save_agent_settings(
        lead.id,
        &traziel_core::agent::Settings {
            access: traziel_core::agent::AccessMode::AutoAcceptEdits,
            ..Default::default()
        },
    )?;
    let text = "Make src/greeting.txt say hello world.";
    let mut transcript = Transcript::default();
    transcript.begin("user");
    transcript.append(text);
    db.write_rows(lead.id, 0, &transcript.rows)?;
    let at = now();
    let run = flow::start(db, lead.id, &cwd, text, &resolved, at)?;
    let tag = flow::CONTRACT_TAG;
    let (contract, intent) = flow::propose(
        db,
        &resolved,
        &run,
        lead.id,
        &flow::parse_contract(&format!("<{tag}>{VERIFY_CONTRACT}</{tag}>"))?,
        at,
    )?;
    if let Some(intent) = intent {
        flow::chat_created(db, &resolved, &run, &intent, reviewer.id, at)?;
    }
    // The reviewer already answered: a chat with no reply would be asked
    // again when the app opens it, which calls a real model (the
    // implementer, the verifier and the Librarian are the real ones here).
    write_reply(
        db,
        reviewer.id,
        "Review the contract.",
        &format!(
            "<{tag}>{{\"hash\":\"{}\",\"decision\":\"PASS\",\"report\":\"Fixture reviewer: the requirement has a check. No model was called.\"}}</{tag}>",
            contract.hash(),
            tag = flow::REVIEW_TAG
        ),
    )?;
    flow::review(
        db,
        &resolved,
        &run,
        reviewer.id,
        &flow::ReviewDraft {
            hash: contract.hash().into(),
            decision: workflow::contract::Decision::Pass,
            report: "Fixture reviewer: the requirement has a check.".into(),
            back_translations: Vec::new(),
        },
        at,
    )?;
    flow::approve(db, &resolved, &run, contract.hash(), flow::USER, at)?;
    let tag = flow::PLAN_TAG;
    let plan = r#"{"title":"Greeting","summary":"One line.","tasks":[{"id":"greet","title":"Say hello world","prompt":"Change the only line of src/greeting.txt to: hello world\nChange nothing else. Reply in one short sentence.","files":["src/greeting.txt"],"depends_on":[],"requirements":["R1"]}]}"#;
    let (plan, covers) = flow::parse_plan(&format!("<{tag}>{plan}</{tag}>"))?;
    flow::plan(db, &resolved, &run, &plan, &covers, at)?;
    created.push(format!(
        "chat \u{201c}{title}\u{201d} (real implementer, verifier and Librarian)"
    ));
    Ok(())
}

/// A tiny project of its own with an approved contract and one planned ticket
/// (`greet`), for the fixtures that start from a run that already happened.
/// `harness` (when given) is the one every role of the project runs: with
/// `codex` and `TRAZIEL_CODEX_BINARY=/bin/false` nothing the app starts
/// again (a retry, a verifier) calls a model. The check is a `grep` on
/// `src/greeting.txt`, which says `hello`: it fails until the file says
/// `hello world`.
struct Greeting {
    dir: PathBuf,
    cwd: String,
    resolved: workflow::settings::Resolved,
    run: String,
    reviewer: i64,
    plan: Vec<workflow::engine::Intent>,
}

fn seed_greeting(
    db: &mut Store,
    root: &Path,
    name: &str,
    harness: Option<&str>,
) -> Result<Option<Greeting>, String> {
    use workflow::flow;
    let dir = root.join(name);
    std::fs::create_dir_all(dir.join("src")).map_err(|e| e.to_string())?;
    let dir = dir.canonicalize().map_err(|e| e.to_string())?;
    let cwd = dir.to_string_lossy().to_string();
    // The files are the starting point only: a later launch must not put
    // back what the user (or a test) changed in them.
    if db.setting(&workflow::store::project_key(&dir))?.is_none() {
        write_if_changed(&dir.join("src/greeting.txt"), "hello\n")?;
        write_if_changed(
            &dir.join("GLOSSARY.md"),
            "# Glossary\n\n- **greeting**: the line in [src/greeting.txt](src/greeting.txt) that users see.\n",
        )?;
        let mut shared = Shared::default();
        if let Some(harness) = harness {
            let assignment = Setting::Value(settings::RoleAssignment {
                harness: harness.into(),
                model: None,
            });
            shared.roles.implement = assignment.clone();
            shared.roles.review = assignment;
        }
        workflow::store::save_project(
            db,
            &dir,
            &Project {
                shared,
                paths: vec!["src".into()],
                test_commands: vec![TestCommand {
                    id: "greeting".into(),
                    command: "grep -qx 'hello world' src/greeting.txt".into(),
                    mandatory: true,
                    inputs: vec!["src".into()],
                }],
                ..Project::default()
            },
        )?;
    }
    let title = format!("Workflow \u{b7} {name} \u{b7} greeting");
    if db
        .sessions()?
        .iter()
        .any(|s| s.cwd == cwd && s.title == title)
    {
        return Ok(None);
    }
    let resolved = flow::resolved(db, &dir)?;
    let reviewer = db.create("claude", &cwd)?;
    db.title(reviewer.id, "Review \u{b7} greeting")?;
    let lead = db.create("claude", &cwd)?;
    db.title(lead.id, &title)?;
    let text = "Make src/greeting.txt say hello world.";
    let mut transcript = Transcript::default();
    transcript.begin("user");
    transcript.append(text);
    db.write_rows(lead.id, 0, &transcript.rows)?;
    let at = now();
    let run = flow::start(db, lead.id, &cwd, text, &resolved, at)?;
    let tag = flow::CONTRACT_TAG;
    let (contract, intent) = flow::propose(
        db,
        &resolved,
        &run,
        lead.id,
        &flow::parse_contract(&format!("<{tag}>{VERIFY_CONTRACT}</{tag}>"))?,
        at,
    )?;
    if let Some(intent) = intent {
        flow::chat_created(db, &resolved, &run, &intent, reviewer.id, at)?;
    }
    // The reviewer already answered: a chat with no reply would be asked
    // again when the app opens it, which calls a real model.
    write_reply(
        db,
        reviewer.id,
        "Review the contract.",
        &format!(
            "<{tag}>{{\"hash\":\"{}\",\"decision\":\"PASS\",\"report\":\"Fixture reviewer: the requirement has a check. No model was called.\"}}</{tag}>",
            contract.hash(),
            tag = flow::REVIEW_TAG
        ),
    )?;
    flow::review(
        db,
        &resolved,
        &run,
        reviewer.id,
        &flow::ReviewDraft {
            hash: contract.hash().into(),
            decision: workflow::contract::Decision::Pass,
            report: "Fixture reviewer: the requirement has a check.".into(),
            back_translations: Vec::new(),
        },
        at,
    )?;
    flow::approve(db, &resolved, &run, contract.hash(), flow::USER, at)?;
    let tag = flow::PLAN_TAG;
    let plan = r#"{"title":"Greeting","summary":"One line.","tasks":[{"id":"greet","title":"Say hello world","prompt":"Fixture ticket: nothing to do.","files":["src/greeting.txt"],"depends_on":[],"requirements":["R1"]}]}"#;
    let (plan, covers) = flow::parse_plan(&format!("<{tag}>{plan}</{tag}>"))?;
    let plan = flow::plan(db, &resolved, &run, &plan, &covers, at)?;
    Ok(Some(Greeting {
        dir,
        cwd,
        resolved,
        run,
        reviewer: reviewer.id,
        plan,
    }))
}

/// A finished implementer chat for ticket `greet`, handed to the engine.
fn greeting_attempt(
    db: &mut Store,
    g: &Greeting,
    intent: &workflow::engine::Intent,
    attempt: u32,
) -> Result<(), String> {
    use workflow::flow;
    let worker = db.create("claude", &g.cwd)?;
    db.title(
        worker.id,
        &format!("Implement \u{b7} greet \u{b7} attempt {attempt}"),
    )?;
    write_reply(
        db,
        worker.id,
        "Fixture ticket: nothing to do.",
        "Done. Fixture reply: no model was called.",
    )?;
    flow::chat_created(db, &g.resolved, &g.run, intent, worker.id, now())?;
    // The chats the app would have made for the review and the plan.
    let mut engine = Engine::open(&*db, Config::from_resolved(&g.resolved), &g.run)?;
    for other in engine.state().pending_intents() {
        if !matches!(other, workflow::engine::Intent::Dispatch { .. }) {
            engine.complete_intent(&other.key(), Some("0"), now())?;
        }
    }
    Ok(())
}

/// Only with `TRAZIEL_FIXTURE_ESCALATED=<harness>`. A run whose only ticket
/// failed its mandatory check on every attempt and was handed to the user
/// ("Needs you: retries exhausted"). The check passes once
/// `workflow-fixture/escalated/src/greeting.txt` says `hello world`, which
/// is what "Mark resolved and check" is for. Every role runs `<harness>`
/// (`1` keeps the defaults, a real Claude Code; `codex` with
/// `TRAZIEL_CODEX_BINARY=/bin/false` calls no model).
pub(crate) fn seed_escalated(
    db: &mut Store,
    root: &Path,
    harness: &str,
    created: &mut Vec<String>,
) -> Result<String, String> {
    use workflow::{engine::Intent, flow, pipeline, ticket::Outcome};
    let harness = (harness != "1").then_some(harness);
    let Some(g) = seed_greeting(db, root, "escalated", harness)? else {
        return Ok(String::new());
    };
    let mut queue = g.plan.clone();
    let mut attempt = 0;
    while let Some(intent) = queue.pop() {
        if !matches!(intent, Intent::Dispatch { .. }) {
            continue;
        }
        attempt += 1;
        greeting_attempt(db, &g, &intent, attempt)?;
        // Every attempt tries something else and still fails: attempts that
        // changed nothing and failed alike are stopped as a loop instead.
        write_if_changed(
            &g.dir.join("src/greeting.txt"),
            &format!("hello attempt {attempt}\n"),
        )?;
        flow::worker_finished(
            db,
            &g.resolved,
            &g.run,
            "greet",
            true,
            "Fixture worker: done (no model was called).",
            now(),
        )?;
        let mut engine = Engine::open(&*db, Config::from_resolved(&g.resolved), &g.run)?;
        let stamp = engine.stamp("greet", now())?;
        engine.record_check(
            &stamp,
            "greeting",
            Outcome::Fail,
            None,
            Some("evidence/greeting.log"),
            Some("src/greeting.txt has no line `hello world`"),
            now(),
        )?;
        if let pipeline::Settled::Retry { next, .. } =
            pipeline::settle(db, &g.resolved, &g.run, "greet", now())?
        {
            queue.extend(next);
        }
    }
    created.push(format!(
        "chat \u{201c}Workflow \u{b7} escalated \u{b7} greeting\u{201d} (ticket greet needs you after {attempt} attempts; {} edits src/greeting.txt)",
        g.dir.display()
    ));
    Ok(g.run)
}

/// Only with `TRAZIEL_FIXTURE_STALE=1`. A run whose only ticket was approved
/// by an independent verifier for one version and then changed: the new
/// version's check passes, the approval is for the older one, so neither the
/// ticket nor the run can be closed ("Approval is for an older version").
pub(crate) fn seed_stale(
    db: &mut Store,
    root: &Path,
    created: &mut Vec<String>,
) -> Result<String, String> {
    use workflow::{engine::Intent, flow, ticket::Outcome};
    let Some(g) = seed_greeting(db, root, "stale", Some("codex"))? else {
        return Ok(String::new());
    };
    let dispatch = g
        .plan
        .iter()
        .find(|i| matches!(i, Intent::Dispatch { .. }))
        .cloned()
        .ok_or("the fixture plan was not dispatched")?;
    greeting_attempt(db, &g, &dispatch, 1)?;
    write_if_changed(&g.dir.join("src/greeting.txt"), "hello world\n")?;
    flow::worker_finished(
        db,
        &g.resolved,
        &g.run,
        "greet",
        true,
        "Fixture worker: done (no model was called).",
        now(),
    )?;
    let pass = |db: &mut Store| -> Result<(), String> {
        let mut engine = Engine::open(&*db, Config::from_resolved(&g.resolved), &g.run)?;
        let stamp = engine.stamp("greet", now())?;
        engine
            .record_check(
                &stamp,
                "greeting",
                Outcome::Pass,
                None,
                Some("evidence/greeting.log"),
                Some("Fixture result."),
                now(),
            )
            .map(|_| ())
    };
    pass(db)?;
    let who = format!("review:{}", g.reviewer);
    workflow::delivery::verify_ticket(
        db,
        &g.resolved,
        &g.run,
        "greet",
        &who,
        true,
        "Fixture: looks right.",
        now(),
    )?;
    // The file changes after the approval; the new version is handed in and
    // its check passes, but the verifier's approval is for the old one.
    write_if_changed(&g.dir.join("src/greeting.txt"), "hello world\n\n")?;
    let mut engine = Engine::open(&*db, Config::from_resolved(&g.resolved), &g.run)?;
    let spec = engine
        .state()
        .ticket("greet")
        .ok_or("the fixture ticket greet is missing")?
        .spec
        .clone();
    let fresh = workflow::pipeline::fingerprint(&g.dir, &spec, &g.resolved.test_commands)?;
    engine.submit("greet", fresh, now())?;
    drop(engine);
    pass(db)?;
    created.push(
        "chat \u{201c}Workflow \u{b7} stale \u{b7} greeting\u{201d} (the approval is for an older version)"
            .into(),
    );
    Ok(g.run)
}

/// A contract draft from the fixture's JSON; `edit` changes the text first.
fn contract_draft(edit: impl Fn(&str) -> String) -> Result<workflow::flow::ContractDraft, String> {
    let tag = workflow::flow::CONTRACT_TAG;
    workflow::flow::parse_contract(&format!("<{tag}>{}</{tag}>", edit(CONTRACT.trim())))
}

/// Chats in beta that wait at the contract, one per state the approval card
/// shows: a first version, a version whose rules changed after the user had
/// approved the one before, and a version the user rejected with a reason.
/// Nothing here calls a model; the author and the reviewer are fixture chats.
fn seed_contracts(
    db: &mut Store,
    dir: &Path,
    cwd: &str,
    created: &mut Vec<String>,
) -> Result<(), String> {
    use workflow::contract::ApprovalRole;
    use workflow::flow;
    let resolved = flow::resolved(db, dir)?;
    let states: [(&str, &str); 3] = [
        (
            "contract awaiting approval",
            "Export the monthly report as CSV.",
        ),
        (
            "contract with changed rules",
            "Export the monthly report as CSV, in the project only.",
        ),
        (
            "contract rejected",
            "Export the monthly report as CSV and XLSX.",
        ),
    ];
    for (ix, (label, text)) in states.iter().enumerate() {
        let title = format!("Workflow · beta · {label}");
        if db
            .sessions()?
            .iter()
            .any(|s| s.cwd == cwd && s.title == title)
        {
            continue;
        }
        // One reviewer chat per run: a chat belongs to one action of one run.
        let reviewer = db.create("claude", cwd)?;
        db.title(reviewer.id, &format!("Review · {label}"))?;
        let reviewer = reviewer.id;
        let lead = db.create("claude", cwd)?;
        db.title(lead.id, &title)?;
        let mut transcript = Transcript::default();
        transcript.begin("user");
        transcript.append(text);
        db.write_rows(lead.id, 0, &transcript.rows)?;
        let at = now();
        let run = flow::start(db, lead.id, cwd, text, &resolved, at)?;
        let pass = |store: &Store, hash: &str| {
            flow::review(
                store,
                &resolved,
                &run,
                reviewer,
                &flow::ReviewDraft {
                    hash: hash.into(),
                    decision: workflow::contract::Decision::Pass,
                    report: "Every requirement has a check.".into(),
                    back_translations: Vec::new(),
                },
                at,
            )
        };
        let (first, intent) = flow::propose(
            db,
            &resolved,
            &run,
            lead.id,
            &contract_draft(|j| j.into())?,
            at,
        )?;
        if let Some(intent) = intent {
            flow::chat_created(db, &resolved, &run, &intent, reviewer, at)?;
        }
        pass(db, first.hash())?;
        match ix {
            1 => {
                // The user approved version 1; the rules then changed.
                workflow::store::record_approval(db, &first, ApprovalRole::User, flow::USER, at)?;
                let revised = contract_draft(|j| {
                    j.replace(
                        r#"{"id":"RULE1","text":"Never write outside the project"}"#,
                        r#"{"id":"RULE1","text":"Never write outside the project or its build directory"},{"id":"RULE2","text":"Keep the CSV header in English"}"#,
                    )
                })?;
                let (second, intent) = flow::propose(db, &resolved, &run, lead.id, &revised, at)?;
                if let Some(intent) = intent {
                    flow::chat_created(db, &resolved, &run, &intent, reviewer, at)?;
                }
                pass(db, second.hash())?;
            }
            2 => flow::decline(
                db,
                &resolved,
                &run,
                first.hash(),
                flow::USER,
                Some("XLSX is out of scope; keep this to CSV."),
                at,
            )?,
            _ => {}
        }
        created.push(format!("chat \u{201c}{title}\u{201d}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts(db: &Store) -> (usize, usize, usize) {
        let sessions = db.sessions().unwrap().len();
        let events: usize = PROJECTS
            .iter()
            .map(|p| {
                traziel_core::workflow::log::EventLog::load(db, &format!("fixture-{p}"))
                    .unwrap()
                    .len()
            })
            .sum();
        let runs = db.workflow_runs().unwrap().len();
        (sessions, events, runs)
    }

    #[test]
    fn the_escalated_fixture_hands_the_ticket_to_the_user_once_and_each_answer_resumes_it() {
        use traziel_core::workflow::{flow, pipeline, ticket::Decision, ticket::Status};
        let data = tempfile_dir();
        let mut db = Store::open_shared(&data.join("traziel.db")).unwrap();
        let root = root(&data);
        let mut created = Vec::new();
        let run = seed_escalated(&mut db, &root, "codex", &mut created).unwrap();
        assert!(!run.is_empty() && created.len() == 1);
        // Seeding again creates nothing.
        assert!(
            seed_escalated(&mut db, &root, "codex", &mut created)
                .unwrap()
                .is_empty()
        );
        let dir = root.join("escalated").canonicalize().unwrap();
        let resolved = flow::resolved(&db, &dir).unwrap();
        let engine = Engine::open(&db, Config::from_resolved(&resolved), &run).unwrap();
        let ticket = engine.state().ticket("greet").unwrap();
        assert_eq!(ticket.status, Status::Blocked);
        assert_eq!(ticket.attempts, 3, "{:?}", ticket.errors);
        let at = ticket.escalation.clone().expect("handed to the user").at;
        assert!(
            ticket
                .escalation
                .as_ref()
                .unwrap()
                .reason
                .contains("retries exhausted after 3 attempts")
        );
        drop(engine);
        // The user fixes the file; "resolved" hands that version in, once.
        std::fs::write(dir.join("src/greeting.txt"), "hello world\n").unwrap();
        let done =
            pipeline::resolve(&db, &resolved, &run, "greet", at, Decision::Verify, now()).unwrap();
        assert!(done.check && !done.repeated);
        assert!(
            pipeline::resolve(&db, &resolved, &run, "greet", at, Decision::Verify, now())
                .unwrap()
                .repeated
        );
        let snapshot = flow::snapshot(&db, &run).unwrap();
        assert_eq!(snapshot.tickets[0].column, "In review");
        assert_eq!(snapshot.tickets[0].delegation.escalation, None);
    }

    #[test]
    fn the_stale_fixture_cannot_close_the_ticket_or_the_run_and_says_why() {
        use traziel_core::workflow::{delivery, flow};
        let data = tempfile_dir();
        let mut db = Store::open_shared(&data.join("traziel.db")).unwrap();
        let root = root(&data);
        let run = seed_stale(&mut db, &root, &mut Vec::new()).unwrap();
        assert!(!run.is_empty());
        assert!(
            seed_stale(&mut db, &root, &mut Vec::new())
                .unwrap()
                .is_empty()
        );
        let dir = root.join("stale").canonicalize().unwrap();
        let resolved = flow::resolved(&db, &dir).unwrap();
        let none = Some(std::ffi::OsStr::new(""));
        let review = delivery::load_with(&db, &data, &run, none).unwrap();
        let change = &review.changes[0];
        assert_eq!(
            (change.column, change.verdict_pass, change.current),
            ("In review", Some(true), false)
        );
        assert!(
            change
                .close_blocker
                .as_deref()
                .is_some_and(|b| b.contains("older version"))
        );
        let err = delivery::close_ticket(&db, &resolved, &run, "greet", 1).unwrap_err();
        assert!(err.contains("older version"), "{err}");
        let err = delivery::close_with(&db, &resolved, &data, &run, none, 2).unwrap_err();
        assert!(err.contains("older version"), "{err}");
    }

    #[test]
    fn the_review_fixture_fails_both_closes_for_their_reasons_and_shows_the_missing_tool() {
        use traziel_core::workflow::{delivery, flow};
        let data = tempfile_dir();
        let mut db = Store::open_shared(&data.join("traziel.db")).unwrap();
        seed(&data, &mut db).unwrap();
        let alpha = root(&data).join("alpha").canonicalize().unwrap();
        let cwd = alpha.to_string_lossy().to_string();
        let resolved = flow::resolved(&db, &alpha).unwrap();
        let mut created = Vec::new();

        let run = seed_review(&mut db, &alpha, &cwd, false, &mut created).unwrap();
        assert!(!run.is_empty());
        assert!(
            seed_review(&mut db, &alpha, &cwd, false, &mut created)
                .unwrap()
                .is_empty()
        );
        let none = Some(std::ffi::OsStr::new(""));
        let review = delivery::load_with(&db, &data, &run, none).unwrap();
        assert_eq!(review.changes.len(), 2);
        let err = delivery::close_ticket(&db, &resolved, &run, "floor", 1).unwrap_err();
        assert!(err.contains("still pending"), "{err}");
        let err = delivery::close_ticket(&db, &resolved, &run, "cap", 1).unwrap_err();
        assert!(err.contains("older version"), "{err}");
        assert!(delivery::close_with(&db, &resolved, &data, &run, none, 2).is_err());
        assert!(review.formal.is_empty());

        let run = seed_review(&mut db, &alpha, &cwd, true, &mut created).unwrap();
        let review = delivery::load_with(&db, &data, &run, none).unwrap();
        let proof = review.formal.iter().find(|f| f.rule == "i1-proof").unwrap();
        assert_eq!(proof.result(), "Not verified");
    }

    #[test]
    fn seeding_twice_creates_everything_once() {
        let data = tempfile_dir();
        let mut db = Store::open_shared(&data.join("traziel.db")).unwrap();
        let first = seed(&data, &mut db).unwrap();
        assert!(!first.created.is_empty());
        let after_first = counts(&db);
        assert_eq!(
            after_first.0, 9,
            "two alpha/beta chats, the beta overrides chat and, for beta, three contract chats with a reviewer each"
        );
        assert_eq!(after_first.2, 5);

        // The user flips the switch and changes a setting between launches.
        let alpha = root(&data).join("alpha");
        std::fs::write(alpha.join("switches/fail"), "").unwrap();
        let mut project = workflow::store::project(&db, &alpha).unwrap();
        project.shared.retries = Setting::Value(3);
        workflow::store::save_project(&db, &alpha, &project).unwrap();

        let second = seed(&data, &mut db).unwrap();
        assert!(second.created.is_empty(), "{:?}", second.created);
        assert_eq!(counts(&db), after_first);
        assert!(alpha.join("switches/fail").exists());
        assert_eq!(
            workflow::store::project(&db, &alpha)
                .unwrap()
                .shared
                .retries,
            Setting::Value(3)
        );

        // Beta overrides; alpha inherits from the global settings.
        let global = workflow::store::global(&db).unwrap();
        let beta = workflow::store::project(&db, &root(&data).join("beta")).unwrap();
        let resolved = settings::resolve_all(&global, Some(&beta));
        assert!(resolved.is_enabled());
        assert_eq!(resolved.retries.value, Some(1));
        assert_eq!(resolved.retries.origin, settings::Origin::Project);
        assert_eq!(resolved.enabled.origin, settings::Origin::Global);
        assert_eq!(
            traziel_core::workflow::formal::load_rules(&alpha)
                .unwrap()
                .len(),
            2
        );
        let _ = std::fs::remove_dir_all(&data);
    }

    /// Opening a chat that has no answer asks the model again: the fixture's
    /// reviewer chat has one, as the other fixtures' have.
    #[test]
    fn the_verify_fixture_leaves_no_chat_without_a_reply_for_the_reviewer() {
        let data = tempfile_dir();
        let mut db = Store::open_shared(&data.join("traziel.db")).unwrap();
        let root = root(&data);
        seed_verify(&mut db, &root, &mut Vec::new()).unwrap();
        let reviewer = db
            .sessions()
            .unwrap()
            .into_iter()
            .find(|s| s.title.starts_with("Review"))
            .expect("the contract reviewer's chat");
        let rows = db.load(reviewer.id).unwrap().rows;
        assert!(
            rows.iter()
                .any(|r| r.role == "assistant" && r.text.contains("PASS")),
            "{rows:?}"
        );
        let _ = std::fs::remove_dir_all(&data);
    }

    fn tempfile_dir() -> PathBuf {
        // Tests run side by side: the time alone gives two of them one folder.
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "traziel-workflow-fixture-{}-{}-{}",
            std::process::id(),
            now(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    #[test]
    fn the_ux_fixture_puts_every_state_the_strip_tells_apart_in_one_run() {
        use traziel_core::workflow::{attention::Kind, delivery, flow, work::Work};
        let data = tempfile_dir();
        let mut db = Store::open_shared(&data.join("traziel.db")).unwrap();
        let root = root(&data);
        let all: Vec<String> = [
            "other-version",
            "interrupted",
            "environment",
            "scope",
            "resume",
            "metrics",
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
        let run = ux::seed(&mut db, &root, &all, &mut Vec::new()).unwrap();
        assert!(!run.is_empty());
        assert!(
            ux::seed(&mut db, &root, &all, &mut Vec::new())
                .unwrap()
                .is_empty()
        );
        let snapshot = flow::snapshot(&db, &run).unwrap();
        let work = |id: &str| snapshot.tickets.iter().find(|t| t.id == id).unwrap().work;
        assert_eq!(work("parser"), Work::Verified);
        assert_eq!(work("floor"), Work::HandedIn);
        assert_eq!(work("cap"), Work::InReview);
        assert_eq!(work("round"), Work::OtherVersion);
        assert_eq!(
            work("tax"),
            Work::NeedsYou,
            "an environment block is handed to the user"
        );
        let kinds: Vec<(&str, Kind)> = snapshot
            .attention
            .iter()
            .map(|i| (i.ticket.as_str(), i.kind))
            .collect();
        for expected in [
            ("tax", Kind::Environment),
            ("round", Kind::OtherVersion),
            ("export", Kind::CheckBlocked),
            ("ui", Kind::OutOfScope),
        ] {
            assert!(kinds.contains(&expected), "{expected:?} in {kinds:?}");
        }
        assert_eq!(
            kinds[0],
            ("tax", Kind::Environment),
            "the one that holds back another comes first"
        );
        let review = delivery::load_with(&db, &data, &run, Some(std::ffi::OsStr::new(""))).unwrap();
        let m = review.metrics.expect("metrics");
        assert_eq!((m.verified, m.abandoned), (1, 0));
        let parser = m.tickets.iter().find(|t| t.ticket == "parser").unwrap();
        assert_eq!(parser.turns, Some(3));
        assert!(
            parser.tokens.is_some() && parser.tokens_partial,
            "{parser:?}"
        );
        assert_eq!(parser.cost.usd, None);
        let cap = m.tickets.iter().find(|t| t.ticket == "cap").unwrap();
        assert_eq!(
            (cap.turns, cap.tokens),
            (None, None),
            "no receipts, not measured"
        );
        // What changed is told once; what waits and what comes next stay.
        let dir = root.join("ux").canonicalize().unwrap();
        let first = traziel_core::workflow::resume::since_last_seen(&db, &dir)
            .unwrap()
            .expect("a resume");
        assert!(!first.changed.is_empty() && !first.details().is_empty());
        let second = traziel_core::workflow::resume::since_last_seen(&db, &dir)
            .unwrap()
            .expect("decisions still wait");
        assert!(second.changed.is_empty(), "{second:?}");
        assert!(
            second.decisions.iter().any(|d| d.contains("tax")),
            "{second:?}"
        );
    }
}
