//! The first real run of the workflow, kept as a test: a cinema prototype in
//! a folder of its own, in a project that had no commands configured. Four
//! tickets were verified with no check at all, the chat announced the end,
//! and the delivery said 0 of 9 requirements covered with nobody told why.
use super::audit;
use super::commands;
use super::delivery;
use super::engine::{Engine, Intent, State};
use super::flow::{self, *};
use super::log::EventLog;
use super::pipeline::{self, Settled};
use super::settings::{Global, Resolved, Setting};
use super::standing::{Act, Stage};
use super::ticket::{Outcome, Status};
use super::{proof, store};
use crate::store::Store;
use std::path::Path;

const TRACE: [(&str, &[&str], &[&str]); 9] = [
    ("R1", &["AC1"], &["npm --prefix prototypes/cine run build", "npm --prefix prototypes/cine run test:e2e: recorrido de cartelera a ficha"]),
    ("R2", &["AC2", "AC4"], &["npm --prefix prototypes/cine run test:e2e: reserva completa y butaca ocupada"]),
    ("R3", &["AC3", "AC8"], &["npm --prefix prototypes/cine test: guardado, separación por función y datos dañados", "npm --prefix prototypes/cine run test:e2e: recarga tras reservar"]),
    ("R4", &["AC11", "AC12"], &["Comparar antes y después, excluyendo prototypes/cine: git status --porcelain", "Leer git show HEAD:vitest.config.ts y confirmar que su include no abarca prototypes/cine"]),
    ("R5", &["AC2", "AC6", "AC7"], &["npm --prefix prototypes/cine test: total, código único, límite de 8", "npm --prefix prototypes/cine run test:e2e: avisos y resumen"]),
    ("R6", &["AC4", "AC5"], &["npm --prefix prototypes/cine test: rechazo de butaca ya reservada", "npm --prefix prototypes/cine run test:e2e: dos pestañas"]),
    ("R7", &["AC9"], &["npm --prefix prototypes/cine run test:e2e: flujo completo a 375 px y 1280 px"]),
    ("R8", &["AC10"], &["npm --prefix prototypes/cine run test:e2e: flujo solo con teclado"]),
    ("R9", &["AC13"], &["Copiar prototypes/cine sin node_modules ni dist a una carpeta temporal y ejecutar los pasos del README"]),
];
const PLAN: &str = r#"{"title":"Cine","summary":"S","tasks":[
 {"id":"task-1","title":"Base","prompt":"P","files":["prototypes/cine"],"requirements":["R3","R4","R5","R6"]},
 {"id":"task-2","title":"Pantallas","prompt":"P","files":["prototypes/cine"],"depends_on":["task-1"],"requirements":["R1","R2","R5","R6","R7","R8"]},
 {"id":"task-3","title":"Pruebas","prompt":"P","files":["prototypes/cine"],"depends_on":["task-2"],"requirements":["R1","R2","R3","R5","R6","R7","R8","R9"]},
 {"id":"task-4","title":"Cierre","prompt":"P","files":["prototypes/cine"],"depends_on":["task-3"],"requirements":["R1","R2","R3","R4","R5","R6","R7","R8","R9"]}]}"#;

fn contract() -> String {
    let requirements: Vec<_> = TRACE
        .iter()
        .map(|(id, _, _)| serde_json::json!({"id": id, "text": format!("Requirement {id}"), "source": "user"}))
        .collect();
    let acceptance: Vec<_> = (1..=13)
        .map(|n| {
            let id = format!("AC{n}");
            let of: Vec<_> = TRACE.iter().filter(|t| t.1.contains(&id.as_str())).map(|t| t.0).collect();
            let kind = if n % 2 == 0 { "negative" } else { "positive" };
            serde_json::json!({"id": id, "requirements": of, "kind": kind, "given": "a", "when": "b", "then": "c"})
        })
        .collect();
    let trace: Vec<_> = TRACE
        .iter()
        .map(|(id, acs, checks)| serde_json::json!({"requirement": id, "acceptance": acs, "checks": checks}))
        .collect();
    let body = serde_json::json!({
        "will_do": ["A cinema prototype"], "how_checked": ["Unit and browser tests"], "out_of_scope": ["Payment"],
        "requirements": requirements,
        "spec": {
            "classification": {"complexity": "medium", "risk": "low", "profile": "MEDIUM", "complexity_reason": "several parts", "risk_reason": "simulated"},
            "acceptance": acceptance, "traceability": trace
        }
    });
    format!("<{CONTRACT_TAG}>{body}</{CONTRACT_TAG}>")
}

