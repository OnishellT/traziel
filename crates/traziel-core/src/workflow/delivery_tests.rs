//! Steps 12 to 14 at engine level: requirement coverage, findings, the
//! Librarian's reconciliation, the re-lint of documents and the back-translation.
use super::contract::{ApprovalLog, ApprovalRole, BackTranslation, Body, Contract, Decision};
use super::contract::{Request, Requirement};
use super::docs;
use super::engine::{Config, CoverState, Engine, Impact, DOC_LINKS, DOC_LINT};
use super::engine_tests::{engine_with, fp, implement, pass_all, spec};
use super::flow;
use super::formal::Level as Assurance;
use super::log::MemoryLog;
use super::phase::Phase;
use super::spec::{self, Level, Profile};
use super::spec_tests::clean_spec;
use super::template;
use super::ticket::{CheckSpec, Outcome, TicketSpec};

fn small(config: Config) -> Engine<MemoryLog> {
    engine_with(
        MemoryLog::default(),
        config,
        &[spec("a", "src/a", &[])],
        Profile::Small,
        Level::Low,
    )
}

/// One ticket handed in, verified and closed: the run waits only for the
/// documentation step.
fn closed(config: Config) -> Engine<MemoryLog> {
    let mut e = small(config);
    implement(&mut e, "a", "s1", "v1");
    pass_all(&mut e, "a", "review:s3");
    e.close_ticket("a", 40).unwrap();
    e
}

fn walk_to_relint(e: &mut Engine<MemoryLog>) {
    e.advance(Phase::Checks, 41).unwrap();
    e.advance(Phase::Verification, 42).unwrap();
    e.advance(Phase::Documentation, 43).unwrap();
    e.advance(Phase::Relint, 44).unwrap();
}

#[test]
fn a_requirement_is_covered_only_by_a_passing_check_of_the_current_version() {
    let mut e = small(Config::default());
    implement(&mut e, "a", "s1", "v1");
    let cover = &e.state().requirement_coverage()[0];
    assert_eq!(cover.requirement, "R1");
    assert_eq!(cover.state, CoverState::Pending);
    assert!(cover.problem().unwrap().contains("no result yet from unit"));

    e.record_check(
        &e.stamp("a", 23).unwrap(),
        "unit",
        Outcome::Fail,
        None,
        None,
        Some("boom"),
        23,
    )
    .unwrap();
    let cover = &e.state().requirement_coverage()[0];
    assert_eq!(cover.state, CoverState::Failed);
    assert!(cover.problem().unwrap().contains("unit FAIL on a"));

    e.record_check(
        &e.stamp("a", 24).unwrap(),
        "unit",
        Outcome::Pass,
        None,
        Some("ev.log"),
        None,
        24,
    )
    .unwrap();
    let cover = &e.state().requirement_coverage()[0];
    assert_eq!(cover.state, CoverState::Passed);
    assert_eq!(cover.problem(), None);
    assert_eq!(cover.acceptance, vec!["AC1", "AC2"]);

    // A new version of the ticket: the earlier pass is not a pass of this one.
    e.submit("a", fp("v2"), 30).unwrap();
    assert_eq!(
        e.state().requirement_coverage()[0].state,
        CoverState::Pending
    );
}

#[test]
fn acceptance_lists_every_reason_at_once_and_clears_when_each_is_met() {
    let mut e = small(Config::default());
    implement(&mut e, "a", "s1", "v1");
    let problems = e.acceptance_problems();
    for needle in [
        "Tickets not done: a (In review)",
        "Requirements not covered yet: R1",
        "Docs are not reconciled",
    ] {
        assert!(
            problems.iter().any(|p| p.contains(needle)),
            "{needle}: {problems:?}"
        );
    }
    let err = e.acceptance_gate().unwrap_err();
    assert!(
        err.contains("R1") && err.contains("Docs are not reconciled"),
        "{err}"
    );

    pass_all(&mut e, "a", "review:s3");
    e.close_ticket("a", 40).unwrap();
    let problems = e.acceptance_problems();
    assert_eq!(
        problems.len(),
        1,
        "only the documents are left: {problems:?}"
    );
}

