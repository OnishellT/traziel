//! What changed in the project outside the tickets' scopes while a run
//! worked. A run may share the folder with other sessions, so a change there
//! says that something changed, not who changed it. The state before the
//! first ticket is kept in the run's folder; the edits this run's own chats
//! made outside their scope are kept next to it, and those are the only ones
//! attributed to the run.
use super::engine::State;
use super::ticket::Status;
use crate::orchestration::outside_scope;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const MAX_FILES: usize = 4000;
const SHOWN: usize = 12;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    head: String,
    /// Changed or untracked files at the start, with their content's hash.
    files: BTreeMap<String, String>,
    /// Files outside their scope that this run's chats edited.
    #[serde(default)]
    edited: BTreeSet<String>,
}

/// The comparison, for the reviewer and the delivery.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outside {
    /// Changed outside every scope since the run started, and edited by it.
    pub ours: Vec<String>,
    /// Changed outside every scope; this run has no record of doing it.
    pub others: Vec<String>,
    /// The checked-out commit is another one.
    pub head_moved: bool,
}
impl Outside {
    pub fn is_clean(&self) -> bool {
        self.ours.is_empty() && self.others.is_empty() && !self.head_moved
    }
    pub fn describe(&self) -> String {
        if self.is_clean() {
            return "Outside the tickets' scopes nothing changed since the work started (compared with the state kept before the first ticket).".into();
        }
        let list = |files: &[String]| {
            let more = files.len().saturating_sub(SHOWN);
            format!(
                "{}{}",
                files
                    .iter()
                    .take(SHOWN)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", "),
                if more > 0 {
                    format!(" (+{more} more)")
                } else {
                    String::new()
                }
            )
        };
        let mut out =
            vec!["Changes outside the tickets' scopes since the work started:".to_string()];
        if !self.ours.is_empty() {
            out.push(format!(
                "- edited by this run's own chats: {}",
                list(&self.ours)
            ));
        }
        if !self.others.is_empty() {
            out.push(format!(
                "- changed with no record of this run doing it (another session or program may have): {}",
                list(&self.others)
            ));
        }
        if self.head_moved {
            out.push("- the checked-out commit is another one".into());
        }
        out.push("That something changed there is a fact; who did it is only known for this run's own edits.".into());
        out.join("\n")
    }
}

fn path(data_dir: &Path, run: &str) -> PathBuf {
    super::checks::run_dir(data_dir, run).join("outside.json")
}
fn read(data_dir: &Path, run: &str) -> Option<Record> {
    serde_json::from_slice(&std::fs::read(path(data_dir, run)).ok()?).ok()
}
fn write(data_dir: &Path, run: &str, record: &Record) {
    let path = path(data_dir, run);
    if let (Some(dir), Ok(text)) = (path.parent(), serde_json::to_vec(record)) {
        let _ = std::fs::create_dir_all(dir).and_then(|()| std::fs::write(&path, text));
    }
}

pub(super) fn git(project: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(project)
        .args(["-c", "core.quotepath=off", "-c", "core.fsmonitor=false"])
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout)
}

/// The project's changed and untracked files as git sees them, relative to
/// the project. `None` without git, or with more files than are worth reading.
fn now(project: &Path) -> Option<(String, BTreeMap<String, String>)> {
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).trim().to_string();
    let head = git(project, &["rev-parse", "HEAD"])
        .map(text)
        .unwrap_or_default();
    let prefix = text(git(project, &["rev-parse", "--show-prefix"])?);
    let listed = git(
        project,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "-uall",
            "--",
            ".",
        ],
    )?;
    let mut files = BTreeMap::new();
    for entry in listed.split(|b| *b == 0).filter(|e| e.len() > 3) {
        let name = String::from_utf8_lossy(&entry[3..]).to_string();
        let name = name.strip_prefix(&prefix).unwrap_or(&name).to_string();
        let hash = std::fs::read(project.join(&name))
            .map(|b| super::retry::short_hash(&b))
            .unwrap_or_else(|_| "deleted".into());
        files.insert(name, hash);
        if files.len() > MAX_FILES {
            return None;
        }
    }
    Some((head, files))
}

/// Keeps the state before the first ticket starts; once per run.
pub fn begin(data_dir: &Path, run: &str, project: &Path) {
    if path(data_dir, run).exists() {
        return;
    }
    if let Some((head, files)) = now(project) {
        write(
            data_dir,
            run,
            &Record {
                head,
                files,
                edited: BTreeSet::new(),
            },
        );
    }
}

/// This run's chats edited `files`, outside their ticket's scope.
pub fn edited(data_dir: &Path, run: &str, files: &[String]) {
    if files.is_empty() {
        return;
    }
    if let Some(mut record) = read(data_dir, run) {
        record.edited.extend(files.iter().cloned());
        write(data_dir, run, &record);
    }
}

/// Compares the project with the state kept at the start. `None` when none
/// was kept (a run from before this, or a folder without git): then nothing
/// can be said about it.
pub fn compare(data_dir: &Path, state: &State) -> Option<Outside> {
    let before = read(data_dir, &state.run)?;
    let project = Path::new(&state.project);
    let (head, files) = now(project)?;
    let scopes: Vec<String> = state
        .tickets
        .iter()
        .filter(|t| t.status != Status::Cancelled)
        .flat_map(|t| t.spec.scope.iter().cloned())
        .collect();
    let changed: Vec<String> = before
        .files
        .keys()
        .chain(files.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|name| before.files.get(*name) != files.get(*name))
        .cloned()
        .collect();
    let (ours, others) = outside_scope(project, &scopes, &changed)
        .into_iter()
        .partition(|f| before.edited.contains(f));
    Some(Outside {
        ours,
        others,
        head_moved: head != before.head,
    })
}
