//! Step 9 as the app drives it. When an implementer hands a ticket in, its
//! mandatory checks run (the runner is `grid::start`, off the UI thread) and
//! then [`settle`] reads the result: all passed, so the independent verifier
//! is asked for; one failed, so the attempt fails with that reason and the
//! engine's retry rules take over; some still without a result, so nothing
//! moves. After a change to the scope, the code, a dependency or the test
//! configuration, [`recheck`] invalidates what it touches and says which
//! checks to run again; when the impact cannot be told, that is every check
//! of every ticket.
use super::engine::{ChecksGate, Engine, Impact, Intent, Invalidation, Reason};
use super::flow;
use super::phase::Phase;
use super::settings::{Resolved, TestCommand};
use super::ticket::{Decision, Fingerprints, Status, TicketSpec};
use crate::store::Store;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Most files and bytes one fingerprint reads. Past that the impact of a
/// change cannot be told cheaply, which the protocol treats as "check everything".
const MAX_FILES: usize = 5000;
const MAX_BYTES: u64 = 64 * 1024 * 1024;
const SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    ".traziel-evidence",
    ".traziel",
];
/// What tools write inside a folder, for projects without git to say so.
const OUTPUT_DIRS: [&str; 9] = [
    "dist",
    "coverage",
    "test-results",
    "playwright-report",
    "__pycache__",
    ".pytest_cache",
    ".next",
    ".venv",
    ".nyc_output",
];

/// Files that are the result of building or testing, not of writing: git
/// ignores them. They never make a ticket's version another one.
#[derive(Default)]
struct Ignored {
    /// Absolute, as git lists them; a folder stands for all it holds.
    listed: std::collections::BTreeSet<PathBuf>,
    git: bool,
    root: PathBuf,
}
impl Ignored {
    fn of(project: &Path) -> Self {
        let listed = super::outside::git(
            project,
            &[
                "ls-files",
                "--others",
                "--ignored",
                "--exclude-standard",
                "--directory",
                "-z",
            ],
        );
        Self {
            git: listed.is_some(),
            listed: listed
                .unwrap_or_default()
                .split(|b| *b == 0)
                .filter(|n| !n.is_empty())
                .map(|n| project.join(String::from_utf8_lossy(n).trim_end_matches('/')))
                .collect(),
            root: project.to_path_buf(),
        }
    }
    fn skips(&self, path: &Path) -> bool {
        if self.git {
            self.listed.contains(path)
        } else {
            path.is_dir()
                && path
                    .file_name()
                    .is_some_and(|n| OUTPUT_DIRS.contains(&n.to_string_lossy().as_ref()))
        }
    }
    /// `file` (project-relative) is ignored, or lies in a folder that is.
    fn covers(&self, file: &str) -> bool {
        let path = self.root.join(file);
        path.ancestors()
            .take_while(|p| *p != self.root)
            .any(|p| self.skips(p))
    }
}

const LOCKFILES: [&str; 10] = [
    "Cargo.lock",
    "package-lock.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "bun.lock",
    "bun.lockb",
    "go.sum",
    "poetry.lock",
    "uv.lock",
    "Gemfile.lock",
];

/// What happened when a ticket's mandatory checks finished.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Settled {
    /// Nothing to do, with the reason (the ticket is not in review).
    Idle(String),
    /// Mandatory checks still without a result for this version.
    Waiting(Vec<String>),
    /// These mandatory checks have no command: the user has to allow one.
    /// Trying again would not help, so no attempt is spent.
    NeedsCommand(Vec<String>),
    /// A mandatory check failed: the attempt failed and these dispatches are ready.
    Retry { why: String, next: Vec<Intent> },
    /// Every mandatory check passed: the verifier is asked (`None` when it
    /// had been asked for this exact version already).
    Verify(Option<Intent>),
}

