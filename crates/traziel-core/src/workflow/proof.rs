//! What proves each requirement. A contract names its checks in words; here
//! each of those texts becomes one of three things: a command of the project,
//! something a person or an independent reviewer has to look at, or a formal
//! rule. The words are never executed: a command comes from the project's own
//! settings, and what is missing there is proposed from the files the project
//! has (or from an explicit `run:` in the contract) for the user to allow.
use super::engine::Coverage;
use super::settings::TestCommand;
use super::ticket::CheckSpec;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Proof {
    /// A check of the project, by id.
    Run {
        check: String,
        /// It builds, lints or formats: a pass says the code is well formed,
        /// not that it does what the requirement asks.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        shallow: bool,
    },
    /// Someone who did not write the work reviews it.
    Manual,
    /// A formal rule of the project, by id.
    Formal { rule: String },
}

/// A command the project could run as a check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub id: String,
    /// Runs from the project's root.
    pub command: String,
    /// The file it was read from, project-relative; "contract" for a `run:`.
    pub source: String,
}

/// A check the contract needs and the project has no command for yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Missing {
    pub check: String,
    /// The contract's own words.
    pub asked: Vec<String>,
    /// What the project offers for it, waiting for the user's permission.
    pub proposal: Option<Candidate>,
    /// With no proposal: the project's own tests, for the user to choose from.
    pub offers: Vec<String>,
    pub requirements: Vec<String>,
    /// The tickets it decides.
    pub tickets: Vec<String>,
}

const JS: [&str; 5] = ["npm", "pnpm", "yarn", "bun", "npx"];
const SCRIPT_STEMS: [&str; 10] = [
    "test",
    "tests",
    "build",
    "lint",
    "typecheck",
    "type-check",
    "check",
    "e2e",
    "verify",
    "format",
];
const NOT_CHECKS: [&str; 7] = ["watch", "update", "dev", "ui", "fix", "write", "debug"];
const SHALLOW: [&str; 14] = [
    "build",
    "compile",
    "lint",
    "clippy",
    "fmt",
    "format",
    "typecheck",
    "type",
    "check",
    "tsc",
    "vet",
    "analyze",
    "eslint",
    "prettier",
];

/// A recognised call of a project tool: which directory, and what it runs.
#[derive(Debug, PartialEq, Eq)]
struct Call {
    dir: String,
    name: String,
}
impl Call {
    fn id(&self) -> String {
        let id = slug(&if self.dir.is_empty() {
            self.name.clone()
        } else {
            format!("{}-{}", self.dir, self.name)
        });
        // The end says what it runs; the start only where.
        let from = id.len().saturating_sub(64);
        id[from..].trim_start_matches('-').to_string()
    }
}

fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

fn clean_dir(dir: &str) -> String {
    dir.trim_matches(['"', '\''])
        .trim_start_matches("./")
        .trim_matches('/')
        .trim_matches('.')
        .to_string()
}

/// A word without the punctuation that ends a phrase: `test:` is `test`, and
/// `test:e2e` stays whole.
fn word(token: &str) -> &str {
    token
        .trim_start_matches(['`', '"', '\'', '('])
        .trim_end_matches([':', ',', ';', '.', ')', '`', '"', '\''])
}

/// Whether `flag` of `tool` names the directory the call runs in.
fn takes_dir(tool: &str, flag: &str) -> bool {
    match tool {
        "npm" | "npx" => matches!(flag, "--prefix" | "-C"),
        "pnpm" => matches!(flag, "--dir" | "-C"),
        "yarn" | "bun" => flag == "--cwd",
        "cargo" => flag == "--manifest-path",
        "go" | "make" => flag == "-C",
        "uv" | "poetry" => matches!(flag, "--directory" | "--project" | "-C"),
        _ => false,
    }
}

/// `text` up to the plain-language description that may follow a command
/// after `:`, `(` or its closing backtick.
fn command_part(text: &str) -> &str {
    let end = [": ", " (", "` "]
        .iter()
        .filter_map(|mark| text.find(mark))
        .min()
        .unwrap_or(text.len());
    &text[..end]
}

/// A flag or a shell operator: it changes what a command runs.
fn changes_the_run(word: &str) -> bool {
    (word.len() > 1 && word.starts_with('-'))
        || matches!(word, ";" | "&")
        || ["&&", "||", "|", ">"].iter().any(|o| word.contains(o))
}

