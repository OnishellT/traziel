//! `TRAZIEL_FIXTURE_UX=<switches>`: a run whose tickets are in the states the
//! orchestrator strip, the test grid and the review tell apart, for looking at
//! them in a real window. No model is called: every chat already has its
//! reply and every state comes from the engine's own events.
//!
//! Switches (comma separated; `1` or `all` turn every one on):
//! `other-version` (a result for an earlier version of a ticket),
//! `interrupted` (a check run stopped at its time limit after one pass),
//! `environment` (a missing tool, which also holds a ticket back),
//! `scope` (an edit outside a ticket's scope), `resume` (the project was not
//! seen since, so the strip shows its resume line once) and `metrics` (chats
//! with partial usage records). Without a switch its tickets are not seeded.
use super::{VERIFY_CONTRACT, now, write_if_changed, write_reply};
use std::collections::HashMap;
use std::path::Path;
use traziel_core::store::Store;
use traziel_core::transcript::Transcript;
use traziel_core::workflow::{
    self,
    checks::{Case, CaseState, CheckRun, Format, HistoryEntry, ProcessEnd, Registry, Scope},
    engine::{Config, Engine, Intent},
    settings::{Project, Shared, TestCommand},
    ticket::Outcome,
};

pub(super) fn switches() -> Option<Vec<String>> {
    let raw = std::env::var("TRAZIEL_FIXTURE_UX").ok()?;
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let all = [
        "other-version",
        "interrupted",
        "environment",
        "scope",
        "resume",
        "metrics",
    ];
    Some(if raw == "1" || raw == "all" {
        all.iter().map(|s| (*s).to_owned()).collect()
    } else {
        raw.split(',').map(|s| s.trim().to_owned()).collect()
    })
}

const TICKETS: [(&str, &str); 8] = [
    ("parser", "Parse the discount rule"),
    ("floor", "Add the discount floor"),
    ("cap", "Add the discount cap"),
    ("round", "Round totals to cents"),
    ("export", "Export the report as CSV"),
    ("tax", "Compute tax with the node helper"),
    ("ui", "Show the discount in the summary"),
    ("docs", "Document the discount rule"),
];