#[test]
fn the_close_names_a_pending_mandatory_check_and_a_stale_approval() {
    // A mandatory check without a result, with a verdict on the current version.
    let mut e = small(Config::default());
    implement(&mut e, "a", "s1", "v1");
    let current = e.state().ticket("a").unwrap().fingerprint().unwrap();
    e.record_verdict("a", "review:s3", true, &current, "ok", 24)
        .unwrap();
    let problems = e.acceptance_problems();
    assert!(
        problems
            .iter()
            .any(|p| p.contains("mandatory check unit is still pending")),
        "{problems:?}"
    );
    assert!(e.acceptance_gate().unwrap_err().contains("still pending"));

    // Everything passed, then the ticket changed: the approval is for the old one.
    let mut e = small(Config::default());
    implement(&mut e, "a", "s1", "v1");
    pass_all(&mut e, "a", "review:s3");
    e.submit("a", fp("v2"), 30).unwrap();
    let problems = e.acceptance_problems();
    assert!(
        problems
            .iter()
            .any(|p| p.contains("is for an older version")),
        "{problems:?}"
    );
    assert!(e.acceptance_gate().unwrap_err().contains("older version"));
}

fn high_risk_ticket(evidence: Option<&str>) -> Engine<MemoryLog> {
    let ticket = TicketSpec {
        requirements: vec!["R1".into(), "S1".into()],
        checks: vec![
            CheckSpec {
                id: "unit".into(),
                mandatory: true,
            },
            CheckSpec {
                id: "security-review".into(),
                mandatory: true,
            },
        ],
        ..spec("a", "src/a", &[])
    };
    let mut e = engine_with(
        MemoryLog::default(),
        Config {
            docs_required: false,
            // The review is attested by a person: only `unit` is run by command.
            automatic: Some(["unit".to_string()].into()),
            ..Config::default()
        },
        &[ticket],
        Profile::Large,
        Level::High,
    );
    implement(&mut e, "a", "s1", "v1");
    e.record_check(
        &e.stamp("a", 23).unwrap(),
        "unit",
        Outcome::Pass,
        None,
        Some("unit.log"),
        None,
        23,
    )
    .unwrap();
    e.record_check(
        &e.stamp("a", 24).unwrap(),
        "security-review",
        Outcome::Pass,
        None,
        evidence,
        None,
        24,
    )
    .unwrap();
    let current = e.state().ticket("a").unwrap().fingerprint().unwrap();
    e.record_verdict("a", "review:s2", true, &current, "ok", 25)
        .unwrap();
    e.close_ticket("a", 26).unwrap();
    let fp = e.state().integration_fingerprint();
    e.record_system_integration("review:s3", true, &fp, "", 27)
        .unwrap();
    e
}

#[test]
fn security_requirements_need_evidence_not_only_a_pass() {
    let e = high_risk_ticket(None);
    let err = e.acceptance_gate().unwrap_err();
    assert!(err.contains("evidence is missing for S1"), "{err}");
    assert!(!err.contains("R1"), "R1 does have its evidence: {err}");

    let e = high_risk_ticket(Some("security.log"));
    assert_eq!(e.acceptance_problems(), Vec::<String>::new());
}

#[test]
fn a_blocking_finding_stops_acceptance_until_someone_else_resolves_it() {
    let mut e = closed(Config {
        docs_required: false,
        ..Config::default()
    });
    assert!(e.acceptance_gate().is_ok());
    assert!(e.raise_finding(None, "", true, "review:s3", 50).is_err());
    let id = e
        .raise_finding(Some("a"), "Quotes are not escaped", true, "review:s3", 50)
        .unwrap();
    let err = e.acceptance_gate().unwrap_err();
    assert!(
        err.contains("Blocking findings are still open") && err.contains("Quotes"),
        "{err}"
    );

    // The implementer of the ticket cannot dismiss a finding about it.
    let own = e.resolve_finding(&id, "implement:s1", 51).unwrap_err();
    assert!(own.contains("implemented ticket a"), "{own}");
    e.resolve_finding(&id, "user:me", 52).unwrap();
    assert!(e.resolve_finding(&id, "user:me", 53).is_err(), "twice");
    assert!(e.acceptance_gate().is_ok());

    // A note never blocks.
    e.raise_finding(None, "Consider renaming", false, "review:s3", 54)
        .unwrap();
    assert!(e.acceptance_gate().is_ok());
}