/// Reads the mandatory checks of `ticket` for the version it has now and
/// moves the run on. Blocking store I/O.
pub fn settle(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    ticket: &str,
    now: u64,
) -> Result<Settled, String> {
    let mut engine = flow::open(store, resolved, run)?;
    let Some(found) = engine.state().ticket(ticket) else {
        return Err(format!("Run {run} has no ticket {ticket}."));
    };
    if found.status != Status::InReview {
        return Ok(Settled::Idle(format!(
            "Ticket {ticket} is {}.",
            found.status.column()
        )));
    }
    let unset: Vec<String> = found
        .spec
        .checks
        .iter()
        .filter(|c| c.mandatory && !resolved.test_commands.iter().any(|t| t.id == c.id))
        .map(|c| c.id.clone())
        .collect();
    if engine.state().phase == Some(Phase::Implementation) {
        engine.advance(Phase::Checks, now)?;
    }
    if !unset.is_empty() {
        return Ok(Settled::NeedsCommand(unset));
    }
    match engine
        .checks_gate(ticket)
        .ok_or_else(|| format!("Run {run} has no ticket {ticket}."))?
    {
        ChecksGate::Pending(ids) => Ok(Settled::Waiting(ids)),
        ChecksGate::Failed(failed) => {
            let why = failed
                .iter()
                .map(|(check, outcome, why)| format!("{check} {}: {why}", outcome.label()))
                .collect::<Vec<_>>()
                .join("; ");
            engine.fail_attempt(
                ticket,
                &format!("mandatory checks did not pass ({why})"),
                now,
            )?;
            let next = engine.schedule(now)?;
            Ok(Settled::Retry { why, next })
        }
        ChecksGate::Passed => {
            if engine.state().phase == Some(Phase::Checks) {
                engine.advance(Phase::Verification, now)?;
            }
            Ok(Settled::Verify(engine.request_verification(ticket, now)?))
        }
    }
}

/// What the app does after the user answered an escalated ticket.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resolution {
    /// The answer was recorded before: nothing is done again.
    pub repeated: bool,
    /// Chats to start (a retry dispatches the ticket again).
    pub next: Vec<Intent>,
    /// Chats to stop.
    pub stops: Vec<Intent>,
    /// The ticket's mandatory checks are to run now (the verifier follows
    /// when they pass, through [`settle`]).
    pub check: bool,
}

/// The user's answer to an escalated ticket (`escalated_at` names which
/// escalation it answers). A retry grants a new attempt budget; "resolved"
/// hands in the version on disk now and asks for its mandatory checks; a
/// cancel gives the ticket up. The decision is an event of the run, recorded
/// once. Blocking store and file I/O.
pub fn resolve(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    ticket: &str,
    escalated_at: u64,
    decision: Decision,
    now: u64,
) -> Result<Resolution, String> {
    let mut engine = flow::open(store, resolved, run)?;
    // What is on disk now is the version to check: read first, so a project
    // that cannot be read changes nothing.
    let fresh = if decision == Decision::Verify {
        let found = engine
            .state()
            .ticket(ticket)
            .ok_or_else(|| format!("Run {run} has no ticket {ticket}."))?;
        let project = PathBuf::from(&engine.state().project);
        Some(fingerprint(&project, &found.spec, &resolved.test_commands)?)
    } else {
        None
    };
    let done = engine.resolve_escalation(ticket, escalated_at, decision, now)?;
    if done.repeated {
        return Ok(Resolution {
            repeated: true,
            ..Resolution::default()
        });
    }
    let mut check = false;
    if let Some(fresh) = fresh {
        engine.submit(ticket, fresh, now)?;
        check = true;
    }
    Ok(Resolution {
        repeated: false,
        next: done.next,
        stops: done.stops,
        check,
    })
}

/// Checks to run again for one ticket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rerun {
    pub ticket: String,
    pub checks: Vec<String>,
    /// Run even where an unchanged earlier pass could be reused: the impact
    /// is unknown, so nothing may be assumed.
    pub force: bool,
    pub why: String,
}

/// A change was reported: whatever it touches is invalidated (with its
/// dependents) and the tickets still in review get their new version
/// submitted, so their checks can run again. Blocking store and file I/O.
pub fn recheck(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    impact: Impact,
    now: u64,
) -> Result<Vec<Rerun>, String> {
    let mut engine = flow::open(store, resolved, run)?;
    let invalidated = engine.invalidate(impact, now)?;
    reruns(&mut engine, resolved, &invalidated, now)
}

