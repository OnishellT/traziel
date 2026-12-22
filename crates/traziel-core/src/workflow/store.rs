//! Persistence through the existing settings store (`Store::setting` /
//! `save_setting`) as serde JSON. Only `workflow-*` keys are written; model,
//! provider and credential settings are never read or touched.
use super::contract::{ApprovalLog, Contract, DeclineLog, Request};
use super::settings::{Global, Project};
use super::template::Library;
use crate::store::Store;
use serde::{de::DeserializeOwned, Serialize};
use std::path::Path;

pub const GLOBAL_KEY: &str = "workflow-settings:global";
pub const PROJECT_PREFIX: &str = "workflow-settings:project:";
const FACTS_PREFIX: &str = "workflow-facts:";
const SEEN_PREFIX: &str = "workflow-seen:";
pub const TEMPLATES_KEY: &str = "workflow-templates";

pub fn project_key(project: &Path) -> String {
    record_key(PROJECT_PREFIX, project)
}
/// Where a project's record is written: under its real path.
pub(super) fn record_key(prefix: &str, project: &Path) -> String {
    let path = std::fs::canonicalize(project).unwrap_or_else(|_| project.to_path_buf());
    format!("{prefix}{}", path.display())
}
/// A project's record. One that moved and left a link behind still has it
/// under the path the link has now, until it is next written.
pub(super) fn record(
    store: &Store,
    prefix: &str,
    project: &Path,
) -> Result<Option<String>, String> {
    match store.setting(&record_key(prefix, project))? {
        Some(value) => Ok(Some(value)),
        None => store.setting(&format!("{prefix}{}", project.display())),
    }
}
/// `None` when the project has no such record yet.
pub(super) fn load_record<T: DeserializeOwned>(
    store: &Store,
    prefix: &str,
    project: &Path,
) -> Result<Option<T>, String> {
    record(store, prefix, project)?
        .map(|v| {
            serde_json::from_str(&v)
                .map_err(|e| format!("Cannot read {prefix}{}: {e}", project.display()))
        })
        .transpose()
}
fn request_key(id: &str) -> String {
    format!("workflow-request:{id}")
}
fn contract_key(request_id: &str, version: u32) -> String {
    format!("workflow-contract:{request_id}:{version}")
}
fn approvals_key(request_id: &str) -> String {
    format!("workflow-approvals:{request_id}")
}
fn declines_key(request_id: &str) -> String {
    format!("workflow-declines:{request_id}")
}

fn load<T: DeserializeOwned + Default>(store: &Store, key: &str) -> Result<T, String> {
    load_opt(store, key).map(Option::unwrap_or_default)
}
fn load_opt<T: DeserializeOwned>(store: &Store, key: &str) -> Result<Option<T>, String> {
    store
        .setting(key)?
        .map(|v| serde_json::from_str(&v).map_err(|e| format!("Cannot read {key}: {e}")))
        .transpose()
}
fn save<T: Serialize>(store: &Store, key: &str, value: &T) -> Result<(), String> {
    let json = serde_json::to_string(value).map_err(|e| e.to_string())?;
    store.save_setting(key, &json)
}
/// Write-once records: an identical rewrite is a no-op, anything else is refused.
fn save_once<T: Serialize>(store: &Store, key: &str, value: &T) -> Result<(), String> {
    let json = serde_json::to_string(value).map_err(|e| e.to_string())?;
    match store.setting(key)? {
        Some(existing) if existing == json => Ok(()),
        Some(_) => Err(format!("{key} is immutable")),
        None => store.save_setting(key, &json),
    }
}

pub fn global(store: &Store) -> Result<Global, String> {
    load(store, GLOBAL_KEY)
}
pub fn save_global(store: &Store, global: &Global) -> Result<(), String> {
    let errors = global.shared.validate();
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    save(store, GLOBAL_KEY, global)
}
pub fn project(store: &Store, project: &Path) -> Result<Project, String> {
    load_record(store, PROJECT_PREFIX, project).map(Option::unwrap_or_default)
}
pub fn save_project(store: &Store, path: &Path, project: &Project) -> Result<(), String> {
    let errors = project.validate();
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    save(store, &project_key(path), project)
}

pub fn templates(store: &Store) -> Result<Library, String> {
    load(store, TEMPLATES_KEY)
}
pub fn save_templates(store: &Store, library: &Library) -> Result<(), String> {
    if let Some(bad) = library.versions().iter().find(|t| !t.verify()) {
        return Err(format!(
            "template {} v{} does not match its hash",
            bad.id, bad.version
        ));
    }
    save(store, TEMPLATES_KEY, library)
}

pub fn save_request(store: &Store, request: &Request) -> Result<(), String> {
    save_once(store, &request_key(request.id()), request)
}
pub fn request(store: &Store, id: &str) -> Result<Option<Request>, String> {
    load_opt(store, &request_key(id))
}
pub fn save_contract(store: &Store, contract: &Contract) -> Result<(), String> {
    if !contract.verify() {
        return Err("the contract does not match its hash".into());
    }
    save_once(
        store,
        &contract_key(contract.request_id(), contract.version()),
        contract,
    )
}
/// Every stored version, oldest first; a tampered version is an error.
pub fn contracts(store: &Store, request_id: &str) -> Result<Vec<Contract>, String> {
    let mut out = Vec::new();
    for version in 1.. {
        let Some(contract) = load_opt::<Contract>(store, &contract_key(request_id, version))?
        else {
            break;
        };
        if !contract.verify() {
            return Err(format!("contract v{version} does not match its hash"));
        }
        out.push(contract);
    }
    Ok(out)
}
pub fn approvals(store: &Store, request_id: &str) -> Result<ApprovalLog, String> {
    load(store, &approvals_key(request_id))
}
/// Appends one approval of `contract` (which must already be stored).
/// The contract record itself is never rewritten.
pub fn record_approval(
    store: &Store,
    contract: &Contract,
    role: super::contract::ApprovalRole,
    identity: &str,
    at: u64,
) -> Result<ApprovalLog, String> {
    let stored = load_opt::<Contract>(
        store,
        &contract_key(contract.request_id(), contract.version()),
    )?;
    if stored.as_ref() != Some(contract) {
        return Err("approve a stored contract version".into());
    }
    let mut log = approvals(store, contract.request_id())?;
    log.approve(contract, role, identity, at)?;
    save(store, &approvals_key(contract.request_id()), &log)?;
    Ok(log)
}