#[test]
fn only_someone_who_did_not_implement_can_reconcile_the_docs_and_relint_follows() {
    let mut e = small(Config::default());
    implement(&mut e, "a", "s1", "v1");
    let early = e
        .record_docs_reconciled("librarian:s9", &[], "fp", 30)
        .unwrap_err();
    assert!(early.contains("still open: a"), "{early}");
    pass_all(&mut e, "a", "review:s3");
    e.close_ticket("a", 40).unwrap();

    for bad in ["implement:s1", "librarian:s1", "no-colon", ""] {
        assert!(
            e.record_docs_reconciled(bad, &[], "fp", 41).is_err(),
            "{bad:?}"
        );
    }
    assert!(e.state().docs.is_none());
    assert!(e
        .advance(Phase::Checks, 41)
        .and_then(|_| e.advance(Phase::Verification, 42))
        .and_then(|_| e.advance(Phase::Documentation, 43))
        .and_then(|_| e.advance(Phase::Relint, 44))
        .unwrap_err()
        .contains("Re-lint follows"));

    e.record_docs_reconciled("librarian:s9", &["docs/a.md".into()], "fp1", 45)
        .unwrap();
    e.advance(Phase::Relint, 46).unwrap();
    let problems = e.acceptance_problems();
    assert!(
        problems.iter().any(|p| p.contains("Spec lint has not run")),
        "{problems:?}"
    );

    e.record_doc_check(DOC_LINT, Outcome::Pass, None, "spec lint clean", 47)
        .unwrap();
    e.record_doc_check(
        DOC_LINKS,
        Outcome::Fail,
        None,
        "docs/a.md:3 b.md (not found)",
        48,
    )
    .unwrap();
    let err = e.acceptance_gate().unwrap_err();
    assert!(
        err.contains("Link check FAIL") && err.contains("b.md"),
        "{err}"
    );
    e.record_doc_check(DOC_LINKS, Outcome::Pass, None, "every link resolves", 49)
        .unwrap();
    e.advance(Phase::Acceptance, 50).unwrap();
    assert!(e.state().accepted_at.is_some());
}

#[test]
fn a_change_after_reconciliation_asks_for_it_again_and_the_user_may_waive_it() {
    let mut e = closed(Config::default());
    e.record_docs_reconciled("librarian:s9", &[], "fp1", 45)
        .unwrap();
    walk_to_relint(&mut e);
    for id in [DOC_LINT, DOC_LINKS] {
        e.record_doc_check(id, Outcome::Pass, None, "ok", 46)
            .unwrap();
    }
    assert!(e.acceptance_gate().is_ok());
    e.invalidate(Impact::Paths(vec!["src/a".into()]), 60)
        .unwrap();
    assert!(e.state().docs.is_none() && e.state().doc_checks.is_empty());
    assert!(e
        .acceptance_gate()
        .unwrap_err()
        .contains("Tickets not done"));

    // Only the user can skip the step, and must say why.
    assert!(e.waive_docs("review:s3", "later", 61).is_err());
    assert!(e.waive_docs("user:me", "  ", 61).is_err());
    e.waive_docs("user:me", "docs live in another repo", 61)
        .unwrap();
    assert!(!e
        .acceptance_problems()
        .iter()
        .any(|p| p.contains("Docs are not reconciled")));
}