/// What was verified still stands although its inputs moved on, because the
/// run itself already vouched for them as they are now:
/// - documents: the Librarian reconciled them and step 13 checked them;
/// - test configuration: a ticket verified later passed the same checks on
///   exactly these files (one test command often reads the whole source);
/// - code and lock files: every file that changed belongs to a ticket that
///   was verified later, on exactly the files there are now. Tickets of one
///   plan often work in the same folder, one after the other.
fn still_stands(
    engine: &Engine<&Store>,
    project: &Path,
    id: &str,
    old: &Fingerprints,
    fresh: &Fingerprints,
    commands: &[TestCommand],
) -> bool {
    let state = engine.state();
    let reconciled = |name: &str| {
        state.docs.as_ref().is_some_and(|docs| {
            docs.files.iter().any(|f| f == name)
                && super::docs::fingerprint(project, &docs.files) == docs.fingerprint
        })
    };
    // Verified after this one, and nothing under its scope moved since.
    let later: Vec<&TicketSpec> = state
        .tickets
        .iter()
        .filter(|t| t.id() != id && t.status == Status::Done && builds_on(state, t.id(), id))
        .filter(|t| {
            t.fingerprints.as_ref().is_some_and(|f| {
                fingerprint(project, &t.spec, commands)
                    .is_ok_and(|now| now.code == f.code && now.dependencies == f.dependencies)
                    || only_documents_moved(project, t, &reconciled)
            })
        })
        .map(|t| &t.spec)
        .collect();
    fresh.changed(old).into_iter().all(|what| match what {
        "documents" => old
            .documents
            .keys()
            .chain(fresh.documents.keys())
            .filter(|name| old.documents.get(*name) != fresh.documents.get(*name))
            .all(|name| reconciled(name)),
        "test configuration" => state.tickets.iter().any(|t| {
            t.id() != id
                && t.status == Status::Done
                && t.fingerprints
                    .as_ref()
                    .is_some_and(|f| f.test_config == fresh.test_config)
                && matches!(engine.checks_gate(t.id()), Some(ChecksGate::Passed))
        }),
        "code" => {
            let Some(ticket) = state.ticket(id) else {
                return false;
            };
            if only_documents_moved(project, ticket, &reconciled) {
                return true;
            }
            let changed = moved_files(project, ticket);
            match changed {
                Some(files) => files.iter().all(|file| {
                    reconciled(file) || later.iter().any(|spec| covers(project, &spec.scope, file))
                }),
                // No listing: the whole scope has to be the later ticket's.
                None => ticket
                    .spec
                    .scope
                    .iter()
                    .all(|path| later.iter().any(|spec| covers(project, &spec.scope, path))),
            }
        }
        "dependencies" => !later.is_empty(),
        _ => false,
    })
}

fn covers(project: &Path, scope: &[String], path: &str) -> bool {
    crate::orchestration::outside_scope(project, scope, &[path.to_string()]).is_empty()
}

/// `id` depends on `on`, directly or further down.
fn builds_on(state: &super::engine::State, id: &str, on: &str) -> bool {
    let direct = state
        .ticket(id)
        .map(|t| t.spec.depends_on.clone())
        .unwrap_or_default();
    direct.iter().any(|d| d == on)
        || super::context::indirect(&direct, |d| {
            state.ticket(d).map(|t| t.spec.depends_on.as_slice())
        })
        .iter()
        .any(|d| d == on)
}

/// The files of a ticket's scope that differ from the listing it handed in;
/// `None` when either side has no listing to compare.
fn moved_files(project: &Path, ticket: &super::ticket::Ticket) -> Option<Vec<String>> {
    let before = &ticket.handover.as_ref()?.files;
    let now = scope_files(project, &ticket.spec.scope);
    if before.is_empty() || now.is_empty() {
        return None;
    }
    let ignored = Ignored::of(project);
    Some(
        before
            .keys()
            .chain(now.keys())
            .filter(|f| before.get(*f) != now.get(*f))
            // A listing from before build outputs were left out.
            .filter(|f| !ignored.covers(f))
            .cloned()
            .collect(),
    )
}

/// The only files that moved are documents the Librarian reconciled, or
/// nothing that counts did.
fn only_documents_moved(
    project: &Path,
    ticket: &super::ticket::Ticket,
    reconciled: &impl Fn(&str) -> bool,
) -> bool {
    moved_files(project, ticket).is_some_and(|files| files.iter().all(|f| reconciled(f)))
}

/// Compares every submitted ticket with what is on disk now; a ticket whose
/// scope, code, dependencies or test configuration differ is invalidated. If
/// the files cannot be fingerprinted the impact is unknown and everything is.
pub fn rescan(
    store: &Store,
    resolved: &Resolved,
    run: &str,
    now: u64,
) -> Result<Vec<Rerun>, String> {
    let mut engine = flow::open(store, resolved, run)?;
    let project = PathBuf::from(&engine.state().project);
    let mut invalidated = Vec::new();
    let mut unknown = None;
    let candidates: Vec<(String, Fingerprints, TicketSpec)> = engine
        .state()
        .tickets
        .iter()
        .filter(|t| matches!(t.status, Status::InReview | Status::Done))
        .filter_map(|t| Some((t.id().to_string(), t.fingerprints.clone()?, t.spec.clone())))
        .collect();
    for (id, old, spec) in candidates {
        match fingerprint(&project, &spec, &resolved.test_commands) {
            Ok(fresh)
                if still_stands(
                    &engine,
                    &project,
                    &id,
                    &old,
                    &fresh,
                    &resolved.test_commands,
                ) => {}
            Ok(fresh) => invalidated.extend(engine.invalidate(
                Impact::Ticket {
                    id,
                    fingerprints: fresh,
                },
                now,
            )?),
            Err(why) => unknown = Some(why),
        }
    }
    if let Some(why) = unknown {
        invalidated.extend(engine.invalidate(Impact::Undeterminable(why), now)?);
    }
    reruns(&mut engine, resolved, &invalidated, now)
}