/// The words of a call that say what it runs, however it is written: the
/// directory and npm's `run` are told apart by [`call`] already.
fn run_words(text: &str) -> Vec<&str> {
    let mut words: Vec<&str> = command_part(text).split_whitespace().collect();
    if words.len() > 3 && words[0] == "cd" && words[2] == "&&" {
        words.drain(..3);
    }
    let tool = words.first().map_or("", |w| word(w));
    let scripts = matches!(tool, "npm" | "pnpm" | "yarn" | "bun");
    let mut out = Vec::new();
    let mut rest = words.into_iter();
    while let Some(raw) = rest.next() {
        let (flag, value) = raw.split_once('=').unwrap_or((raw, ""));
        if takes_dir(tool, flag) {
            if value.is_empty() {
                rest.next();
            }
            continue;
        }
        let kept = match word(raw) {
            _ if raw == ";" => raw,
            "run" | "run-script" if scripts => continue,
            "t" if tool == "npm" => "test",
            kept => kept,
        };
        if !kept.is_empty() {
            out.push(kept);
        }
    }
    out
}

/// Whether what follows `command` in `body` leaves it the call that was asked
/// for. After `run:` only a description may follow; in prose, anything but
/// flags and shell operators.
fn adds_nothing(body: &str, command: &str, explicit: bool) -> bool {
    let rest = command_part(&body[command.trim().len()..]);
    if explicit {
        rest.trim_matches(|c: char| c.is_whitespace() || "`):;,.".contains(c))
            .is_empty()
    } else {
        !rest.split_whitespace().any(changes_the_run)
    }
}

/// The project tool `text` starts by calling, if it is one. Reads only the
/// words that identify the call; what follows (arguments, an explanation) is
/// left out.
fn call(text: &str) -> Option<Call> {
    let mut words: Vec<&str> = text.split_whitespace().collect();
    let mut dir = String::new();
    if words.len() > 3 && words[0] == "cd" && words[2] == "&&" {
        dir = clean_dir(words[1]);
        words.drain(..3);
    }
    let tool = word(words.first()?).to_string();
    let mut args: Vec<&str> = Vec::new();
    let mut rest = words[1..].iter().copied();
    while let Some(raw) = rest.next() {
        let (flag, value) = raw.split_once('=').unwrap_or((raw, ""));
        if takes_dir(&tool, flag) {
            let value = if value.is_empty() {
                rest.next()?
            } else {
                value
            };
            let value = value.strip_suffix("Cargo.toml").unwrap_or(value);
            dir = clean_dir(value);
        } else if !raw.starts_with('-') {
            let done = raw.ends_with([':', ',', ';', '.']);
            args.push(word(raw));
            if done {
                break;
            }
        } else if tool.starts_with("python") && raw == "-m" {
            continue;
        }
    }
    let first = args.first().copied().unwrap_or("");
    let second = args.get(1).copied().unwrap_or("");
    let name = match tool.as_str() {
        "npm" | "pnpm" | "yarn" | "bun" if matches!(first, "run" | "run-script") => {
            (!second.is_empty()).then(|| second.to_string())?
        }
        "npm" if matches!(first, "test" | "t") => "test".into(),
        "pnpm" | "yarn" | "bun" if is_script(first) => first.to_string(),
        "npx" if !first.is_empty() => format!("npx-{first}-{second}"),
        "cargo" if ["test", "check", "build", "clippy", "fmt", "nextest"].contains(&first) => {
            format!("cargo-{}", if first == "nextest" { "test" } else { first })
        }
        "pytest" => "pytest".into(),
        "python" | "python3" | "uv" | "poetry" if args.iter().take(3).any(|a| *a == "pytest") => {
            "pytest".into()
        }
        "go" if ["test", "build", "vet"].contains(&first) => format!("go-{first}"),
        "make" | "just" | "mix" | "swift" | "dotnet" | "mvn" | "gradle" | "deno" | "composer"
        | "flutter" | "dart"
            if !first.is_empty() =>
        {
            format!("{tool}-{first}")
        }
        "./gradlew" | "./mvnw" if !first.is_empty() => {
            format!(
                "{}-{first}",
                if tool.contains("gradle") {
                    "gradle"
                } else {
                    "mvn"
                }
            )
        }
        "rspec" => "rspec".into(),
        "bundle" if first == "exec" && second == "rspec" => "rspec".into(),
        _ => return None,
    };
    Some(Call { dir, name })
}