#[test]
fn a_run_may_be_configured_not_to_need_the_docs() {
    let e = closed(Config {
        docs_required: false,
        ..Config::default()
    });
    assert_eq!(e.acceptance_problems(), Vec::<String>::new());
    let e = closed(Config::default());
    assert_eq!(e.acceptance_problems().len(), 1);
}

#[test]
fn legacy_runs_without_recorded_traceability_still_load_and_are_not_blocked_by_it() {
    let event: super::engine::Event =
        serde_json::from_str(r#"{"type":"contract_approved","hash":"sha256:ab","at":3}"#).unwrap();
    let mut state = super::engine::State::default();
    state.apply(&event);
    assert!(state.coverage.is_empty());
    assert!(state.requirement_coverage().is_empty());
}

// ----- documents ---------------------------------------------------------

fn write(root: &std::path::Path, path: &str, text: &str) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[test]
fn the_link_check_resolves_project_relative_links_and_reports_the_broken_ones() {
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "docs/good.md", "# Good\n");
    write(root.path(), "docs/adr/0001.md", "# ADR\n");
    write(
        root.path(),
        "docs/index.md",
        "[ok](good.md) [adr](adr/0001.md#top) [rooted](/docs/good.md) [web](https://example.com/x) \
         [mail](mailto:a@b.c) [anchor](#here) [spaced](<good.md> \"title\")\n\
         ![img](missing.png)\n\
         [gone](nowhere.md) and [escape](../../outside.md)\n\
         `[code](hidden.md)`\n\
         ```\n[fenced](hidden2.md)\n```\n\
         [ref]: adr/missing.md\n",
    );
    let files = vec!["docs/index.md".to_string()];
    let (broken, unread) = docs::check_links(root.path(), &files);
    assert!(unread.is_empty());
    let targets: Vec<&str> = broken.iter().map(|b| b.target.as_str()).collect();
    assert_eq!(
        targets,
        vec![
            "missing.png",
            "nowhere.md",
            "../../outside.md",
            "adr/missing.md"
        ],
        "{broken:?}"
    );
    assert_eq!(broken[0].line, 2);
    assert_eq!(broken[2].why, "outside the project");

    // A document that is not there is a broken reference, not a silent pass.
    let (broken, _) = docs::check_links(root.path(), &["docs/gone.md".to_string()]);
    assert_eq!(broken[0].why, "the document is missing");

    // Clean documents have no problems.
    let (broken, unread) = docs::check_links(root.path(), &["docs/good.md".to_string()]);
    assert!(broken.is_empty() && unread.is_empty());
}

#[test]
fn the_document_set_keeps_project_relative_paths_inside_the_project() {
    let (_, contract, _) = super::engine_tests::contract_with(Profile::Small, Level::Low);
    let set = docs::document_set(
        &contract,
        &[
            "docs/a.md".into(),
            "docs/a.md".into(),
            "../etc/passwd".into(),
            "/abs/path.md".into(),
            " ".into(),
            "README.md".into(),
        ],
    );
    assert_eq!(set, vec!["docs/a.md", "README.md"]);
}