pub(super) fn reruns(
    engine: &mut Engine<&Store>,
    resolved: &Resolved,
    invalidated: &[Invalidation],
    now: u64,
) -> Result<Vec<Rerun>, String> {
    let project = PathBuf::from(&engine.state().project);
    let mut out: Vec<Rerun> = Vec::new();
    for inv in invalidated {
        let Some(ticket) = engine.state().ticket(&inv.ticket) else {
            continue;
        };
        // Only a ticket that was handed in has a version to check again; one
        // still being written is checked when its implementer hands it in.
        if ticket.status != Status::InReview || out.iter().any(|r| r.ticket == inv.ticket) {
            continue;
        }
        let spec = ticket.spec.clone();
        if ticket.fingerprints.is_none() {
            // The new version is whatever is on disk now.
            match fingerprint(&project, &spec, &resolved.test_commands) {
                Ok(fresh) => engine.submit(&inv.ticket, fresh, now)?,
                // Not silently: the ticket would wait in review for good.
                Err(why) => {
                    if ticket.escalation.is_none() {
                        let reason = format!("The work cannot be read: {why}.");
                        engine.escalate(&inv.ticket, &reason, now)?;
                    }
                    continue;
                }
            }
        }
        out.push(Rerun {
            ticket: inv.ticket.clone(),
            checks: spec.checks.iter().map(|c| c.id.clone()).collect(),
            force: matches!(inv.reason, Reason::Undeterminable { .. }),
            why: inv.reason.describe(),
        });
    }
    Ok(out)
}

/// What a ticket's version is, from the project's files: its scope, the
/// content under that scope, the lock files, and the test commands (with the
/// content of their declared inputs). An error says why the impact of a
/// change could not be told.
pub fn fingerprint(
    project: &Path,
    spec: &TicketSpec,
    commands: &[TestCommand],
) -> Result<Fingerprints, String> {
    let mut budget = Budget::of(project);
    let mut scope = spec.scope.clone();
    scope.sort();
    let code = tree_hash(project, &scope, &mut budget, None)?;
    let locks: Vec<String> = LOCKFILES
        .iter()
        .filter(|f| project.join(f).is_file())
        .map(|f| (*f).to_string())
        .collect();
    let dependencies = tree_hash(project, &locks, &mut budget, None)?;
    let mut parts = Vec::new();
    let mut documents = BTreeMap::new();
    for check in &spec.checks {
        if let Some(command) = commands.iter().find(|c| c.id == check.id) {
            let mut inputs = command.inputs.clone();
            inputs.sort();
            parts.push(format!(
                "{}\0{}\0{}",
                command.id,
                command.command,
                tree_hash(project, &inputs, &mut budget, Some(&mut documents))?
            ));
        } else {
            parts.push(format!("{}\0no command", check.id));
        }
    }
    Ok(Fingerprints {
        scope: super::sha256(scope.join("\n").as_bytes()),
        code,
        dependencies,
        test_config: super::sha256(parts.join("\n").as_bytes()),
        documents,
    })
}

/// Most files a version's listing keeps; a larger scope is not listed.
const LISTED_FILES: usize = 400;

/// The files of a ticket's scope with a short hash of each, so a later attempt
/// can be told which files changed. Empty when the scope is too large to list
/// or cannot be read: then no diff is offered, never a wrong one.
pub fn scope_files(project: &Path, scope: &[String]) -> BTreeMap<String, String> {
    let mut budget = Budget::of(project);
    let mut out = BTreeMap::new();
    for rel in scope {
        if !super::docs::relative_inside(Path::new(rel)) {
            return BTreeMap::new();
        }
        let path = project.join(rel.trim_end_matches('/'));
        let mut files = Vec::new();
        if path.exists() && walk(&path, &mut files, &mut budget).is_err() {
            return BTreeMap::new();
        }
        for file in files {
            let Ok(bytes) = std::fs::read(&file) else {
                return BTreeMap::new();
            };
            let name = file.strip_prefix(project).unwrap_or(&file);
            out.insert(
                crate::scm::path_to_js(name),
                super::retry::short_hash(&bytes),
            );
            if out.len() > LISTED_FILES {
                return BTreeMap::new();
            }
        }
    }
    out
}

