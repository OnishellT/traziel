use super::contract::{Body, Contract, Request, Requirement, Rule};
use super::spec::*;
use super::template;

fn classification(profile: Profile, risk: Level) -> Classification {
    Classification {
        complexity: match profile {
            Profile::Small => Level::Low,
            Profile::Medium => Level::Medium,
            Profile::Large => Level::High,
        },
        risk,
        profile,
        complexity_reason: "one module".into(),
        risk_reason: "local and easy to revert".into(),
    }
}

fn criterion(id: &str, reqs: &[&str], kind: CriterionKind) -> Criterion {
    Criterion {
        id: id.into(),
        requirements: reqs.iter().map(|r| (*r).into()).collect(),
        kind,
        given: "a table".into(),
        when: "it is exported".into(),
        then: "every row is written".into(),
    }
}

fn trace(req: &str, acs: &[&str], checks: &[&str]) -> Trace {
    Trace {
        requirement: req.into(),
        acceptance: acs.iter().map(|a| (*a).into()).collect(),
        checks: checks.iter().map(|c| (*c).into()).collect(),
    }
}

/// A spec that passes lint with one functional requirement `R1`; a high risk
/// adds the security requirement and review the protocol demands.
pub(super) fn clean_spec(profile: Profile, risk: Level) -> Spec {
    let mut spec = Spec {
        classification: Some(classification(profile, risk)),
        acceptance: vec![
            criterion("AC1", &["R1"], CriterionKind::Positive),
            criterion("AC2", &["R1"], CriterionKind::Negative),
        ],
        traceability: vec![trace("R1", &["AC1", "AC2"], &["unit"])],
        ..Spec::default()
    };
    if risk == Level::High {
        spec.security.push(Requirement {
            id: "S1".into(),
            text: "Only the owner exports".into(),
            source: "standard (OWASP ASVS V4.1.1)".into(),
        });
        spec.acceptance
            .push(criterion("AC3", &["S1"], CriterionKind::Negative));
        spec.traceability
            .push(trace("S1", &["AC3"], &["security-review"]));
    }
    spec
}

fn contract_of(spec: Spec) -> Contract {
    let request = Request::new("/p", "Export to CSV", 1);
    let body = Body {
        requirements: vec![Requirement {
            id: "R1".into(),
            text: "Rows export as CSV".into(),
            source: "user".into(),
        }],
        spec,
        ..Body::default()
    };
    Contract::draft(&request, "design:s0", body, vec![], &template::builtin(), 2).unwrap()
}

fn problems(spec: Spec, stage: Stage) -> Vec<String> {
    lint(&contract_of(spec), stage)
}

fn has(problems: &[String], text: &str) -> bool {
    problems.iter().any(|p| p.contains(text))
}

fn clean() -> Spec {
    clean_spec(Profile::Small, Level::Low)
}

#[test]
fn a_complete_spec_lints_clean_and_an_empty_one_does_not() {
    assert_eq!(problems(clean(), Stage::Approval), Vec::<String>::new());
    let empty = problems(Spec::default(), Stage::Approval);
    assert!(has(&empty, "no classification"), "{empty:?}");
    assert!(has(&empty, "no acceptance criteria"), "{empty:?}");
    assert!(has(&empty, "missing from the traceability"), "{empty:?}");
}

#[test]
fn the_profile_follows_complexity_and_both_need_reasons() {
    let mut spec = clean();
    let class = spec.classification.as_mut().unwrap();
    class.complexity = Level::High;
    assert!(has(&problems(spec.clone(), Stage::Draft), "too small"));
    let class = spec.classification.as_mut().unwrap();
    class.profile = Profile::Large;
    assert!(!has(&problems(spec.clone(), Stage::Draft), "too small"));
    // Risk never changes the profile: a larger profile than needed is fine.
    spec.classification.as_mut().unwrap().complexity = Level::Low;
    assert!(problems(spec.clone(), Stage::Draft).is_empty());
    spec.classification.as_mut().unwrap().risk_reason = "  ".into();
    assert!(has(&problems(spec, Stage::Draft), "needs a reason"));
}