fn is_script(name: &str) -> bool {
    let mut parts = name.split([':', '-', '_']);
    let first = parts.next().unwrap_or_default();
    (SCRIPT_STEMS.contains(&first) || SCRIPT_STEMS.contains(&name))
        && !name.split([':', '-', '_']).any(|p| NOT_CHECKS.contains(&p))
        && (first != "format" || name.contains("check"))
}

fn is_shallow(name: &str) -> bool {
    let parts: Vec<&str> = name.split([':', '-', '_']).collect();
    parts.iter().any(|p| SHALLOW.contains(p))
        && !parts
            .iter()
            .any(|p| p.starts_with("test") || *p == "e2e" || *p == "spec")
}

/// Whether passing `command` only says the code is well formed.
fn shallow(id: &str, command: Option<&str>) -> bool {
    match command.and_then(call) {
        Some(call) => is_shallow(&call.name),
        None => is_shallow(id),
    }
}

/// Whether `text` begins with `command` as a whole call, not as part of a
/// longer word: `npm test` starts "npm test: saves" and not "npm test:e2e".
fn starts_with(text: &str, command: &str) -> bool {
    let command = command.trim();
    let Some(rest) = text.strip_prefix(command).filter(|_| !command.is_empty()) else {
        return false;
    };
    let mut chars = rest.chars();
    match chars.next() {
        None => true,
        Some(c) if c.is_whitespace() || ",;)`".contains(c) => true,
        Some(':' | '.') => chars.next().is_none_or(char::is_whitespace),
        _ => false,
    }
}

/// Reads one check text of a contract. `commands` are the project's own and
/// `rules` the ids of its formal rules.
pub fn classify(text: &str, commands: &[TestCommand], rules: &[String]) -> Proof {
    let text = text.trim().trim_matches('`').trim();
    let lower = text.to_lowercase();
    if lower.starts_with("manual:") {
        return Proof::Manual;
    }
    let explicit = lower.starts_with("run:");
    let body = if explicit { text[4..].trim() } else { text };
    let run = |check: &str, command: Option<&str>| Proof::Run {
        check: check.into(),
        shallow: shallow(check, command),
    };
    if let Some(c) = commands.iter().find(|c| c.id == body) {
        return run(&c.id, Some(&c.command));
    }
    if rules.iter().any(|r| r == body) {
        return Proof::Formal { rule: body.into() };
    }
    let named = commands
        .iter()
        .filter(|c| starts_with(body, &c.command) && adds_nothing(body, &c.command, explicit))
        .max_by_key(|c| c.command.len());
    if let Some(c) = named {
        return run(&c.id, Some(&c.command));
    }
    if let Some(asked) = call(body) {
        // The same tool, directory and script, however it is written, with
        // nothing added that changes what runs.
        let words = run_words(body);
        let same = |command: &str| {
            let known = run_words(command);
            if explicit {
                words == known
            } else {
                let changing = |w: &&&str| changes_the_run(w);
                words
                    .iter()
                    .filter(changing)
                    .eq(known.iter().filter(changing))
            }
        };
        if let Some(c) = commands
            .iter()
            .find(|c| call(&c.command).as_ref() == Some(&asked) && same(&c.command))
        {
            return run(&c.id, Some(&c.command));
        }
        let shallow = is_shallow(&asked.name);
        let mut check = asked.id();
        let taken = |id: &str| commands.iter().any(|c| c.id == id);
        let extended = explicit && words.iter().any(|w| changes_the_run(w));
        if extended || taken(&check) {
            // Another command than the one that id names, so another id.
            check = slug(&words.join("-")).chars().take(56).collect();
            while taken(&check) {
                check.push_str("-asked");
            }
        }
        return Proof::Run { shallow, check };
    }
    if explicit && !body.is_empty() {
        let id = slug(
            &body
                .split_whitespace()
                .take(4)
                .collect::<Vec<_>>()
                .join("-"),
        );
        return Proof::Run {
            shallow: false,
            check: if id.is_empty() {
                "check".into()
            } else {
                id.chars().take(64).collect()
            },
        };
    }
    let token = !body.is_empty()
        && body.len() <= 64
        && body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    let looked_at = ["review", "inspection", "audit", "manual"]
        .iter()
        .any(|w| lower.contains(w));
    if token && !looked_at {
        return run(body, None);
    }
    Proof::Manual
}

