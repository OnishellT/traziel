use super::contract::{
    rules_diff, ApprovalLog, ApprovalRole, Body, Contract, Request, Requirement, Rule,
};
use super::settings::{
    resolve_all, Global, Key, Limits, Origin, Project, Role, RoleAssignment, Setting,
};
use super::store as wf;
use super::template::{self, Library, BUILTIN_ID};
use crate::provider::Kind;
use crate::store::Store;
use std::path::Path;

fn body() -> Body {
    Body {
        will_do: vec!["Exportar CSV".into()],
        how_checked: vec!["cargo test csv".into()],
        out_of_scope: vec!["PDF".into()],
        requirements: vec![Requirement {
            id: "R1".into(),
            text: "Todas las filas".into(),
            ..Requirement::default()
        }],
        ..Body::default()
    }
}
fn rules() -> Vec<Rule> {
    vec![
        Rule {
            id: "P1".into(),
            text: "El autor no aprueba".into(),
        },
        Rule {
            id: "P2".into(),
            text: "Cerrar no publica".into(),
        },
    ]
}
fn contract() -> (Request, Contract) {
    let request = Request::new("/p", "Quiero exportar a CSV, por favor", 1);
    let contract = Contract::draft(
        &request,
        "design:s1",
        body(),
        rules(),
        &template::builtin(),
        2,
    )
    .unwrap();
    (request, contract)
}

#[test]
fn global_template_change_only_affects_inheriting_projects() {
    let mut global = Global::default();
    let inheriting = Project::default();
    let mut own = Project::default();
    own.shared.template = Setting::Value("mine".into());

    global.shared.template = Setting::Value("team".into());
    let a = resolve_all(&global, Some(&inheriting)).template;
    let b = resolve_all(&global, Some(&own)).template;
    assert_eq!(
        (a.value.as_deref(), a.origin),
        (Some("team"), Origin::Global)
    );
    assert_eq!(
        (b.value.as_deref(), b.origin),
        (Some("mine"), Origin::Project)
    );

    global.shared.template = Setting::Inherit;
    let a = resolve_all(&global, Some(&inheriting)).template;
    assert_eq!(
        (a.value.as_deref(), a.origin),
        (Some(BUILTIN_ID), Origin::Default)
    );
    assert_eq!(
        resolve_all(&global, Some(&own)).template.value.as_deref(),
        Some("mine")
    );
}

#[test]
fn back_to_inherit_restores_global_value() {
    let mut global = Global::default();
    global.shared.retries = Setting::Value(5);
    let mut project = Project::default();
    project.shared.retries = Setting::Value(1);
    assert_eq!(resolve_all(&global, Some(&project)).retries.value, Some(1));
    project.shared.inherit(Key::Retries);
    assert!(project.shared.is_inherit(Key::Retries));
    let r = resolve_all(&global, Some(&project)).retries;
    assert_eq!(
        (r.value, r.origin, r.disabled),
        (Some(5), Origin::Global, false)
    );
}

#[test]
fn inherit_differs_from_disabled() {
    let mut global = Global::default();
    global.shared.enabled = Setting::Value(true);
    global.shared.roles.review = Setting::Value(RoleAssignment {
        harness: "codex".into(),
        model: None,
    });
    let inheriting = Project::default();
    let mut disabled = Project::default();
    disabled.shared.disable(Key::Enabled).unwrap();
    disabled.shared.disable(Key::Role(Role::Review)).unwrap();
    assert!(disabled.shared.disable(Key::Limits).is_err());

    let on = resolve_all(&global, Some(&inheriting));
    let off = resolve_all(&global, Some(&disabled));
    assert!(on.is_enabled() && !on.enabled.disabled);
    assert!(!off.is_enabled());
    assert_eq!(
        (off.enabled.disabled, off.enabled.origin),
        (true, Origin::Project)
    );
    assert_eq!(
        on.role(Role::Review).value.as_ref().unwrap().harness,
        "codex"
    );
    assert!(off.role(Role::Review).disabled && off.role(Role::Review).value.is_none());
    // Disabled globally is still overridable by a project value.
    global.shared.enabled = Setting::Disabled;
    let mut own = Project::default();
    own.shared.enabled = Setting::Value(true);
    assert!(resolve_all(&global, Some(&own)).is_enabled());
    assert!(!resolve_all(&global, Some(&inheriting)).is_enabled());
}