#[test]
fn relint_runs_the_spec_lint_and_is_recorded_as_checks_for_the_reconciled_docs() {
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "docs/a.md", "[b](b.md)\n");
    write(root.path(), "docs/b.md", "# B\n");
    let mut e = closed(Config::default());
    let (_, contract, _) = super::engine_tests::contract_with(Profile::Small, Level::Low);
    let files = vec!["docs/a.md".to_string()];

    let result = docs::relint(root.path(), &contract, &files);
    assert!(result.lint.is_empty() && result.broken.is_empty());
    assert!(
        docs::record(&mut e, &result, 50).is_err(),
        "nothing was reconciled yet"
    );
    e.record_docs_reconciled("librarian:s9", &files, &result.fingerprint, 51)
        .unwrap();
    docs::record(&mut e, &result, 52).unwrap();
    assert_eq!(e.state().doc_checks[DOC_LINT].outcome, Outcome::Pass);
    assert_eq!(e.state().doc_checks[DOC_LINKS].outcome, Outcome::Pass);
    assert!(e.state().relint_problems().is_empty());

    // The docs changed after the reconciliation: the check refuses to vouch.
    write(root.path(), "docs/a.md", "[b](b.md) and more\n");
    let changed = docs::relint(root.path(), &contract, &files);
    assert!(docs::record(&mut e, &changed, 53)
        .unwrap_err()
        .contains("changed after they were reconciled"));

    // A broken link is recorded as a failing check with its place.
    write(root.path(), "docs/a.md", "[c](c.md)\n");
    let broken = docs::relint(root.path(), &contract, &files);
    e.record_docs_reconciled("librarian:s9", &files, &broken.fingerprint, 54)
        .unwrap();
    docs::record(&mut e, &broken, 55).unwrap();
    assert_eq!(e.state().doc_checks[DOC_LINKS].outcome, Outcome::Fail);
    let problems = e.state().relint_problems();
    assert!(
        problems
            .iter()
            .any(|p| p.contains("docs/a.md:1 c.md (not found)")),
        "{problems:?}"
    );
}

// ----- spec review: back-translation ------------------------------------------

fn formal_contract() -> Contract {
    let request = Request::new("/p", "Never lose a row", 1);
    let mut s = clean_spec(Profile::Small, Level::Low);
    s.invariants.push(Requirement {
        id: "I1".into(),
        text: "No row is lost when exporting".into(),
        source: "user".into(),
    });
    s.acceptance.push(spec::Criterion {
        id: "AC9".into(),
        requirements: vec!["I1".into()],
        kind: spec::CriterionKind::Positive,
        given: "rows".into(),
        when: "exported".into(),
        then: "the same count comes out".into(),
    });
    s.traceability.push(spec::Trace {
        requirement: "I1".into(),
        acceptance: vec!["AC9".into()],
        checks: vec!["proof".into()],
    });
    s.assurance.push(spec::Assurance {
        requirement: "I1".into(),
        level: Assurance::Proof,
        statement: "forall t. len(export(t)) == len(t)".into(),
    });
    let body = Body {
        will_do: vec!["Export".into()],
        how_checked: vec!["Proof".into()],
        requirements: vec![Requirement {
            id: "R1".into(),
            text: "Rows export as CSV".into(),
            source: "user".into(),
        }],
        spec: s,
        ..Body::default()
    };
    Contract::draft(&request, "design:s0", body, vec![], &template::builtin(), 2).unwrap()
}

fn reading(requirement: &str, matches: bool) -> BackTranslation {
    BackTranslation {
        requirement: requirement.into(),
        restatement: "Whatever goes in, as many rows come out".into(),
        matches,
    }
}

#[test]
fn a_pass_review_of_a_proof_row_needs_a_matching_back_translation() {
    let contract = formal_contract();
    assert!(spec::lint(&contract, spec::Stage::Approval).is_empty());
    let mut log = ApprovalLog::default();

    let none = log
        .review(&contract, "review:r1", Decision::Pass, "ok", 3)
        .unwrap_err();
    assert!(
        none.contains("plain-language reading") && none.contains("I1"),
        "{none}"
    );
    let blank = [BackTranslation {
        restatement: "  ".into(),
        ..reading("I1", true)
    }];
    assert!(log
        .review_with(&contract, "review:r1", Decision::Pass, "ok", &blank, 3)
        .is_err());
    let differs = log
        .review_with(
            &contract,
            "review:r1",
            Decision::Pass,
            "ok",
            &[reading("I1", false)],
            3,
        )
        .unwrap_err();
    assert!(differs.contains("FAIL finding"), "{differs}");
    assert!(
        log.records().is_empty(),
        "nothing was recorded for a refusal"
    );

    // A FAIL with a mismatch is how a difference in meaning is recorded.
    log.review_with(
        &contract,
        "review:r1",
        Decision::Fail,
        "The statement says more than the prose",
        &[reading("I1", false)],
        4,
    )
    .unwrap();
    assert!(log.is_rejected(&contract));
}