/// The directories worth looking in: the root, every folder the tickets'
/// scopes go through, and the ones the contract's own commands name.
fn places(project: &Path, scopes: &[String], texts: &[String]) -> BTreeSet<String> {
    let mut out = BTreeSet::from([String::new()]);
    let mut add = |path: &str| {
        let mut dir = clean_dir(path);
        if dir.split('/').any(|s| s == "..") || Path::new(path).is_absolute() {
            return;
        }
        loop {
            if project.join(&dir).is_dir() {
                out.insert(dir.clone());
            }
            match dir.rfind('/') {
                Some(cut) => dir.truncate(cut),
                None => break,
            }
        }
    };
    scopes.iter().for_each(|s| add(s));
    texts
        .iter()
        .filter_map(|t| call(t.trim().trim_start_matches("run:").trim()))
        .for_each(|c| add(&c.dir));
    if out.len() == 1 {
        // Nothing narrower is known: the folders directly inside.
        for entry in std::fs::read_dir(project)
            .into_iter()
            .flatten()
            .flatten()
            .take(200)
        {
            let name = entry.file_name().to_string_lossy().to_string();
            let skipped = name.starts_with('.') || name == "node_modules" || name == "target";
            if !skipped && entry.path().is_dir() {
                out.insert(name);
            }
        }
    }
    out
}

fn quoted(dir: &str) -> String {
    let plain = dir
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b));
    if plain {
        dir.into()
    } else {
        format!("'{}'", dir.replace('\'', "'\\''"))
    }
}

/// The checks the project's own files offer, without running anything.
pub fn detect(project: &Path, scopes: &[String], texts: &[String]) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = Vec::new();
    for dir in places(project, scopes, texts) {
        let at = project.join(&dir);
        let has = |name: &str| at.join(name).is_file();
        let read = |name: &str| {
            std::fs::metadata(at.join(name))
                .ok()
                .filter(|m| m.len() < 1024 * 1024)
                .and_then(|_| std::fs::read_to_string(at.join(name)).ok())
                .unwrap_or_default()
        };
        let mut push = |command: String, file: &str| {
            let Some(call) = call(&command) else { return };
            let id = call.id();
            if out.iter().all(|c| c.id != id) {
                out.push(Candidate {
                    id,
                    command,
                    source: if dir.is_empty() {
                        file.into()
                    } else {
                        format!("{dir}/{file}")
                    },
                });
            }
        };
        let q = quoted(&dir);
        let inside = |command: &str| {
            if dir.is_empty() {
                command.to_string()
            } else {
                format!("cd {q} && {command}")
            }
        };
        if has("package.json") {
            let json: serde_json::Value =
                serde_json::from_str(&read("package.json")).unwrap_or_default();
            let runner = runner(project, &dir);
            for (name, body) in json["scripts"].as_object().into_iter().flatten() {
                let body = body.as_str().unwrap_or_default();
                if !is_script(name)
                    || body.contains("no test specified")
                    || body.contains("--watch")
                {
                    continue;
                }
                let into = match (runner, dir.is_empty()) {
                    (_, true) => String::new(),
                    ("npm", _) => format!(" --prefix {q}"),
                    ("pnpm", _) => format!(" --dir {q}"),
                    _ => format!(" --cwd {q}"),
                };
                push(format!("{runner}{into} run {name}"), "package.json");
            }
        }
        if has("Cargo.toml") {
            let into = if dir.is_empty() {
                String::new()
            } else {
                format!(" --manifest-path {q}/Cargo.toml")
            };
            push(format!("cargo test{into}"), "Cargo.toml");
            push(format!("cargo build{into}"), "Cargo.toml");
        }
        let python = ["pyproject.toml", "pytest.ini", "tox.ini", "setup.cfg"];
        if let Some(file) = python
            .iter()
            .find(|f| has(f) && (**f == "pytest.ini" || read(f).contains("pytest")))
        {
            push(
                inside(if has("uv.lock") {
                    "uv run pytest"
                } else if has("poetry.lock") {
                    "poetry run pytest"
                } else {
                    "python3 -m pytest"
                }),
                file,
            );
        }
        if has("go.mod") {
            let into = if dir.is_empty() {
                String::new()
            } else {
                format!(" -C {q}")
            };
            push(format!("go{into} test ./..."), "go.mod");
            push(format!("go{into} build ./..."), "go.mod");
        }
        for file in ["Makefile", "makefile"] {
            for target in read(file)
                .lines()
                .filter_map(|l| l.split_once(':'))
                .filter(|(name, after)| !after.starts_with('=') && is_script(name))
                .map(|(name, _)| name.to_string())
            {
                let into = if dir.is_empty() {
                    String::new()
                } else {
                    format!(" -C {q}")
                };
                push(format!("make{into} {target}"), file);
            }
        }
        for (file, command) in [
            ("pom.xml", "mvn test"),
            ("mix.exs", "mix test"),
            ("Package.swift", "swift test"),
            ("deno.json", "deno test"),
            (".rspec", "bundle exec rspec"),
        ] {
            if has(file) {
                push(inside(command), file);
            }
        }
        for file in ["build.gradle", "build.gradle.kts"] {
            if has(file) {
                let tool = if has("gradlew") {
                    "./gradlew"
                } else {
                    "gradle"
                };
                push(inside(&format!("{tool} test")), file);
            }
        }
        if has("pubspec.yaml") {
            let tool = if read("pubspec.yaml").contains("flutter:") {
                "flutter"
            } else {
                "dart"
            };
            push(inside(&format!("{tool} test")), "pubspec.yaml");
        }
        if read("composer.json").contains("\"test\"") {
            push(inside("composer test"), "composer.json");
        }
        let solution = std::fs::read_dir(&at)
            .into_iter()
            .flatten()
            .flatten()
            .find(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                name.ends_with(".sln") || name.ends_with(".csproj") || name.ends_with(".fsproj")
            });
        if let Some(file) = solution {
            push(inside("dotnet test"), &file.file_name().to_string_lossy());
        }
    }
    out
}