#[test]
fn defaults_use_existing_claude_harness_without_forcing_a_model() {
    let resolved = resolve_all(&Global::default(), None);
    assert!(!resolved.is_enabled());
    assert_eq!(resolved.retries.value, Some(2));
    assert_eq!(resolved.limits.value, Some(Limits::default()));
    for (_, role) in &resolved.roles {
        let role = role.value.as_ref().unwrap();
        assert_eq!(role.kind(), Some(Kind::Claude));
        assert_eq!(role.model, None);
    }
}

#[test]
fn role_with_another_harness_resolves_and_unknown_is_rejected() {
    let mut project = Project::default();
    project.shared.roles.implement = Setting::Value(RoleAssignment {
        harness: Kind::OpenCode.id().into(),
        model: Some("opencode/big-pickle".into()),
    });
    let resolved = resolve_all(&Global::default(), Some(&project));
    let implement = resolved.role(Role::Implement);
    assert_eq!(implement.origin, Origin::Project);
    assert_eq!(
        implement.value.as_ref().unwrap().kind(),
        Some(Kind::OpenCode)
    );
    assert_eq!(
        resolved.role(Role::Design).value.as_ref().unwrap().kind(),
        Some(Kind::Claude)
    );
    assert!(project.validate().is_empty());

    project.shared.roles.review = Setting::Value(RoleAssignment {
        harness: "nope".into(),
        model: None,
    });
    project.jira_project = Some("bad key".into());
    project.shared.limits = Setting::Value(Limits {
        max_agents: 9,
        ticket_minutes: 10,
    });
    assert_eq!(project.validate().len(), 3);
}

#[test]
fn settings_and_records_roundtrip_after_reopening_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("native.sqlite3");
    let project_a = dir.path().join("a");
    let project_b = dir.path().join("b");
    std::fs::create_dir_all(&project_a).unwrap();
    std::fs::create_dir_all(&project_b).unwrap();
    let (request, contract) = contract();
    {
        let store = Store::open(&db).unwrap();
        store
            .save_setting("provider-accounts", "{\"untouched\":true}")
            .unwrap();
        let mut global = Global::default();
        global.shared.template = Setting::Value("team".into());
        wf::save_global(&store, &global).unwrap();
        let mut b = Project::default();
        b.shared.template = Setting::Value("mine".into());
        b.shared.enabled = Setting::Disabled;
        b.jira_project = Some("MONO".into());
        b.test_commands.push(super::settings::TestCommand {
            id: "unit".into(),
            command: "cargo test".into(),
            mandatory: true,
            inputs: vec!["src".into()],
        });
        wf::save_project(&store, &project_b, &b).unwrap();
        let mut library = Library::default();
        library.save("team", "Equipo", "# {{request}}", 3).unwrap();
        wf::save_templates(&store, &library).unwrap();
        wf::save_request(&store, &request).unwrap();
        wf::save_contract(&store, &contract).unwrap();
        wf::record_approval(&store, &contract, ApprovalRole::Reviewer, "review:s2", 4).unwrap();
    }
    let store = Store::open(&db).unwrap();
    let global = wf::global(&store).unwrap();
    let a = wf::project(&store, &project_a).unwrap();
    let b = wf::project(&store, &project_b).unwrap();
    assert_eq!(
        resolve_all(&global, Some(&a)).template.value.as_deref(),
        Some("team")
    );
    let rb = resolve_all(&global, Some(&b));
    assert_eq!(rb.template.value.as_deref(), Some("mine"));
    assert!(rb.enabled.disabled);
    assert_eq!(rb.jira_project.as_deref(), Some("MONO"));
    assert_eq!(rb.test_commands[0].inputs, vec!["src".to_string()]);
    assert_eq!(
        wf::templates(&store)
            .unwrap()
            .latest("team")
            .unwrap()
            .version,
        1
    );
    assert_eq!(
        wf::request(&store, request.id()).unwrap().unwrap().text(),
        request.text()
    );
    assert_eq!(
        wf::contracts(&store, request.id()).unwrap(),
        vec![contract.clone()]
    );
    assert_eq!(
        wf::approvals(&store, request.id()).unwrap().records().len(),
        1
    );
    assert_eq!(
        store.setting("provider-accounts").unwrap().as_deref(),
        Some("{\"untouched\":true}")
    );
    // Requests and contract versions are write-once.
    let other = Request::new("/p", "otro texto", 9);
    let forged: Request = serde_json::from_str(
        &serde_json::to_string(&other)
            .unwrap()
            .replace(other.id(), request.id()),
    )
    .unwrap();
    assert!(wf::save_request(&store, &forged).is_err());
    assert!(wf::save_request(&store, &request).is_ok());
    // Invalid settings are refused before reaching the store.
    let mut bad = Project::default();
    bad.shared.retries = Setting::Value(1);
    bad.shared.roles.design = Setting::Value(RoleAssignment {
        harness: "x".into(),
        model: None,
    });
    assert!(wf::save_project(&store, Path::new(&project_a), &bad).is_err());
}