#[test]
fn factors_pick_the_complexity_from_profiles_md() {
    let mut f = Factors {
        modules: 1,
        tickets: 1,
        ..Factors::default()
    };
    assert_eq!(f.complexity(), Level::Low);
    f.tickets = 3;
    assert_eq!(f.complexity(), Level::Medium);
    f.tickets = 4;
    f.modules = 3;
    assert_eq!(f.complexity(), Level::Medium);
    f.tickets = 5;
    assert_eq!(f.complexity(), Level::High);
    f.tickets = 1;
    f.unclear_architecture = true;
    assert_eq!(f.complexity(), Level::High);
    assert_eq!(Profile::for_complexity(Level::High), Profile::Large);
}

#[test]
fn profiles_and_risk_have_the_consequences_the_protocol_defines() {
    let small = classification(Profile::Small, Level::Low);
    let c = small.consequences();
    assert_eq!(c.planner, Planner::TrazoOrUser);
    assert_eq!(small.parallel_limit(4), 1);
    assert!(
        !small.integration_required(1),
        "SMALL, one ticket, low risk"
    );
    assert!(small.integration_required(2), "more than one ticket");

    let high = classification(Profile::Small, Level::High);
    assert!(high.integration_required(1), "high risk");
    assert!(high.consequences().system_integration);
    assert!(high.consequences().security_review);
    assert_eq!(
        high.consequences().planner,
        Planner::TrazoOrUser,
        "risk keeps the profile"
    );

    let medium = classification(Profile::Medium, Level::Low);
    assert_eq!(medium.consequences().planner, Planner::Orchestrator);
    assert_eq!(medium.parallel_limit(4), 4);
    assert_eq!(medium.parallel_limit(2), 2);
    assert!(medium.integration_required(1));
    assert!(!medium.consequences().system_integration);

    let large = classification(Profile::Large, Level::Low).consequences();
    assert!(large.system_integration && large.isolated_worktrees);
    assert!(!medium.consequences().isolated_worktrees);
}

#[test]
fn sources_must_be_valid_and_an_assumption_is_draft_only() {
    assert_eq!(
        source_kinds("user; assumption (a; b)").unwrap(),
        ["user", "assumption"]
    );
    assert!(source_kinds("my own taste").is_err());
    assert!(source_kinds("").is_err());

    let mut contract = contract_of(clean());
    let mut body = contract.body().clone();
    body.requirements[0].source = "assumption (not asked)".into();
    contract = contract.revise("design:s0", body, vec![], None, 3).unwrap();
    assert!(lint(&contract, Stage::Draft).is_empty());
    assert!(has(
        &lint(&contract, Stage::Approval),
        "only allowed in a draft"
    ));

    let mut body = contract.body().clone();
    body.requirements[0].source = String::new();
    let contract = contract.revise("design:s0", body, vec![], None, 4).unwrap();
    assert!(has(&lint(&contract, Stage::Draft), "Source"));
}

#[test]
fn acceptance_needs_a_positive_and_a_negative_or_boundary_in_given_when_then() {
    let mut spec = clean();
    spec.acceptance.remove(1);
    spec.traceability[0].acceptance = vec!["AC1".into()];
    assert!(has(
        &problems(spec.clone(), Stage::Draft),
        "positive and a negative"
    ));

    spec.acceptance
        .push(criterion("AC2", &["R1"], CriterionKind::Boundary));
    spec.traceability[0].acceptance.push("AC2".into());
    assert!(
        problems(spec.clone(), Stage::Draft).is_empty(),
        "boundary counts"
    );

    spec.acceptance[1].then = " ".into();
    spec.acceptance[0].requirements = vec!["R9".into()];
    let found = problems(spec, Stage::Draft);
    assert!(has(&found, "AC2 is not in Given/When/Then"), "{found:?}");
    assert!(has(&found, "undefined requirement R9"), "{found:?}");
}