pub fn declines(store: &Store, request_id: &str) -> Result<DeclineLog, String> {
    load(store, &declines_key(request_id))
}
/// Appends the user's refusal of `contract` (already stored) to its own log:
/// neither the contract nor the approvals are rewritten.
pub fn record_decline(
    store: &Store,
    contract: &Contract,
    identity: &str,
    reason: Option<&str>,
    at: u64,
) -> Result<DeclineLog, String> {
    let stored = load_opt::<Contract>(
        store,
        &contract_key(contract.request_id(), contract.version()),
    )?;
    if stored.as_ref() != Some(contract) {
        return Err("decline a stored contract version".into());
    }
    let mut log = declines(store, contract.request_id())?;
    log.decline(contract, identity, reason, at)?;
    save(store, &declines_key(contract.request_id()), &log)?;
    Ok(log)
}

/// Appends the reviewer's PASS or FAIL for `contract` (already stored). A FAIL
/// needs its report; the author is refused like any other approver.
pub fn record_review(
    store: &Store,
    contract: &Contract,
    identity: &str,
    decision: super::contract::Decision,
    report: &str,
    back: &[super::contract::BackTranslation],
    at: u64,
) -> Result<ApprovalLog, String> {
    let stored = load_opt::<Contract>(
        store,
        &contract_key(contract.request_id(), contract.version()),
    )?;
    if stored.as_ref() != Some(contract) {
        return Err("review a stored contract version".into());
    }
    let mut log = approvals(store, contract.request_id())?;
    log.review_with(contract, identity, decision, report, back, at)?;
    save(store, &approvals_key(contract.request_id()), &log)?;
    Ok(log)
}

/// Which chat did an action: `workflow-session:<run>:<key>` holds the session
/// id and `workflow-session-of:<id>` the run and key, written together right
/// after the chat is created, so a restart finds it instead of making another.
pub fn tag_session(store: &Store, run: &str, key: &str, session: i64) -> Result<(), String> {
    store.save_setting(
        &format!("workflow-session:{run}:{key}"),
        &session.to_string(),
    )?;
    store.save_setting(
        &format!("workflow-session-of:{session}"),
        &format!("{run}\n{key}"),
    )
}
pub fn session_for(store: &Store, run: &str, key: &str) -> Result<Option<i64>, String> {
    Ok(store
        .setting(&format!("workflow-session:{run}:{key}"))?
        .and_then(|v| v.parse().ok()))
}
/// `(run, key)` of the action a chat was created for.
pub fn session_action(store: &Store, session: i64) -> Result<Option<(String, String)>, String> {
    Ok(store
        .setting(&format!("workflow-session-of:{session}"))?
        .and_then(|v| {
            v.split_once('\n')
                .map(|(r, k)| (r.to_owned(), k.to_owned()))
        }))
}
/// The run a lead chat started, if any.
pub fn lead_run(store: &Store, session: i64) -> Result<Option<String>, String> {
    store.setting(&format!("workflow-lead:{session}"))
}
/// The chat that started a run.
pub fn lead_of(store: &Store, run: &str) -> Result<Option<i64>, String> {
    Ok(store
        .settings_with_prefix("workflow-lead:")?
        .into_iter()
        .find(|(_, r)| r == run)
        .map(|(id, _)| id))
}
pub fn bind_lead(store: &Store, session: i64, run: &str) -> Result<(), String> {
    store.save_setting(&format!("workflow-lead:{session}"), run)
}

/// What earlier runs of the project recorded (tests seen, decisions taken).
pub fn facts(store: &Store, project: &Path) -> Result<super::facts::Facts, String> {
    load_record(store, FACTS_PREFIX, project).map(Option::unwrap_or_default)
}
/// Writes only when something changed: a check run that learned nothing new
/// does not rewrite the record.
pub fn save_facts(
    store: &Store,
    project: &Path,
    facts: &super::facts::Facts,
) -> Result<(), String> {
    let key = record_key(FACTS_PREFIX, project);
    let json = serde_json::to_string(facts).map_err(|e| e.to_string())?;
    if store.setting(&key)?.as_deref() == Some(json.as_str()) {
        return Ok(());
    }
    store.save_setting(&key, &json)
}

/// The last event sequence of the project's runs the user has been shown
/// (the event table counts across runs); `None` before the first time.
pub fn seen(store: &Store, project: &Path) -> Result<Option<u64>, String> {
    Ok(record(store, SEEN_PREFIX, project)?.and_then(|v| v.trim().parse().ok()))
}
/// Moves the marker forward, never back.
pub fn save_seen(store: &Store, project: &Path, seq: u64) -> Result<(), String> {
    if seen(store, project)?.is_some_and(|s| s >= seq) {
        return Ok(());
    }
    store.save_setting(&record_key(SEEN_PREFIX, project), &seq.to_string())
}