#[test]
fn templates_are_versioned_and_previewed() {
    let mut library = Library::default();
    let v1 = library.save("t", "T", "Hola {{request}}", 1).unwrap();
    let same = library.save("t", "T", "Hola {{request}}", 2).unwrap();
    let v2 = library
        .save("t", "T", "Adiós {{request}} {{project}}", 3)
        .unwrap();
    assert_eq!((v1.version, same.version, v2.version), (1, 1, 2));
    assert_ne!(v1.hash, v2.hash);
    assert!(v1.hash.starts_with("sha256:") && v1.verify());
    assert_eq!(library.get("t", 1).unwrap(), v1);
    assert!(library.save(BUILTIN_ID, "x", "y", 1).is_err());
    assert!(library.save("t", "T", "{{nope}}", 1).is_err());
    let preview = template::preview(&v2);
    assert_eq!(preview.version, 2);
    assert!(preview.rendered.starts_with("Adiós Añadir exportación CSV"));
    assert!(!template::preview(&template::builtin())
        .rendered
        .contains("{{"));
    assert_eq!(library.templates().len(), 2);
}

#[test]
fn author_cannot_approve() {
    let (_, contract) = contract();
    let mut log = ApprovalLog::default();
    assert!(log
        .approve(&contract, ApprovalRole::Reviewer, "design:s1", 3)
        .is_err());
    assert!(log
        .approve(&contract, ApprovalRole::User, "design:s1", 3)
        .is_err());
    log.approve(&contract, ApprovalRole::User, "user:local", 4)
        .unwrap();
    assert!(!log.status(&contract).approved, "reviewer still missing");
    let before = contract.clone();
    log.approve(&contract, ApprovalRole::Reviewer, "review:s2", 5)
        .unwrap();
    assert!(log.status(&contract).approved);
    assert_eq!(
        contract, before,
        "recording approvals does not change the contract"
    );
}

#[test]
fn approval_of_another_version_does_not_count() {
    let (_, v1) = contract();
    let mut b = body();
    b.out_of_scope.push("XLSX".into());
    let v2 = v1.revise("design:s1", b, rules(), None, 3).unwrap();
    assert_ne!(v1.hash(), v2.hash());
    let mut log = ApprovalLog::default();
    log.approve(&v1, ApprovalRole::Reviewer, "review:s2", 4)
        .unwrap();
    log.approve(&v1, ApprovalRole::User, "user:local", 5)
        .unwrap();
    assert!(log.status(&v1).approved);
    let status = log.status(&v2);
    assert!(!status.approved && status.reviewer.is_none() && status.user.is_none());
    assert_eq!(status.stale.len(), 2);
    log.approve(&v2, ApprovalRole::Reviewer, "review:s3", 6)
        .unwrap();
    assert!(!log.status(&v2).approved, "the user approved only v1");
}