#[test]
fn every_requirement_traces_to_a_criterion_and_a_check() {
    let mut spec = clean();
    spec.traceability[0].checks.clear();
    assert!(has(&problems(spec, Stage::Draft), "has no check"));

    let mut spec = clean();
    spec.traceability.clear();
    let found = problems(spec, Stage::Draft);
    assert!(has(&found, "R1 missing from the traceability"), "{found:?}");
    assert!(
        has(&found, "AC1 appears in no traceability row"),
        "{found:?}"
    );

    let mut spec = clean();
    spec.acceptance[1].requirements = vec!["R1".into()];
    spec.traceability[0].acceptance = vec!["AC1".into(), "AC7".into()];
    let found = problems(spec, Stage::Draft);
    assert!(has(&found, "undefined AC7"), "{found:?}");
    assert!(
        has(&found, "AC2 appears in no traceability row"),
        "{found:?}"
    );

    let mut spec = clean();
    spec.acceptance[0].requirements = vec!["M1".into()];
    spec.maintainability.push(Requirement {
        id: "M1".into(),
        text: "No new dependency".into(),
        source: "convention".into(),
    });
    spec.acceptance[1].requirements = vec!["M1".into()];
    let found = problems(spec, Stage::Draft);
    assert!(
        has(
            &found,
            "R1 names no existing acceptance criterion that references it"
        ),
        "{found:?}"
    );
    assert!(has(&found, "M1 missing from the traceability"), "{found:?}");
}

#[test]
fn performance_budgets_need_a_number_and_a_unit() {
    let mut spec = clean();
    spec.budgets.push(Budget {
        id: "P1".into(),
        text: "Export of 10k rows".into(),
        value: 500,
        unit: "ms".into(),
        source: "user".into(),
    });
    spec.acceptance[0].requirements.push("P1".into());
    spec.traceability
        .push(trace("P1", &["AC1"], &["bench-export"]));
    assert!(problems(spec.clone(), Stage::Approval).is_empty());

    spec.budgets[0].unit = " ".into();
    assert!(has(
        &problems(spec.clone(), Stage::Approval),
        "number above zero and a unit"
    ));
    spec.budgets[0].unit = "ms".into();
    spec.budgets[0].value = 0;
    assert!(has(
        &problems(spec.clone(), Stage::Approval),
        "number above zero"
    ));
    spec.budgets[0].value = 500;
    spec.budgets[0].id = "R2".into();
    assert!(has(
        &problems(spec, Stage::Approval),
        "a P requirement needs an ID"
    ));
}

#[test]
fn high_risk_needs_security_requirements_traced_to_a_security_review() {
    let spec = clean_spec(Profile::Small, Level::High);
    assert!(problems(spec.clone(), Stage::Approval).is_empty());

    let mut none = clean();
    none.classification.as_mut().unwrap().risk = Level::High;
    assert!(has(
        &problems(none, Stage::Approval),
        "needs security requirements"
    ));

    let mut untraced = spec;
    untraced.traceability[1].checks = vec!["unit".into()];
    assert!(has(
        &problems(untraced, Stage::Approval),
        "S1 needs a security-review check"
    ));
}

#[test]
fn ids_are_unique_across_the_spec_and_the_rules() {
    let mut spec = clean();
    spec.maintainability.push(Requirement {
        id: "R1".into(),
        text: "dup".into(),
        source: "user".into(),
    });
    let request = Request::new("/p", "x", 1);
    let body = Body {
        requirements: vec![Requirement {
            id: "R1".into(),
            text: "a".into(),
            source: "user".into(),
        }],
        spec,
        ..Body::default()
    };
    let err = Contract::draft(
        &request,
        "d:1",
        body.clone(),
        vec![],
        &template::builtin(),
        1,
    )
    .unwrap_err();
    assert!(err.contains("duplicate id `R1`"), "{err}");

    let mut body = body;
    body.spec = clean();
    let rules = vec![Rule {
        id: "AC1".into(),
        text: "clash".into(),
    }];
    assert!(Contract::draft(&request, "d:1", body, rules, &template::builtin(), 1).is_err());
}