pub(super) fn seed(
    db: &mut Store,
    root: &Path,
    on: &[String],
    created: &mut Vec<String>,
) -> Result<String, String> {
    use workflow::{delivery, flow};
    let has = |name: &str| on.iter().any(|s| s == name);
    let dir = root.join("ux");
    std::fs::create_dir_all(dir.join("src")).map_err(|e| e.to_string())?;
    let dir = dir.canonicalize().map_err(|e| e.to_string())?;
    let cwd = dir.to_string_lossy().to_string();
    let title = "Workflow \u{b7} ux \u{b7} discount";
    if db
        .sessions()?
        .iter()
        .any(|s| s.cwd == cwd && s.title == title)
    {
        return Ok(String::new());
    }
    for (id, _) in TICKETS {
        write_if_changed(&dir.join(format!("src/{id}.txt")), &format!("{id} v1\n"))?;
    }
    write_if_changed(&dir.join("docs/readme.md"), "# ux\n")?;
    workflow::store::save_project(
        db,
        &dir,
        &Project {
            shared: Shared::default(),
            paths: vec!["src".into()],
            test_commands: vec![TestCommand {
                id: "unit".into(),
                command: "echo ok".into(),
                mandatory: true,
                inputs: vec!["src".into()],
            }],
            ..Project::default()
        },
    )?;
    let resolved = flow::resolved(db, &dir)?;
    let reviewer = db.create("claude", &cwd)?;
    db.title(reviewer.id, "Review \u{b7} ux")?;
    let lead = db.create("claude", &cwd)?;
    db.title(lead.id, title)?;
    let text = "Add a discount floor and cap, round totals and export the report.";
    let mut transcript = Transcript::default();
    transcript.begin("user");
    transcript.append(text);
    db.write_rows(lead.id, 0, &transcript.rows)?;
    // A clock that moves, so durations and waits are not all zero.
    let base = now().saturating_sub(40 * 60);
    let clock = std::cell::Cell::new(base);
    let at = |secs: u64| -> u64 {
        clock.set(clock.get() + secs);
        clock.get()
    };
    let start = at(0);
    let run = flow::start(db, lead.id, &cwd, text, &resolved, start)?;
    let tag = flow::CONTRACT_TAG;
    let (contract, intent) = flow::propose(
        db,
        &resolved,
        &run,
        lead.id,
        &flow::parse_contract(&format!(
            "<{tag}>{}</{tag}>",
            VERIFY_CONTRACT.replace(r#""checks":["greeting"]"#, r#""checks":["unit"]"#)
        ))?,
        at(30),
    )?;
    if let Some(intent) = intent {
        flow::chat_created(db, &resolved, &run, &intent, reviewer.id, at(1))?;
    }
    write_reply(
        db,
        reviewer.id,
        "Review the contract.",
        &format!(
            "<{tag}>{{\"hash\":\"{}\",\"decision\":\"PASS\",\"report\":\"Fixture reviewer: every requirement has a check.\"}}</{tag}>",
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
            report: "Fixture reviewer: every requirement has a check.".into(),
            back_translations: Vec::new(),
        },
        at(60),
    )?;
    flow::approve(db, &resolved, &run, contract.hash(), flow::USER, at(60))?;

    let wanted: Vec<(&str, &str)> = TICKETS
        .iter()
        .copied()
        .filter(|(id, _)| match *id {
            "round" => has("other-version"),
            "export" => has("interrupted"),
            "tax" => has("environment"),
            "ui" => has("scope"),
            "docs" => has("environment"),
            _ => true,
        })
        .collect();
    let tasks: Vec<String> = wanted
        .iter()
        .map(|(id, title)| {
            let deps = if *id == "docs" {
                r#"["tax"]"#
            } else {
                "[]"
            };
            format!(
                r#"{{"id":"{id}","title":"{title}","prompt":"Fixture ticket: nothing to do.","files":["src/{id}.txt"],"depends_on":{deps},"requirements":["R1"]}}"#
            )
        })
        .collect();
    let tag = flow::PLAN_TAG;
    let plan = format!(
        r#"{{"title":"Discount","summary":"Several parts.","tasks":[{}]}}"#,
        tasks.join(",")
    );
    let (plan, covers) = flow::parse_plan(&format!("<{tag}>{plan}</{tag}>"))?;
    let mut queue = flow::plan(db, &resolved, &run, &plan, &covers, at(10))?;
    let mut chats: HashMap<String, i64> = HashMap::new();
    while let Some(intent) = queue.pop() {
        let Intent::Dispatch { ticket, .. } = &intent else {
            continue;
        };
        let worker = db.create("claude", &cwd)?;
        db.title(worker.id, &format!("Implement \u{b7} {ticket} \u{b7} ux"))?;
        write_reply(
            db,
            worker.id,
            "Fixture ticket: nothing to do.",
            "Done. Fixture reply: no model was called.",
        )?;
        chats.insert(ticket.clone(), worker.id);
        flow::chat_created(db, &resolved, &run, &intent, worker.id, at(5))?;
        {
            let mut engine = Engine::open(&*db, Config::from_resolved(&resolved), &run)?;
            for other in engine.state().pending_intents() {
                if !matches!(other, Intent::Dispatch { .. }) {
                    engine.complete_intent(&other.key(), Some("0"), at(0))?;
                }
            }
        }
        let ticket = ticket.clone();
        let touched: Vec<String> = if ticket == "ui" && has("scope") {
            vec!["docs/readme.md".into()]
        } else {
            Vec::new()
        };
        queue.extend(
            flow::worker_finished_touching(
                db,
                &resolved,
                &run,
                &ticket,
                true,
                "Fixture worker: done (no model was called).",
                &touched,
                at(180),
            )?
            .intents,
        );
    }

    let who = format!("review:{}", reviewer.id);
    let mut engine = Engine::open(&*db, Config::from_resolved(&resolved), &run)?;
    let pass = |engine: &mut Engine<_>, id: &str, secs: u64| -> Result<(), String> {
        let stamp = engine.stamp(id, at(secs))?;
        engine.record_check(
            &stamp,
            "unit",
            Outcome::Pass,
            None,
            Some("evidence/unit.log"),
            Some("ok"),
            at(secs),
        )?;
        Ok(())
    };
    // parser: verified by someone who did not write it.
    pass(&mut engine, "parser", 20)?;
    drop(engine);
    delivery::verify_ticket(
        db,
        &resolved,
        &run,
        "parser",
        &who,
        true,
        "Fixture: looks right.",
        at(30),
    )?;
    delivery::close_ticket(db, &resolved, &run, "parser", at(10))?;
    let mut engine = Engine::open(&*db, Config::from_resolved(&resolved), &run)?;
    // cap: its checks passed, the reviewer has not answered yet.
    pass(&mut engine, "cap", 40)?;
    // floor stays as handed in: its checks are pending.
    if has("other-version") {
        // The checks ran on the first version; the agent then changed the file
        // and handed the new one in.
        pass(&mut engine, "round", 50)?;
        write_if_changed(&dir.join("src/round.txt"), "round v2\n")?;
        let spec = engine
            .state()
            .ticket("round")
            .ok_or("round is missing")?
            .spec
            .clone();
        let fresh = workflow::pipeline::fingerprint(&dir, &spec, &resolved.test_commands)?;
        engine.submit("round", fresh, at(60))?;
    }
    if has("interrupted") {
        let stamp = engine.stamp("export", at(70))?;
        engine.record_check(
            &stamp,
            "unit",
            Outcome::Blocked,
            None,
            Some("evidence/unit-export.log"),
            Some("unit: stopped at the time limit"),
            at(70),
        )?;
        write_interrupted(&dir, &run, db)?;
    }
    if has("environment") {
        engine.environment_blocked("tax", "node is not installed", at(80))?;
    }
    drop(engine);
    if has("metrics") {
        receipts(db, &chats)?;
    }
    if !has("resume") {
        // Already looked at: no resume line.
        let last = flow::snapshot(db, &run)?.seq;
        workflow::store::save_seen(db, &dir, last)?;
    }
    created.push(format!(
        "chat \u{201c}{title}\u{201d} (switches: {})",
        on.join(", ")
    ));
    Ok(run)
}

/// `checks.json` of the run: the last run of `unit` for export was stopped at
/// its time limit after one test had passed.
fn write_interrupted(dir: &Path, run: &str, db: &Store) -> Result<(), String> {
    let data = db
        .data_dir()
        .ok_or("the fixture store has no data directory")?;
    let log = data
        .join("workflow")
        .join(run)
        .join("evidence/unit-export.log");
    write_if_changed(
        &log,
        "running 2 tests\ntest parser ... ok\ntest export ... \n(stopped at the time limit)\n",
    )?;
    let case = |name: &str, state| Case {
        name: name.into(),
        group: false,
        label: name.into(),
        state,
        reused: false,
        duration_ms: Some(40),
        failure: None,
        evidence: Some(log.clone()),
    };
    let finished = now();
    let run_record = CheckRun {
        check: "unit".into(),
        ticket: "export".into(),
        reused_from: None,
        command: "echo ok".into(),
        executed: "echo ok".into(),
        cwd: dir.to_path_buf(),
        mandatory: true,
        fingerprint: String::new(),
        format: Format::Libtest,
        attempt: 1,
        scope: Scope::All,
        state: CaseState::Blocked,
        reused: false,
        ended: ProcessEnd::TimedOut,
        exit_code: None,
        incomplete: None,
        started_at: finished.saturating_sub(60),
        finished_at: finished,
        duration_ms: 60_000,
        cases: vec![
            case("parser", CaseState::Pass),
            case("export", CaseState::Blocked),
        ],
        evidence: log.clone(),
        note: None,
    };
    let registry = Registry {
        history: vec![HistoryEntry {
            check: "unit".into(),
            ticket: "export".into(),
            attempt: 1,
            scope: Scope::All,
            state: CaseState::Blocked,
            reused: false,
            ended: ProcessEnd::TimedOut,
            incomplete: None,
            evidence: log,
            at: finished,
            failed: vec!["export".into()],
            passed: 1,
            total: 2,
        }],
        // Kept for export only: the other tickets that name `unit` never ran it.
        checks: [(workflow::checks::key("export", "unit"), run_record)]
            .into_iter()
            .collect(),
    };
    let path = workflow::checks::registry_path(data, run);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(
        path,
        serde_json::to_vec_pretty(&registry).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}

/// What the stored turn receipts say for the chats: the parser's chat has
/// tokens for two of its three turns, floor's for all of its two, and the
/// other chats have no receipts, so the review shows "not measured".
fn receipts(db: &Store, chats: &HashMap<String, i64>) -> Result<(), String> {
    use traziel_core::agent::{Settings, TurnInfo, TurnMetrics};
    let turn = |tokens: Option<(u64, u64, u64)>, secs: u64| TurnInfo {
        provider: "claude".into(),
        model: "Sonnet".into(),
        duration_ms: secs * 1000,
        duration_known: true,
        metrics: tokens.map(|(input, output, cache)| TurnMetrics {
            input_tokens: input,
            output_tokens: output,
            cache_read_tokens: cache,
            ..TurnMetrics::default()
        }),
        ..TurnInfo::default()
    };
    let set = |ticket: &str, turns: Vec<TurnInfo>| -> Result<(), String> {
        let Some(&id) = chats.get(ticket) else {
            return Ok(());
        };
        let settings = Settings {
            turns: turns
                .into_iter()
                .enumerate()
                .map(|(i, t)| (i + 1, t))
                .collect(),
            ..Settings::default()
        };
        db.save_agent_settings(id, &settings)
    };
    set(
        "parser",
        vec![
            turn(Some((12_400, 900, 31_000)), 45),
            turn(Some((8_100, 600, 52_000)), 38),
            turn(None, 20),
        ],
    )?;
    set(
        "floor",
        vec![
            turn(Some((9_700, 700, 20_000)), 52),
            turn(Some((4_300, 300, 40_000)), 31),
        ],
    )?;
    Ok(())
}
