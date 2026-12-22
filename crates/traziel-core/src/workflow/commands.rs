//! The project's commands against the checks a contract asks for: which check
//! decides which ticket, what still has no command, and what happens when the
//! user allows one. Only a command the user configured or allowed ever runs.
use super::engine::{Engine, Impact, State};
use super::log::EventLog;
use super::pipeline::{self, Rerun};
use super::proof::{self, Missing, Task};
use super::settings::{Resolved, TestCommand};
use super::ticket::{CheckSpec, Status, Ticket};
use super::{flow, formal, store};
use crate::store::Store;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn live(state: &State) -> Vec<&Ticket> {
    state
        .tickets
        .iter()
        .filter(|t| t.status != Status::Cancelled)
        .collect()
}

fn tasks<'a>(tickets: &[&'a Ticket]) -> Vec<Task<'a>> {
    tickets
        .iter()
        .map(|t| Task {
            id: t.id(),
            depends_on: &t.spec.depends_on,
            requirements: &t.spec.requirements,
        })
        .collect()
}

fn rules(project: &Path) -> Vec<String> {
    formal::load_rules(project)
        .unwrap_or_default()
        .into_iter()
        .map(|r| r.id)
        .collect()
}

/// Reads the contract's check texts with the project's commands and records
/// what each one is. Changes no ticket.
pub fn read_proofs<L: EventLog>(
    engine: &mut Engine<L>,
    commands: &[TestCommand],
    now: u64,
) -> Result<(), String> {
    let state = engine.state();
    let rules = rules(Path::new(&state.project));
    let proofs: BTreeMap<_, _> = state
        .coverage
        .iter()
        .flat_map(|c| &c.checks)
        .filter(|t| !t.trim().is_empty())
        .map(|t| (t.clone(), proof::classify(t, commands, &rules)))
        .collect();
    if proofs.is_empty() {
        return Ok(());
    }
    engine.plan_proofs(proofs, now)
}

/// Gives every ticket the checks that decide it. A ticket nobody started
/// takes the plan as it is; one with work behind it only gains the checks it
/// lacked, and a finished one only those that can run.
pub fn assign<L: EventLog>(
    engine: &mut Engine<L>,
    commands: &[TestCommand],
    now: u64,
) -> Result<(), String> {
    read_proofs(engine, commands, now)?;
    let state = engine.state();
    let tickets = live(state);
    let planned = proof::assign(
        &tasks(&tickets),
        &state.coverage,
        |text| state.proof_of(text),
        commands,
    );
    let runs = |id: &str| commands.iter().any(|c| c.id == id);
    let mut changes: Vec<(String, Vec<CheckSpec>)> = Vec::new();
    for t in tickets {
        let wanted = planned.get(t.id()).cloned().unwrap_or_default();
        let fresh = t.attempts == 0 && t.fingerprints.is_none();
        let checks = if fresh {
            wanted
        } else {
            let mut checks: Vec<CheckSpec> = t
                .spec
                .checks
                .iter()
                .filter(|c| runs(&c.id) || wanted.iter().any(|w| w.id == c.id))
                .cloned()
                .collect();
            for check in wanted {
                let known = checks.iter().any(|c| c.id == check.id);
                if !known && (t.status != Status::Done || runs(&check.id)) {
                    checks.push(check);
                }
            }
            checks
        };
        if checks != t.spec.checks {
            changes.push((t.id().into(), checks));
        }
    }
    for (id, checks) in changes {
        engine.plan_checks(&id, checks, now)?;
    }
    Ok(())
}

/// [`assign`] on a run that already has work: the tickets whose checks
/// changed are open again, with what depends on them, and nothing else.
/// Returns the checks to run. Blocking store and file I/O.
pub fn sync(store: &Store, resolved: &Resolved, run: &str, now: u64) -> Result<Vec<Rerun>, String> {
    let mut engine = flow::open(store, resolved, run)?;
    assign(&mut engine, &resolved.test_commands, now)?;
    let project = PathBuf::from(&engine.state().project);
    let handed_in: Vec<_> = engine
        .state()
        .tickets
        .iter()
        .filter(|t| matches!(t.status, Status::InReview | Status::Done))
        .filter_map(|t| Some((t.id().to_string(), t.fingerprints.clone()?, t.spec.clone())))
        .collect();
    let mut invalidated = Vec::new();
    for (id, old, spec) in handed_in {
        // One unreadable scope does not stop the other tickets.
        let Ok(fresh) = pipeline::fingerprint(&project, &spec, &resolved.test_commands) else {
            continue;
        };
        if fresh.test_config != old.test_config {
            invalidated.extend(engine.invalidate(
                Impact::Ticket {
                    id,
                    fingerprints: fresh,
                },
                now,
            )?);
        }
    }
    pipeline::reruns(&mut engine, resolved, &invalidated, now)
}

/// The checks the approved contract asks for that have no command, with what
/// the project offers for each. Empty when nothing is missing or the run is
/// over. Reads the project's files.
pub fn missing(state: &State, commands: &[TestCommand]) -> Vec<Missing> {
    if state.approved_hash.is_none() || state.cancelled.is_some() || state.accepted_at.is_some() {
        return Vec::new();
    }
    let project = Path::new(&state.project);
    let tickets = live(state);
    let scopes: Vec<String> = tickets
        .iter()
        .flat_map(|t| t.spec.scope.iter().cloned())
        .collect();
    proof::missing(
        project,
        &tasks(&tickets),
        &scopes,
        &state.coverage,
        commands,
        &rules(project),
    )
}

/// The user allows these commands for the project: they are saved in its
/// settings and the run takes them up. Blocking store and file I/O.
pub fn allow(
    store: &Store,
    run: &str,
    commands: &[(String, String)],
    now: u64,
) -> Result<Vec<Rerun>, String> {
    let state = State::replay(run, &EventLog::load(store, run)?);
    if state.project.is_empty() {
        return Err(format!("Run {run} has no events."));
    }
    let project = PathBuf::from(&state.project);
    let mut settings = store::project(store, &project)?;
    for (id, command) in commands {
        let command = proof::valid_command(command)?;
        match settings.test_commands.iter().find(|c| &c.id == id) {
            Some(known) if known.command == command => {}
            Some(known) => {
                return Err(format!(
                    "The project already runs `{}` as {id}; change it in Settings.",
                    known.command
                ));
            }
            None => settings.test_commands.push(TestCommand {
                id: id.clone(),
                command,
                mandatory: true,
                inputs: Vec::new(),
            }),
        }
    }
    store::save_project(store, &project, &settings)?;
    sync(store, &flow::resolved(store, &project)?, run, now)
}