struct Cinema {
    dir: tempfile::TempDir,
    store: Store,
    resolved: Resolved,
    run: String,
}
impl Cinema {
    fn state(&self) -> State {
        State::replay(&self.run, &EventLog::load(&self.store, &self.run).unwrap())
    }
    fn engine(&self) -> Engine<&Store> {
        flow::open(&self.store, &self.resolved, &self.run).unwrap()
    }
    fn project(&self) -> std::path::PathBuf {
        self.dir.path().join("project")
    }
    fn write(&self, name: &str, text: &str) {
        let path = self.project().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    fn reload(&mut self) {
        self.resolved = flow::resolved(&self.store, &self.project()).unwrap();
    }
    fn standing(&self) -> super::standing::Standing {
        flow::snapshot(&self.store, &self.run).unwrap().standing
    }
    fn pass(&self, ticket: &str, check: &str, outcome: Outcome, at: u64) {
        let mut e = self.engine();
        let stamp = e.stamp(ticket, at).unwrap();
        e.record_check(&stamp, check, outcome, None, Some("log"), None, at)
            .unwrap();
    }
    fn verdict(&self, intent: &Intent, session: i64, at: u64) -> Judged {
        let Intent::Verify {
            ticket,
            fingerprint,
            ..
        } = intent
        else {
            panic!("{intent:?}")
        };
        chat_created(&self.store, &self.resolved, &self.run, intent, session, at).unwrap();
        let draft = VerdictDraft {
            ticket: ticket.clone(),
            fingerprint: fingerprint.clone(),
            pass: true,
            report: "ok".into(),
            findings: vec![],
            resolved: vec![],
            criteria: vec![],
        };
        record_verdict(
            &self.store,
            &self.resolved,
            &self.run,
            session,
            &draft,
            at + 1,
        )
        .unwrap()
    }
    fn criteria(&self, not: &[(&str, Outcome)]) -> Vec<audit::CriterionDraft> {
        self.state()
            .criteria_unproven()
            .into_iter()
            .map(|id| audit::CriterionDraft {
                outcome: not
                    .iter()
                    .find(|(n, _)| *n == id)
                    .map_or(Outcome::Pass, |n| n.1),
                id,
                evidence: "looked at it".into(),
            })
            .collect()
    }
    fn audit(
        &self,
        intent: &Intent,
        session: i64,
        not: &[(&str, Outcome)],
        at: u64,
    ) -> audit::Audited {
        let Intent::Audit { fingerprint, .. } = intent else {
            panic!("{intent:?}")
        };
        chat_created(&self.store, &self.resolved, &self.run, intent, session, at).unwrap();
        let draft = audit::AuditDraft {
            fingerprint: fingerprint.clone(),
            pass: true,
            report: "They work together".into(),
            criteria: self.criteria(not),
            findings: vec![],
        };
        audit::record(
            &self.store,
            &self.resolved,
            &self.run,
            session,
            &draft,
            at + 1,
        )
        .unwrap()
    }
}

/// The run as it was approved, planned and dispatched.
fn planned() -> Cinema {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    std::fs::create_dir_all(dir.path().join("project")).unwrap();
    let store = Store::open(&dir.path().join("data/t.db")).unwrap();
    let mut global = Global::default();
    global.shared.enabled = Setting::Value(true);
    store::save_global(&store, &global).unwrap();
    let project = dir.path().join("project");
    let resolved = flow::resolved(&store, &project).unwrap();
    let run = start(
        &store,
        1,
        project.to_str().unwrap(),
        "A cinema",
        &resolved,
        1,
    )
    .unwrap();
    let draft = parse_contract(&contract()).unwrap();
    let (approved, _) = propose(&store, &resolved, &run, 1, &draft, 5).unwrap();
    let pass = ReviewDraft {
        hash: approved.hash().into(),
        decision: super::contract::Decision::Pass,
        report: "ok".into(),
        back_translations: vec![],
    };
    review(&store, &resolved, &run, 2, &pass, 8).unwrap();
    approve(&store, &resolved, &run, approved.hash(), USER, 12).unwrap();
    let (parsed, covers) = parse_plan(&format!("<{PLAN_TAG}>{PLAN}</{PLAN_TAG}>")).unwrap();
    plan(&store, &resolved, &run, &parsed, &covers, 30).unwrap();
    let mut e = flow::open(&store, &resolved, &run).unwrap();
    for intent in e.state().pending_intents() {
        if !matches!(intent, Intent::Dispatch { .. }) {
            e.complete_intent(&intent.key(), Some("2"), 31).unwrap();
        }
    }
    drop(e);
    Cinema {
        dir,
        store,
        resolved,
        run,
    }
}

/// As the version of that day left it: every ticket verified with no check.
fn cinema() -> Cinema {
    let c = planned();
    c.write("prototypes/cine/package.json", r#"{"scripts":{"build":"vite build","test":"vitest run","test:e2e":"playwright test","dev":"vite"}}"#);
    c.write("prototypes/cine/package-lock.json", "{}");
    c.write("prototypes/cine/src/app.ts", "app");
    let mut e = c.engine();
    for id in ["task-1", "task-2", "task-3", "task-4"] {
        e.plan_checks(id, vec![], 40).unwrap();
    }
    for (n, id) in ["task-1", "task-2", "task-3", "task-4"]
        .into_iter()
        .enumerate()
    {
        let at = 50 + n as u64 * 10;
        e.schedule(at).unwrap();
        e.complete_intent(
            &format!("dispatch:{id}:1"),
            Some(&format!("{}", 10 + n)),
            at,
        )
        .unwrap();
        let spec = e.state().ticket(id).unwrap().spec.clone();
        let version = pipeline::fingerprint(&c.project(), &spec, &[]).unwrap();
        e.submit(id, version, at + 1).unwrap();
        let current = e.state().ticket(id).unwrap().fingerprint().unwrap();
        e.record_verdict(
            id,
            &format!("verify:{}", 20 + n),
            true,
            &current,
            "ok",
            at + 2,
        )
        .unwrap();
        e.close_ticket(id, at + 3).unwrap();
    }
    drop(e);
    c
}

const IDS: [&str; 3] = [
    "prototypes-cine-build",
    "prototypes-cine-test",
    "prototypes-cine-test-e2e",
];

fn allow_all(c: &mut Cinema, at: u64) -> Vec<pipeline::Rerun> {
    let commands: Vec<_> = commands::missing(&c.state(), &c.resolved.test_commands)
        .into_iter()
        .map(|m| (m.check, m.proposal.expect("the project offers it").command))
        .collect();
    let reruns = commands::allow(&c.store, &c.run, &commands, at).unwrap();
    c.reload();
    reruns
}

#[test]
fn four_verified_tickets_without_checks_are_a_pending_delivery_with_its_reasons() {
    let c = cinema();
    let s = c.standing();
    assert_eq!(s.stage, Stage::Delivery);
    assert_eq!(s.line(), "Delivery pending · 3 blockers");
    assert_eq!(s.detail, "4/4 tickets verified");
    assert_eq!(s.act(), Some(Act::SetUpChecks));
    let titles: Vec<_> = s.blocks.iter().map(|b| b.title.as_str()).collect();
    assert!(titles[0].contains("without a check"), "{titles:?}");
    assert_eq!(
        titles[1..],
        ["Final review pending", "Documents not reconciled"]
    );
    // The chat is told the same thing.
    let told = super::standing::context(&c.state(), &s);
    assert!(
        told.contains("Delivery pending · 3 blockers") && told.contains("4/4"),
        "{told}"
    );
    // Nothing starts on its own, and nothing is proven by the green tickets.
    assert_eq!(
        advance(&c.store, &c.resolved, &c.run, 100).unwrap(),
        Due::default()
    );
    let review = delivery::load_with(&c.store, &c.dir.path().join("data"), &c.run, None).unwrap();
    assert_eq!(
        (review.counts.satisfied, review.counts.requirements),
        (0, 9)
    );
    assert_eq!(review.standing, s);
}

#[test]
fn allowing_the_projects_own_commands_reopens_only_what_they_decide_and_ends_in_a_report() {
    let mut c = cinema();
    let missing = commands::missing(&c.state(), &[]);
    let ids: Vec<_> = missing.iter().map(|m| m.check.as_str()).collect();
    assert_eq!(ids.len(), 3, "{ids:?}");
    assert!(IDS.iter().all(|id| ids.contains(id)), "{ids:?}");
    // What the contract says after the command is never part of it.
    for m in &missing {
        let p = m.proposal.as_ref().unwrap();
        assert!(
            !p.command.contains("reserva") && p.command.contains("prototypes/cine"),
            "{p:?}"
        );
    }

    let reruns = allow_all(&mut c, 200);
    let again: Vec<_> = reruns.iter().map(|r| r.ticket.as_str()).collect();
    assert_eq!(again, ["task-4"]);
    let status = |id: &str| c.state().ticket(id).unwrap().status;
    assert_eq!(status("task-1"), Status::Done);
    assert_eq!(status("task-4"), Status::InReview);
    // Allowing the same commands again changes nothing.
    assert!(commands::allow(
        &c.store,
        &c.run,
        &[(
            IDS[1].into(),
            c.resolved
                .test_commands
                .iter()
                .find(|t| t.id == IDS[1])
                .unwrap()
                .command
                .clone()
        )],
        201
    )
    .unwrap()
    .is_empty());

    for id in IDS {
        c.pass("task-4", id, Outcome::Pass, 210);
    }
    let Settled::Verify(intent) =
        pipeline::settle(&c.store, &c.resolved, &c.run, "task-4", 211).unwrap()
    else {
        panic!("the verifier is next")
    };
    let judged = c.verdict(intent.as_ref().unwrap(), 40, 212);
    assert_eq!(judged.pass, Some(true));
    // The final review comes before the Librarian, once.
    let [audit @ Intent::Audit { .. }] = judged.intents.as_slice() else {
        panic!("{:?}", judged.intents)
    };
    assert!(advance(&c.store, &c.resolved, &c.run, 220)
        .unwrap()
        .intents
        .is_empty());
    let text = audit::prompt(&c.store, &c.run, &c.state().integration_fingerprint()).unwrap();
    assert!(
        text.contains("AC11")
            && text.contains("AC13")
            && text.contains("prototypes-cine-test-e2e on task-4: Pass")
            || text.contains("PASS"),
        "{text}"
    );

    // AC11 cannot be told: it waits for the user, and is not dropped.
    let done = c.audit(audit, 41, &[("AC11", Outcome::Blocked)], 230);
    assert_eq!(
        (done.pass, done.unsure.as_slice()),
        (Some(true), &["AC11".to_string()][..])
    );
    let due = advance(&c.store, &c.resolved, &c.run, 240).unwrap();
    assert!(
        matches!(due.intents.as_slice(), [Intent::Reconcile { .. }]) && !due.closed,
        "{due:?}"
    );
    let docs = DocsDraft {
        reconciled: true,
        files: vec![],
        report: "none".into(),
    };
    chat_created(&c.store, &c.resolved, &c.run, &due.intents[0], 42, 241).unwrap();
    record_docs(&c.store, &c.resolved, &c.run, 42, &docs, 242).unwrap();
    let due = advance(&c.store, &c.resolved, &c.run, 243).unwrap();
    assert!(!due.closed);
    assert_eq!(c.standing().act(), Some(Act::Decide), "{:?}", c.standing());
    assert_eq!(c.standing().blocks.len(), 1);

    assert!(
        delivery::decide_criterion(&c.store, &c.resolved, &c.run, "AC11", true, " ", 250).is_err()
    );
    delivery::decide_criterion(
        &c.store,
        &c.resolved,
        &c.run,
        "AC11",
        true,
        "Those files are another session's",
        251,
    )
    .unwrap();
    let due = advance(&c.store, &c.resolved, &c.run, 252).unwrap();
    let review = delivery::load(&c.store, &c.dir.path().join("data"), &c.run).unwrap();
    assert!(due.closed, "{due:?} {:?}", review.blockers);
    assert_eq!(c.standing().stage, Stage::Accepted);
    let report = delivery::report_text(&c.store, &c.dir.path().join("data"), &c.run).unwrap();
    assert!(report.contains("9 of 9 satisfied"), "{report}");
    // Asked again after a restart: no second report, no second chat.
    let before = c.state().last_seq;
    assert_eq!(
        advance(&c.store, &c.resolved, &c.run, 260).unwrap(),
        Due::default()
    );
    assert_eq!(c.state().last_seq, before);
}

#[test]
fn a_failed_check_or_a_later_edit_never_ends_in_an_accepted_run() {
    let mut c = cinema();
    allow_all(&mut c, 200);
    c.pass("task-4", IDS[0], Outcome::Pass, 210);
    c.pass("task-4", IDS[1], Outcome::Pass, 210);
    c.pass("task-4", IDS[2], Outcome::Fail, 210);
    assert!(!matches!(
        pipeline::settle(&c.store, &c.resolved, &c.run, "task-4", 211).unwrap(),
        Settled::Verify(_)
    ));
    assert!(!advance(&c.store, &c.resolved, &c.run, 212).unwrap().closed);
    assert_ne!(c.standing().stage, Stage::Accepted);
    // Passing the rest never hides it.
    assert!(
        c.state()
            .requirement_coverage()
            .iter()
            .filter(|r| r.problem().is_none())
            .count()
            == 0
    );
}

#[test]
fn a_change_after_the_final_review_asks_for_it_again() {
    let mut c = cinema();
    allow_all(&mut c, 200);
    for id in IDS {
        c.pass("task-4", id, Outcome::Pass, 210);
    }
    let Settled::Verify(intent) =
        pipeline::settle(&c.store, &c.resolved, &c.run, "task-4", 211).unwrap()
    else {
        panic!()
    };
    let judged = c.verdict(intent.as_ref().unwrap(), 40, 212);
    c.audit(&judged.intents[0], 41, &[], 230);
    assert!(!c.state().integration_missing());
    c.write("prototypes/cine/src/app.ts", "edited afterwards");
    let redo: Vec<_> = pipeline::rescan(&c.store, &c.resolved, &c.run, 300)
        .unwrap()
        .into_iter()
        .map(|r| r.ticket)
        .collect();
    assert!(redo.contains(&"task-4".to_string()), "{redo:?}");
    assert!(!advance(&c.store, &c.resolved, &c.run, 301).unwrap().closed);
    assert_eq!(c.standing().stage, Stage::Working);
}

#[test]
fn a_final_review_that_finds_a_fault_sends_its_ticket_back() {
    let mut c = cinema();
    allow_all(&mut c, 200);
    for id in IDS {
        c.pass("task-4", id, Outcome::Pass, 210);
    }
    let Settled::Verify(intent) =
        pipeline::settle(&c.store, &c.resolved, &c.run, "task-4", 211).unwrap()
    else {
        panic!()
    };
    let judged = c.verdict(intent.as_ref().unwrap(), 40, 212);
    let Intent::Audit { fingerprint, .. } = &judged.intents[0] else {
        panic!()
    };
    chat_created(&c.store, &c.resolved, &c.run, &judged.intents[0], 41, 220).unwrap();
    let mut draft = audit::AuditDraft {
        fingerprint: fingerprint.clone(),
        pass: false,
        report: "The seat map breaks".into(),
        criteria: c.criteria(&[]),
        findings: vec![(
            Some("task-4".into()),
            FindingDraft {
                text: "seat map".into(),
                blocking: true,
            },
        )],
    };
    // Another version, or a criterion left out, is not a review of this one.
    draft.fingerprint = "old".into();
    assert!(audit::record(&c.store, &c.resolved, &c.run, 41, &draft, 221).is_err());
    draft.fingerprint = fingerprint.clone();
    let left_out = draft.criteria.pop().unwrap();
    assert!(
        audit::record(&c.store, &c.resolved, &c.run, 41, &draft, 221)
            .unwrap_err()
            .contains(&left_out.id)
    );
    draft.criteria.push(left_out);
    let out = audit::record(&c.store, &c.resolved, &c.run, 41, &draft, 222).unwrap();
    assert_eq!(
        (out.pass, out.sent_back.as_slice()),
        (Some(false), &["task-4".to_string()][..])
    );
    assert_ne!(c.state().ticket("task-4").unwrap().status, Status::Done);
    assert_eq!(c.state().ticket("task-3").unwrap().status, Status::Done);
    // The same reply read twice records nothing more.
    let seq = c.state().last_seq;
    assert_eq!(
        audit::record(&c.store, &c.resolved, &c.run, 41, &draft, 223).unwrap(),
        audit::Audited::default()
    );
    assert_eq!(c.state().last_seq, seq);
}

#[test]
fn a_new_project_gets_its_checks_when_its_base_exists_and_asks_only_then() {
    let mut c = planned();
    // Planned with nothing there: the checks are known, their commands not.
    let last = c.state().ticket("task-4").unwrap().spec.checks.clone();
    assert_eq!(last.len(), 3, "{last:?}");
    assert!(c.state().ticket("task-1").unwrap().spec.checks.is_empty());
    let missing = commands::missing(&c.state(), &[]);
    assert!(missing.iter().all(|m| m.proposal.is_none()), "{missing:?}");
    // Building the base waits for nobody.
    assert!(c.standing().blocks.is_empty(), "{:?}", c.standing());

    c.write(
        "prototypes/cine/package.json",
        r#"{"scripts":{"build":"vite build","test":"vitest run","test:e2e":"playwright test"}}"#,
    );
    for (n, id) in ["task-1", "task-2", "task-3"].into_iter().enumerate() {
        let at = 50 + n as u64 * 10;
        let mut e = c.engine();
        e.schedule(at).unwrap();
        e.complete_intent(
            &format!("dispatch:{id}:1"),
            Some(&format!("{}", 10 + n)),
            at,
        )
        .unwrap();
        drop(e);
        c.write(&format!("prototypes/cine/src/{id}.ts"), id);
        worker_finished(&c.store, &c.resolved, &c.run, id, true, "done", at + 1).unwrap();
        let Settled::Verify(intent) =
            pipeline::settle(&c.store, &c.resolved, &c.run, id, at + 2).unwrap()
        else {
            panic!("{id}")
        };
        c.verdict(intent.as_ref().unwrap(), 20 + n as i64, at + 3);
        assert!(
            pipeline::rescan(&c.store, &c.resolved, &c.run, at + 5)
                .unwrap()
                .is_empty(),
            "{id}"
        );
    }
    c.engine()
        .complete_intent("dispatch:task-4:1", Some("13"), 90)
        .unwrap();
    worker_finished(&c.store, &c.resolved, &c.run, "task-4", true, "done", 91).unwrap();
    // It waits for the user instead of spending the ticket's attempts.
    let Settled::NeedsCommand(ids) =
        pipeline::settle(&c.store, &c.resolved, &c.run, "task-4", 92).unwrap()
    else {
        panic!()
    };
    assert_eq!(ids.len(), 3);
    assert_eq!(c.state().ticket("task-4").unwrap().attempts, 1);
    assert_eq!(c.standing().act(), Some(Act::SetUpChecks));
    let reruns = allow_all(&mut c, 100);
    assert_eq!(
        reruns.iter().map(|r| r.ticket.as_str()).collect::<Vec<_>>(),
        ["task-4"]
    );
    for id in IDS {
        c.pass("task-4", id, Outcome::Pass, 110);
    }
    assert!(matches!(
        pipeline::settle(&c.store, &c.resolved, &c.run, "task-4", 111).unwrap(),
        Settled::Verify(_)
    ));
}

#[test]
fn words_of_the_contract_are_never_commands() {
    let hostile = "npm --prefix prototypes/cine test; rm -rf ~: guardado";
    let c = planned();
    c.write(
        "prototypes/cine/package.json",
        r#"{"scripts":{"test":"vitest run"}}"#,
    );
    let found = proof::detect(&c.project(), &["prototypes/cine".into()], &[hostile.into()]);
    assert!(found.iter().all(|f| !f.command.contains("rm")), "{found:?}");
    assert!(commands::allow(&c.store, &c.run, &[("x".into(), "a\nb".into())], 1).is_err());
}

/// The original run itself, when its copy is on this machine:
/// `TRAZIEL_CINEMA_DB=<copy of the source database>`.
#[test]
fn the_original_run_reads_as_a_pending_delivery() {
    let Some(db) = std::env::var_os("TRAZIEL_CINEMA_DB") else {
        return;
    };
    let store = Store::open_shared(Path::new(&db)).unwrap();
    let run = "01cedcc2-470d-4a3f-994e-2634ad4b07a4";
    let s = flow::snapshot(&store, run).unwrap().standing;
    assert_eq!(
        (s.line().as_str(), s.detail.as_str()),
        ("Delivery pending · 3 blockers", "4/4 tickets verified"),
        "{s:#?}"
    );
}
