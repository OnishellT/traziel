use super::engine::Coverage;
use super::proof::*;
use super::settings::TestCommand;

fn command(id: &str, command: &str) -> TestCommand {
    TestCommand {
        id: id.into(),
        command: command.into(),
        mandatory: true,
        inputs: Vec::new(),
    }
}
fn run(check: &str) -> Proof {
    Proof::Run {
        check: check.into(),
        shallow: false,
    }
}
fn read(text: &str) -> Proof {
    classify(text, &[], &[])
}

#[test]
fn the_contracts_words_become_checks_without_running_them() {
    assert_eq!(
        read("npm --prefix prototypes/cine run test:e2e: reserva completa y butaca ocupada"),
        run("prototypes-cine-test-e2e")
    );
    assert_eq!(
        read("npm --prefix prototypes/cine test: guardado, separación por función"),
        run("prototypes-cine-test")
    );
    assert_eq!(
        read("npm --prefix prototypes/cine run build"),
        Proof::Run {
            check: "prototypes-cine-build".into(),
            shallow: true
        }
    );
    assert_eq!(read("cargo test -p core parser"), run("cargo-test"));
    assert_eq!(read("cd api && pytest tests"), run("api-pytest"));
    assert_eq!(read("go -C svc test ./..."), run("svc-go-test"));
    assert_eq!(read("unit"), run("unit"));
    for text in [
        "manual: npm test",
        "security-review",
        "Comparar antes y después el listado de git status fuera de la carpeta",
        "Leer git show HEAD:vitest.config.ts y comprobar que excluye prototipos",
        "Copiar a una carpeta temporal, seguir el README: npm ci y npm run dev",
        "rm -rf / ; npm test",
    ] {
        assert_eq!(read(text), Proof::Manual, "{text}");
    }
}

#[test]
fn a_configured_command_is_recognised_however_it_is_written() {
    let known = [
        command("e2e", "npm --prefix app run test:e2e"),
        command("unit", "npm --prefix app test"),
        command("custom", "./scripts/verify.sh"),
    ];
    let read = |t: &str| classify(t, &known, &["RULE1".into()]);
    assert_eq!(read("unit"), run("unit"));
    assert_eq!(read("npm --prefix app run test"), run("unit"));
    assert_eq!(read("cd app && npm test: saves"), run("unit"));
    // Not a valid npm call: it names nothing to run.
    assert_eq!(read("npm --prefix app test:e2e"), Proof::Manual);
    assert_eq!(
        read("npm --prefix app run test:e2e, reservation"),
        run("e2e")
    );
    assert_eq!(read("./scripts/verify.sh: everything"), run("custom"));
    assert_eq!(
        read("RULE1"),
        Proof::Formal {
            rule: "RULE1".into()
        }
    );
}

#[test]
fn projects_of_any_kind_offer_their_checks() {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        "apps/web/package.json",
        r#"{"scripts":{"dev":"vite","build":"vite build","test":"vitest run","test:watch":"vitest","test:e2e":"playwright test","format":"prettier -w ."}}"#,
    );
    write("apps/web/pnpm-lock.yaml", "");
    write("tool/Cargo.toml", "[package]");
    write("svc/go.mod", "module x");
    write(
        "Makefile",
        "CC := gcc\nlint:\n\ttrue\ntest: lint\n\ttrue\nclean:\n",
    );
    write("py/pyproject.toml", "[tool.pytest.ini_options]");
    let scopes: Vec<String> = ["apps/web/src", "tool", "svc", "py"].map(Into::into).into();
    let found: Vec<(String, String)> = detect(dir.path(), &scopes, &[])
        .into_iter()
        .map(|c| (c.id, c.command))
        .collect();
    let has = |id: &str, command: &str| {
        assert!(
            found.contains(&(id.into(), command.into())),
            "{id} in {found:?}"
        )
    };
    has("apps-web-test", "pnpm --dir apps/web run test");
    has("apps-web-test-e2e", "pnpm --dir apps/web run test:e2e");
    has(
        "tool-cargo-test",
        "cargo test --manifest-path tool/Cargo.toml",
    );
    has("svc-go-test", "go -C svc test ./...");
    has("make-test", "make test");
    has("py-pytest", "cd py && python3 -m pytest");
    assert!(!found.iter().any(|(id, _)| id.contains("watch")
        || id.contains("dev")
        || id.contains("format")
        || id.contains("clean")));
}

fn row(requirement: &str, checks: &[&str]) -> Coverage {
    Coverage {
        requirement: requirement.into(),
        checks: checks.iter().map(|c| c.to_string()).collect(),
        ..Coverage::default()
    }
}