#[test]
fn references_are_project_relative_paths_found_in_a_listing() {
    let files: Vec<String> = [
        "GLOSSARY.md",
        "docs/glossary.md",
        "docs/GLOSSARY.md",
        "docs/adr/0014-profiles.md",
        "docs/adr/README.md",
        "docs/adr/0019-risk.md",
        "src/adr/0001-nope.rs",
        "notes/0001-not-an-adr.md",
    ]
    .map(String::from)
    .to_vec();
    let found = discover_references(&files);
    let labels: Vec<String> = found.iter().map(Reference::label).collect();
    assert_eq!(
        labels,
        [
            "glossary GLOSSARY.md",
            "glossary docs/GLOSSARY.md",
            "glossary docs/glossary.md",
            "adr docs/adr/0014-profiles.md",
            "adr docs/adr/0019-risk.md"
        ]
    );
    assert!(Reference::new(RefKind::Adr, "../outside.md").is_err());
    assert!(Reference::new(RefKind::Glossary, "/etc/passwd").is_err());
    assert!(Reference::new(RefKind::Glossary, ".").is_err());
}

#[test]
fn references_and_spec_changes_are_part_of_the_hash_and_the_comparison() {
    let v1 = contract_of(clean());
    assert!(v1.verify());
    let mut spec = clean();
    spec.references
        .push(Reference::new(RefKind::Glossary, "docs/GLOSSARY.md").unwrap());
    let body = Body {
        spec,
        ..v1.body().clone()
    };
    let v2 = v1.revise("design:s0", body, vec![], None, 3).unwrap();
    assert_ne!(v1.hash(), v2.hash());
    assert_eq!(v1.changed_sections(&v2), ["references"]);
    let mut stronger = v1.body().clone();
    stronger.spec.assurance.push(super::spec::Assurance {
        requirement: stronger.requirements[0].id.clone(),
        level: super::formal::Level::Proof,
        statement: "s".into(),
    });
    let raised = v1.revise("design:s0", stronger, vec![], None, 3).unwrap();
    assert_eq!(v1.changed_sections(&raised), ["assurance"]);
    assert!(v1.changed_sections(&v1).is_empty());

    let mut body = v2.body().clone();
    body.spec.acceptance[0].then = "something else".into();
    body.requirements[0].text = "Changed".into();
    let v3 = v2.revise("design:s0", body, vec![], None, 4).unwrap();
    assert_eq!(
        v2.changed_sections(&v3),
        ["requirements", "acceptance criteria"]
    );
}

#[test]
fn a_contract_without_a_spec_keeps_its_original_hash_shape() {
    // The new fields are skipped when empty, so earlier contracts verify.
    let request = Request::new("/p", "x", 1);
    let body = Body {
        requirements: vec![Requirement {
            id: "R1".into(),
            text: "a".into(),
            ..Requirement::default()
        }],
        ..Body::default()
    };
    let json = serde_json::to_value(&body).unwrap();
    assert!(json.get("spec").is_none());
    assert!(json["requirements"][0].get("source").is_none());
    let contract = Contract::draft(&request, "d:1", body, vec![], &template::builtin(), 1).unwrap();
    assert!(contract.verify());
}

#[test]
fn the_request_stays_verbatim_in_every_version() {
    let text = "  Quiero   exportar a CSV,\n\tpor favor ¿sí?  ";
    let request = Request::new("/p", text, 1);
    assert_eq!(request.text(), text);
    let body = Body {
        requirements: vec![Requirement {
            id: "R1".into(),
            text: "a".into(),
            ..Requirement::default()
        }],
        ..Body::default()
    };
    let v1 = Contract::draft(
        &request,
        "d:1",
        body.clone(),
        vec![],
        &template::builtin(),
        1,
    )
    .unwrap();
    let v2 = v1.revise("d:1", body, vec![], None, 2).unwrap();
    assert_eq!(v1.request_text(), text);
    assert_eq!(v2.request_text(), text);
}