/// The package manager of a folder: its lock file, or the nearest one above.
fn runner(project: &Path, dir: &str) -> &'static str {
    let mut at = project.join(dir);
    loop {
        for (file, runner) in [
            ("package-lock.json", "npm"),
            ("pnpm-lock.yaml", "pnpm"),
            ("yarn.lock", "yarn"),
            ("bun.lock", "bun"),
            ("bun.lockb", "bun"),
        ] {
            if at.join(file).is_file() {
                return runner;
            }
        }
        if at == project || !at.pop() {
            return JS[0];
        }
    }
}

/// One ticket as far as assigning checks needs it.
pub struct Task<'a> {
    pub id: &'a str,
    pub depends_on: &'a [String],
    pub requirements: &'a [String],
}

/// Which checks decide each ticket. A requirement's checks belong to the
/// ticket that finishes it: of those that cover it, the ones no other covering
/// ticket builds on. What no ticket claims, and the project commands the
/// contract does not name, belong to the last tickets of the plan.
pub fn assign(
    tasks: &[Task],
    coverage: &[Coverage],
    proof_of: impl Fn(&str) -> Proof,
    commands: &[TestCommand],
) -> BTreeMap<String, Vec<CheckSpec>> {
    let last_of = |among: &[&Task]| -> Vec<String> {
        among
            .iter()
            .filter(|t| !among.iter().any(|other| builds_on(tasks, other.id, t.id)))
            .map(|t| t.id.to_string())
            .collect()
    };
    let every: Vec<&Task> = tasks.iter().collect();
    let sinks = last_of(&every);
    let mut out: BTreeMap<String, Vec<CheckSpec>> = tasks
        .iter()
        .map(|t| (t.id.to_string(), Vec::new()))
        .collect();
    let mut give = |ids: &[String], check: &str, mandatory: bool| {
        for id in ids {
            let list = out.entry(id.clone()).or_default();
            match list.iter_mut().find(|c| c.id == check) {
                Some(known) => known.mandatory |= mandatory,
                None => list.push(CheckSpec {
                    id: check.into(),
                    mandatory,
                }),
            }
        }
    };
    let mut traced = BTreeSet::new();
    for row in coverage {
        let covering: Vec<&Task> = tasks
            .iter()
            .filter(|t| t.requirements.contains(&row.requirement))
            .collect();
        let decide = if covering.is_empty() {
            sinks.clone()
        } else {
            last_of(&covering)
        };
        for text in row.checks.iter().filter(|c| !c.trim().is_empty()) {
            if let Proof::Run { check, .. } = proof_of(text) {
                give(&decide, &check, true);
                traced.insert(check);
            }
        }
    }
    for command in commands.iter().filter(|c| !traced.contains(&c.id)) {
        give(&sinks, &command.id, command.mandatory);
    }
    out
}

/// Whether `id` depends on `on`, directly or further down.
fn builds_on(tasks: &[Task], id: &str, on: &str) -> bool {
    let mut seen = BTreeSet::new();
    let mut next = vec![id];
    while let Some(at) = next.pop() {
        for dep in tasks
            .iter()
            .find(|t| t.id == at)
            .map_or(&[][..], |t| t.depends_on)
        {
            if dep == on {
                return true;
            }
            if seen.insert(dep.as_str()) {
                next.push(dep);
            }
        }
    }
    false
}