#[test]
fn rule_change_invalidates_approval_and_shows_diff() {
    let (_, v1) = contract();
    let mut log = ApprovalLog::default();
    log.approve(&v1, ApprovalRole::Reviewer, "review:s2", 3)
        .unwrap();
    log.approve(&v1, ApprovalRole::User, "user:local", 4)
        .unwrap();
    let mut new_rules = rules();
    new_rules[1].text = "Cerrar no publica ni hace push".into();
    new_rules.push(Rule {
        id: "P3".into(),
        text: "Sin progreso simulado".into(),
    });
    new_rules.remove(0);
    let v2 = v1.revise("design:s1", body(), new_rules, None, 5).unwrap();
    assert!(!log.status(&v2).approved);
    let diff = rules_diff(&v1, &v2);
    assert_eq!(diff.added[0].id, "P3");
    assert_eq!(diff.removed[0].id, "P1");
    assert_eq!(diff.changed[0].1.text, "Cerrar no publica ni hace push");
    assert!(diff.text.contains("- P1: El autor no aprueba"));
    assert!(diff.text.contains("+ P2: Cerrar no publica ni hace push"));
    assert!(diff.text.contains("+ P3: Sin progreso simulado"));
    log.approve(&v2, ApprovalRole::Reviewer, "review:s2", 6)
        .unwrap();
    log.approve(&v2, ApprovalRole::User, "user:local", 7)
        .unwrap();
    assert!(log.status(&v2).approved);
}

#[test]
fn template_change_does_not_alter_approved_contract() {
    let mut library = Library::default();
    let t1 = library.save("team", "Equipo", "v1 {{request}}", 1).unwrap();
    let request = Request::new("/p", "pedido", 1);
    let contract = Contract::draft(&request, "design:s1", body(), rules(), &t1, 2).unwrap();
    let mut log = ApprovalLog::default();
    log.approve(&contract, ApprovalRole::Reviewer, "review:s2", 3)
        .unwrap();
    log.approve(&contract, ApprovalRole::User, "user:local", 4)
        .unwrap();
    let hash = contract.hash().to_string();
    library.save("team", "Equipo", "v2 {{request}}", 5).unwrap();
    assert_eq!(library.latest("team").unwrap().version, 2);
    assert_eq!(contract.template().version, 1);
    assert_eq!(contract.template().body, "v1 {{request}}");
    assert_eq!(contract.hash(), hash);
    assert!(log.status(&contract).approved);
}

#[test]
fn canonical_hash_ignores_key_order_and_detects_tampering() {
    let a: serde_json::Value = serde_json::from_str(r#"{"b":1,"a":{"y":2,"x":[3,"é"]}}"#).unwrap();
    let b: serde_json::Value = serde_json::from_str(r#"{"a":{"x":[3,"é"],"y":2},"b":1}"#).unwrap();
    assert_eq!(
        super::canonical_json(&a),
        r#"{"a":{"x":[3,"é"],"y":2},"b":1}"#
    );
    assert_eq!(
        super::canonical_hash(&a).unwrap(),
        super::canonical_hash(&b).unwrap()
    );
    let (_, contract) = contract();
    let json = serde_json::to_string(&contract)
        .unwrap()
        .replace("Todas las filas", "Algunas");
    let tampered: Contract = serde_json::from_str(&json).unwrap();
    assert!(!tampered.verify());
    let mut log = ApprovalLog::default();
    assert!(log
        .approve(&tampered, ApprovalRole::User, "user:local", 1)
        .is_err());
}