#[derive(Default)]
struct Budget {
    /// The project's real path: a link may be followed only inside it.
    root: PathBuf,
    /// Links met on the way that are not followed, with where they lead.
    links: Vec<String>,
    files: usize,
    bytes: u64,
    ignored: Ignored,
}
impl Budget {
    fn of(project: &Path) -> Self {
        Self {
            ignored: Ignored::of(project),
            root: project
                .canonicalize()
                .unwrap_or_else(|_| project.to_path_buf()),
            ..Self::default()
        }
    }
}

/// One hash of every file under `paths`. With `documents`, the Markdown files
/// go there instead, each with its own hash.
fn tree_hash(
    root: &Path,
    paths: &[String],
    budget: &mut Budget,
    mut documents: Option<&mut BTreeMap<String, String>>,
) -> Result<String, String> {
    let mut parts = Vec::new();
    for rel in paths {
        // Scopes are validated project-relative paths; a bad one is unknown impact.
        if !super::docs::relative_inside(Path::new(rel)) {
            return Err(format!("{rel} is outside the project"));
        }
        let path = root.join(rel.trim_end_matches('/'));
        if !path.exists() {
            parts.push(format!("missing\0{rel}"));
            continue;
        }
        let mut files = Vec::new();
        walk(&path, &mut files, budget)?;
        files.sort();
        budget.links.sort();
        parts.append(&mut budget.links);
        for file in files {
            let hash = std::fs::read(&file)
                .map(|b| super::sha256(&b))
                .map_err(|e| format!("{} could not be read: {e}", file.display()))?;
            let name = crate::scm::path_to_js(file.strip_prefix(root).unwrap_or(&file));
            match documents.as_deref_mut() {
                Some(documents) if name.to_lowercase().ends_with(".md") => {
                    documents.insert(name, hash);
                }
                _ => parts.push(format!("file\0{name}\0{hash}")),
            }
        }
    }
    Ok(super::sha256(parts.join("\n").as_bytes()))
}

fn walk(path: &Path, out: &mut Vec<PathBuf>, budget: &mut Budget) -> Result<(), String> {
    let mut meta = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if meta.is_symlink() {
        let target = match path.canonicalize() {
            Ok(target) => target,
            // A link to nothing holds nothing.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(format!("{} could not be followed: {e}", path.display())),
        };
        if !target.starts_with(&budget.root) {
            return Err(format!("{} links outside the project", path.display()));
        }
        let holds = path.parent().and_then(|p| p.canonicalize().ok());
        if holds.is_some_and(|p| p.starts_with(&target)) {
            return Err(format!(
                "{} links to a folder that holds it",
                path.display()
            ));
        }
        if target
            .file_name()
            .is_some_and(|n| SKIP_DIRS.contains(&n.to_string_lossy().as_ref()))
        {
            return Ok(());
        }
        meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    }
    if meta.is_file() {
        budget.files += 1;
        budget.bytes += meta.len();
        if budget.files > MAX_FILES || budget.bytes > MAX_BYTES {
            return Err("the scope is too large to fingerprint".into());
        }
        out.push(path.to_path_buf());
    } else if meta.is_dir() {
        if path
            .file_name()
            .is_some_and(|n| SKIP_DIRS.contains(&n.to_string_lossy().as_ref()))
        {
            return Ok(());
        }
        for entry in std::fs::read_dir(path)
            .map_err(|e| e.to_string())?
            .flatten()
        {
            // A path the ticket names itself is always read.
            if budget.ignored.skips(&entry.path()) {
                continue;
            }
            let path = entry.path();
            // A link out of the project (Nix's `result`) or to a folder that
            // holds it counts by where it leads, not by what is there.
            let link = entry.file_type().is_ok_and(|kind| kind.is_symlink());
            if let Some(target) = path.canonicalize().ok().filter(|_| link) {
                let holds = path.parent().and_then(|p| p.canonicalize().ok());
                if !target.starts_with(&budget.root)
                    || holds.is_some_and(|p| p.starts_with(&target))
                {
                    let leads = format!("link\0{}\0{}", path.display(), target.display());
                    budget.links.push(leads);
                    continue;
                }
            }
            walk(&path, out, budget)?;
        }
    }
    Ok(())
}