#[test]
fn the_engine_will_not_approve_a_formal_contract_whose_review_has_no_back_translation() {
    let contract = formal_contract();
    let start = |log: MemoryLog| {
        let mut e = Engine::start(
            log,
            Config::default(),
            "run1",
            contract.request_id(),
            "/p",
            10,
        )
        .unwrap();
        e.advance(Phase::Spec, 11).unwrap();
        e.advance(Phase::SpecReview, 12).unwrap();
        e.advance(Phase::Approval, 13).unwrap();
        e
    };
    // A reviewer approval recorded the old way carries no reading.
    let mut old = ApprovalLog::default();
    old.approve(&contract, ApprovalRole::Reviewer, "review:r1", 3)
        .unwrap();
    old.approve(&contract, ApprovalRole::User, "user:me", 4)
        .unwrap();
    // `request_id` of the draft is the request's id.
    let mut e = start(MemoryLog::default());
    let err = e.approve_contract(&contract, &old, 14).unwrap_err();
    assert!(err.contains("plain-language reading"), "{err}");

    let mut log = ApprovalLog::default();
    log.review_with(
        &contract,
        "review:r1",
        Decision::Pass,
        "ok",
        &[reading("I1", true)],
        3,
    )
    .unwrap();
    log.approve(&contract, ApprovalRole::User, "user:me", 4)
        .unwrap();
    let mut e = start(MemoryLog::default());
    e.approve_contract(&contract, &log, 14).unwrap();
    assert!(e.state().approved_hash.is_some());
}

#[test]
fn the_reviewer_is_told_to_read_the_formal_statement_before_the_prose() {
    let contract = formal_contract();
    let prompt = flow::review_prompt(&contract);
    assert!(prompt.contains("Formal statements to back-translate (read these first)"));
    assert!(prompt.contains("forall t. len(export(t)) == len(t)"));
    assert!(prompt.contains("back_translations"));
    let plain =
        flow::review_prompt(&super::engine_tests::contract_with(Profile::Small, Level::Low).1);
    assert!(!plain.contains("(read these first)"));

    let raw = r#"<traziel_workflow_review>{"hash":"sha256:ab","decision":"PASS","report":"ok","back_translations":[{"requirement":"I1","restatement":"as many rows out as in","matches":true}]}</traziel_workflow_review>"#;
    let parsed = flow::parse_review(raw).unwrap();
    assert_eq!(parsed.back_translations.len(), 1);
    assert!(parsed.back_translations[0].matches);
    let plain = r#"<traziel_workflow_review>{"hash":"sha256:ab","decision":"PASS"}</traziel_workflow_review>"#;
    assert!(flow::parse_review(plain)
        .unwrap()
        .back_translations
        .is_empty());
}

#[test]
fn a_model_or_proof_row_without_its_formal_statement_fails_lint() {
    let mut contract_spec = clean_spec(Profile::Small, Level::Low);
    contract_spec.assurance.push(spec::Assurance {
        requirement: "R1".into(),
        level: Assurance::Model,
        statement: " ".into(),
    });
    contract_spec.assurance.push(spec::Assurance {
        requirement: "R7".into(),
        level: Assurance::Types,
        statement: String::new(),
    });
    let request = Request::new("/p", "x", 1);
    let body = Body {
        will_do: vec!["x".into()],
        how_checked: vec!["x".into()],
        requirements: vec![Requirement {
            id: "R1".into(),
            text: "t".into(),
            source: "user".into(),
        }],
        spec: contract_spec,
        ..Body::default()
    };
    let contract =
        Contract::draft(&request, "design:s0", body, vec![], &template::builtin(), 2).unwrap();
    let problems = spec::lint(&contract, spec::Stage::Approval);
    assert!(
        problems
            .iter()
            .any(|p| p.contains("needs its formal statement")),
        "{problems:?}"
    );
    assert!(
        problems
            .iter()
            .any(|p| p.contains("undefined requirement R7")),
        "{problems:?}"
    );
}