/// The checks `coverage` needs that have no command, with what the project
/// offers for each. Reads the project's files only when something is missing.
pub fn missing(
    project: &Path,
    tasks: &[Task],
    scopes: &[String],
    coverage: &[Coverage],
    commands: &[TestCommand],
    rules: &[String],
) -> Vec<Missing> {
    let proof_of = |text: &str| classify(text, commands, rules);
    let mut out: Vec<Missing> = Vec::new();
    for row in coverage {
        for text in &row.checks {
            let Proof::Run { check, .. } = proof_of(text) else {
                continue;
            };
            if text.trim().is_empty() || commands.iter().any(|c| c.id == check) {
                continue;
            }
            let entry = match out.iter_mut().find(|m| m.check == check) {
                Some(known) => known,
                None => {
                    out.push(Missing {
                        check,
                        asked: Vec::new(),
                        proposal: None,
                        offers: Vec::new(),
                        requirements: Vec::new(),
                        tickets: Vec::new(),
                    });
                    out.last_mut().unwrap()
                }
            };
            if !entry.asked.contains(text) {
                entry.asked.push(text.clone());
            }
            if !entry.requirements.contains(&row.requirement) {
                entry.requirements.push(row.requirement.clone());
            }
        }
    }
    if out.is_empty() {
        return out;
    }
    let texts: Vec<String> = out.iter().flat_map(|m| m.asked.clone()).collect();
    let found = detect(project, scopes, &texts);
    let assigned = assign(tasks, coverage, proof_of, commands);
    for m in &mut out {
        m.proposal = found
            .iter()
            .find(|c| c.id == m.check)
            .cloned()
            .or_else(|| {
                let body = m.asked.iter().find_map(|t| {
                    let t = t.trim();
                    t.get(..4)
                        .filter(|p| p.eq_ignore_ascii_case("run:"))
                        .map(|_| t[4..].trim())
                })?;
                Some(Candidate {
                    id: m.check.clone(),
                    command: body.into(),
                    source: "contract".into(),
                })
            })
            // A bare name such as `test` is the project's script of that name.
            .or_else(|| {
                let same: Vec<&Candidate> = found
                    .iter()
                    .filter(|c| {
                        call(&c.command).is_some_and(|k| {
                            k.name == m.check || k.name.ends_with(&format!("-{}", m.check))
                        })
                    })
                    .collect();
                (same.len() == 1).then(|| Candidate {
                    id: m.check.clone(),
                    ..same[0].clone()
                })
            });
        m.tickets = assigned
            .iter()
            .filter(|(_, checks)| checks.iter().any(|c| c.id == m.check))
            .map(|(id, _)| id.clone())
            .collect();
    }
    offer(&mut out, &found, commands);
    out
}

/// A name that says nothing to the project gets its real tests to choose
/// from. When one name is left and one test no other check uses, that is the
/// proposal. The user reviews it before it runs.
fn offer(missing: &mut [Missing], found: &[Candidate], commands: &[TestCommand]) {
    let taken: Vec<_> = missing
        .iter()
        .filter_map(|m| m.proposal.as_ref())
        .map(|c| &c.command)
        .chain(commands.iter().map(|c| &c.command))
        .filter_map(|c| call(c))
        .collect();
    let tests: Vec<&Candidate> = found
        .iter()
        .filter(|c| !shallow(&c.id, Some(&c.command)))
        .collect();
    let free: Vec<&&Candidate> = tests
        .iter()
        .filter(|c| call(&c.command).is_none_or(|k| !taken.contains(&k)))
        .collect();
    let mut open: Vec<&mut Missing> = missing
        .iter_mut()
        .filter(|m| m.proposal.is_none())
        .collect();
    if let ([only], [m]) = (free.as_slice(), open.as_mut_slice()) {
        m.proposal = Some(Candidate {
            id: m.check.clone(),
            ..(**only).clone()
        });
        return;
    }
    for m in open {
        m.offers = tests.iter().take(4).map(|c| c.command.clone()).collect();
    }
}

/// Why `command` cannot be saved as a check; `Ok` with it trimmed otherwise.
pub fn valid_command(command: &str) -> Result<String, String> {
    let command = command.trim();
    if command.is_empty() {
        return Err("Write the command to run.".into());
    }
    if command.len() > 500 || command.chars().any(char::is_control) {
        return Err("A check is one command on one line, up to 500 characters.".into());
    }
    Ok(command.into())
}