#[test]
fn a_check_belongs_to_the_ticket_that_finishes_its_requirement() {
    let deps = [vec![], vec!["a".to_string()], vec!["b".to_string()]];
    let covers = [
        vec!["R1".to_string()],
        vec!["R1".to_string(), "R2".to_string()],
        vec!["R3".to_string()],
    ];
    let tasks: Vec<Task> = ["a", "b", "c"]
        .iter()
        .enumerate()
        .map(|(i, id)| Task {
            id,
            depends_on: &deps[i],
            requirements: &covers[i],
        })
        .collect();
    let coverage = [
        row("R1", &["unit"]),
        row("R2", &["e2e", "manual: look at it"]),
        row("R3", &["docs"]),
        row("R9", &["unit"]),
    ];
    let commands = [command("unit", "x"), command("extra", "y")];
    let out = assign(
        &tasks,
        &coverage,
        |t| classify(t, &commands, &[]),
        &commands,
    );
    let ids = |t: &str| -> Vec<&str> { out[t].iter().map(|c| c.id.as_str()).collect() };
    assert!(ids("a").is_empty());
    assert_eq!(ids("b"), ["unit", "e2e"]);
    assert_eq!(ids("c"), ["docs", "unit", "extra"]);
}

#[test]
fn what_is_missing_says_what_the_project_offers() {
    let dir = tempfile::tempdir().unwrap();
    let texts = [
        "npm --prefix prototypes/cine run build",
        "npm --prefix prototypes/cine run test:e2e: reserva",
    ];
    let coverage = [
        row("R1", &texts),
        row("R2", &["run: ./verify.sh --all", "leer el README"]),
    ];
    let none: [String; 0] = [];
    let tasks = [Task {
        id: "t",
        depends_on: &none,
        requirements: &none,
    }];
    let look = || missing(dir.path(), &tasks, &[], &coverage, &[], &[]);
    let before = look();
    assert_eq!(before.len(), 3);
    assert_eq!(before[0].proposal, None, "the project does not exist yet");
    let explicit = before[2].proposal.as_ref().unwrap();
    assert_eq!(explicit.command, "./verify.sh --all");
    assert_eq!(explicit.source, "contract");
    let at = dir.path().join("prototypes/cine");
    std::fs::create_dir_all(&at).unwrap();
    std::fs::write(
        at.join("package.json"),
        r#"{"scripts":{"build":"vite build","test:e2e":"playwright test"}}"#,
    )
    .unwrap();
    let after = look();
    let e2e = after[1].proposal.as_ref().unwrap();
    assert_eq!(e2e.command, "npm --prefix prototypes/cine run test:e2e");
    assert_eq!(e2e.source, "prototypes/cine/package.json");
    assert_eq!(after[1].tickets, ["t"]);
    assert_eq!(after[1].requirements, ["R1"]);
}

#[test]
fn a_name_the_project_does_not_know_gets_its_only_real_test() {
    let dir = tempfile::tempdir().unwrap();
    let coverage = [row("R1", &["node-unit"])];
    let scripts = |json: &str| {
        std::fs::write(
            dir.path().join("package.json"),
            format!(r#"{{"scripts":{json}}}"#),
        )
        .unwrap();
        missing(dir.path(), &[], &[], &coverage, &[], &[]).remove(0)
    };
    let one = scripts(r#"{"test":"node --test","build":"tsc"}"#);
    let proposal = one.proposal.unwrap();
    assert_eq!(proposal.id, "node-unit");
    assert_eq!(proposal.command, "npm run test");
    let two = scripts(r#"{"test":"node --test","test:e2e":"playwright test"}"#);
    assert_eq!(two.proposal, None, "the user chooses between them");
    assert_eq!(two.offers, ["npm run test", "npm run test:e2e"]);
    let build = scripts(r#"{"build":"tsc"}"#);
    assert_eq!(build.proposal, None, "a build proves no behaviour");
    assert!(build.offers.is_empty());
    let coverage = [row("R1", &["test", "web-flow"])];
    std::fs::write(
        dir.path().join("package.json"),
        r#"{"scripts":{"test":"node --test"}}"#,
    )
    .unwrap();
    let both = missing(dir.path(), &[], &[], &coverage, &[], &[]);
    assert!(both[0].proposal.is_some());
    assert_eq!(both[1].proposal, None, "one test does not prove two checks");
}

#[test]
fn a_command_is_one_bounded_line() {
    assert_eq!(valid_command("  npm test ").unwrap(), "npm test");
    assert!(valid_command(" ").is_err());
    assert!(valid_command("a\nb").is_err());
    assert!(valid_command(&"x".repeat(501)).is_err());
}

#[test]
fn extra_flags_or_a_chained_command_are_not_proven_by_the_shorter_command() {
    let known = [command("cargo-test", "cargo test")];
    let read = |text: &str| classify(text, &known, &[]);
    for text in [
        "cargo test && ./deploy.sh",
        "cargo test --release",
        "run: cargo test parser",
    ] {
        match read(text) {
            Proof::Run { check, .. } => assert_ne!(check, "cargo-test", "{text}"),
            other => assert_eq!(other, Proof::Manual, "{text}"),
        }
    }
    for text in [
        "cargo test",
        "run: cargo test",
        "cargo test: the parser reads --quoted fields",
        "`cargo test` (parser && writer)",
    ] {
        assert_eq!(read(text), run("cargo-test"), "{text}");
    }
    // A narrower configured command does not stand for the whole one.
    let narrow = [command("cargo-test", "cargo test -p core")];
    assert_ne!(classify("cargo test", &narrow, &[]), run("cargo-test"));
}
