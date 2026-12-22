//! Data of the task board: the project's local tasks (the user's own and the
//! tickets of its workflow runs), Jira issues read through a [`Source`], and
//! how all of them land in five columns. Jira stays the authority: nothing
//! here writes to Jira or copies its status into a local task, and the only
//! thing kept of it is a read cache (with the time it was fetched) so the
//! board still shows something offline.
use super::engine::State;
use super::settings::Role;
use super::store;
use super::ticket::{Status, Ticket};
use crate::store::Store;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// ----- columns -------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Column {
    Pending,
    InProgress,
    InReview,
    Blocked,
    Done,
}
impl Column {
    pub const ALL: [Self; 5] = [
        Self::Pending,
        Self::InProgress,
        Self::InReview,
        Self::Blocked,
        Self::Done,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::InProgress => "In progress",
            Self::InReview => "In review",
            Self::Blocked => "Blocked",
            Self::Done => "Done",
        }
    }
    /// A local ticket's column. A cancelled ticket leaves the board.
    pub fn of_status(status: Status) -> Option<Self> {
        match status {
            Status::Pending => Some(Self::Pending),
            Status::InProgress => Some(Self::InProgress),
            Status::InReview => Some(Self::InReview),
            Status::Blocked => Some(Self::Blocked),
            Status::Done => Some(Self::Done),
            Status::Cancelled => None,
        }
    }
    /// A Jira issue's column, by its status category. The original status is
    /// always shown beside it; nothing here decides what Jira's means.
    pub fn of_jira_category(category: &str) -> Self {
        match category {
            "indeterminate" => Self::InProgress,
            "done" => Self::Done,
            _ => Self::Pending,
        }
    }
}

// ----- the user's own tasks -------------------------------------------------

/// What a user can put on the board without a workflow run.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalTask {
    pub id: String,
    pub title: String,
    pub body: String,
    /// One of pending, in progress, in review, blocked, done.
    pub status: Option<Status>,
    pub assignee: String,
    pub depends_on: Vec<String>,
    pub files: Vec<String>,
    /// A Jira issue this task refers to. It only links; Jira's fields are
    /// never copied here.
    pub jira: Option<String>,
    /// The chat that works on it.
    pub session: Option<i64>,
    pub comments: Vec<LocalComment>,
    pub created_at: u64,
    pub updated_at: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalComment {
    pub text: String,
    pub at: u64,
}

/// The fields a create or an edit carries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskInput {
    pub title: String,
    pub body: String,
    pub status: Option<Status>,
    pub assignee: String,
    pub depends_on: Vec<String>,
    pub files: Vec<String>,
    pub jira: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tasks {
    pub tasks: Vec<LocalTask>,
    next: u32,
}

const MAX_TITLE: usize = 200;

fn clean(input: &TaskInput) -> Result<TaskInput, String> {
    let title = input.title.trim();
    if title.is_empty() {
        return Err("A task needs a title.".into());
    }
    if title.chars().count() > MAX_TITLE {
        return Err(format!("The title is longer than {MAX_TITLE} characters."));
    }
    let status = input.status.unwrap_or(Status::Pending);
    if matches!(status, Status::Cancelled) {
        return Err("Pick a column for the task.".into());
    }
    let files: Vec<String> = input
        .files
        .iter()
        .map(|f| f.trim().to_owned())
        .filter(|f| !f.is_empty())
        .collect();
    for file in &files {
        if !super::docs::relative_inside(Path::new(file)) {
            return Err(format!("`{file}` is not a path inside the project."));
        }
    }
    let jira = input
        .jira
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(|k| k.to_ascii_uppercase());
    if let Some(key) = jira.as_ref().filter(|k| !valid_key(k)) {
        return Err(format!("`{key}` is not a Jira issue key (like PROJ-12)."));
    }
    Ok(TaskInput {
        title: title.into(),
        body: input.body.trim().into(),
        status: Some(status),
        assignee: input.assignee.trim().into(),
        depends_on: input
            .depends_on
            .iter()
            .map(|d| d.trim().to_owned())
            .filter(|d| !d.is_empty())
            .collect(),
        files,
        jira,
    })
}

/// `ABC-123`: letters, digits and underscores, a dash, digits.
pub fn valid_key(key: &str) -> bool {
    let Some((project, number)) = key.rsplit_once('-') else {
        return false;
    };
    !project.is_empty()
        && project.starts_with(|c: char| c.is_ascii_alphabetic())
        && project
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !number.is_empty()
        && number.chars().all(|c| c.is_ascii_digit())
}

impl Tasks {
    pub fn get(&self, id: &str) -> Option<&LocalTask> {
        self.tasks.iter().find(|t| t.id == id)
    }
    fn known_dependencies(&self, ids: &[String], had: &[String]) -> Result<(), String> {
        match ids
            .iter()
            .find(|d| self.get(d).is_none() && !had.contains(d))
        {
            Some(unknown) => Err(format!("There is no task `{unknown}` to depend on.")),
            None => Ok(()),
        }
    }
    /// A new task; its id is never reused.
    pub fn create(&mut self, input: &TaskInput, now: u64) -> Result<String, String> {
        let input = clean(input)?;
        self.known_dependencies(&input.depends_on, &[])?;
        self.next += 1;
        let id = format!("L{}", self.next);
        self.tasks.push(LocalTask {
            id: id.clone(),
            title: input.title,
            body: input.body,
            status: input.status,
            assignee: input.assignee,
            depends_on: input.depends_on,
            files: input.files,
            jira: input.jira,
            session: None,
            comments: Vec::new(),
            created_at: now,
            updated_at: now,
        });
        Ok(id)
    }
    /// Edits the fields; the id, the chat and the comments stay.
    pub fn update(&mut self, id: &str, input: &TaskInput, now: u64) -> Result<(), String> {
        let input = clean(input)?;
        // Ones it already had may be gone by now; only new ones are judged.
        let had = self
            .get(id)
            .map(|t| t.depends_on.clone())
            .unwrap_or_default();
        self.known_dependencies(&input.depends_on, &had)?;
        let task = self
            .tasks
            .iter_mut()
            .find(|t| t.id == id)
            .ok_or("That task no longer exists.")?;
        task.title = input.title;
        task.body = input.body;
        task.status = input.status;
        task.assignee = input.assignee;
        task.depends_on = input.depends_on;
        task.files = input.files;
        task.jira = input.jira;
        task.updated_at = now;
        Ok(())
    }
    pub fn comment(&mut self, id: &str, text: &str, now: u64) -> Result<(), String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("A comment cannot be empty.".into());
        }
        let task = self
            .tasks
            .iter_mut()
            .find(|t| t.id == id)
            .ok_or("That task no longer exists.")?;
        task.comments.push(LocalComment {
            text: text.into(),
            at: now,
        });
        task.updated_at = now;
        Ok(())
    }
    pub fn link_session(&mut self, id: &str, session: i64) {
        if let Some(task) = self.tasks.iter_mut().find(|t| t.id == id) {
            task.session = Some(session);
        }
    }
}

const TASKS_PREFIX: &str = "workflow-board:";

pub fn load_tasks(store: &Store, project: &Path) -> Result<Tasks, String> {
    store::load_record(store, TASKS_PREFIX, project).map(Option::unwrap_or_default)
}
pub fn save_tasks(store: &Store, project: &Path, tasks: &Tasks) -> Result<(), String> {
    store.save_setting(
        &store::record_key(TASKS_PREFIX, project),
        &serde_json::to_string(tasks).map_err(|e| e.to_string())?,
    )
}
/// Loads, applies `change` and saves, so two edits cannot overwrite each other.
pub fn edit_tasks<T>(
    store: &Store,
    project: &Path,
    change: impl FnOnce(&mut Tasks) -> Result<T, String>,
) -> Result<T, String> {
    let mut tasks = load_tasks(store, project)?;
    let out = change(&mut tasks)?;
    save_tasks(store, project, &tasks)?;
    Ok(out)
}

/// The tickets of every run of `project`, with the run they belong to.
pub fn run_tickets(store: &Store, project: &str) -> Result<Vec<(String, Vec<Ticket>)>, String> {
    use super::log::EventLog;
    let mut out = Vec::new();
    for run in store.workflow_runs()? {
        let state = State::replay(&run, &EventLog::load(store, &run)?);
        if state.project == project && !state.tickets.is_empty() {
            out.push((run, state.tickets));
        }
    }
    Ok(out)
}

// ----- Jira, read only ------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub relation: String,
    pub key: String,
    pub title: String,
    pub status: String,
    pub done: bool,
    pub blocks_this: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Issue {
    pub key: String,
    pub title: String,
    /// Jira's own status name, shown as it is.
    pub status: String,
    /// Jira's status category: new, indeterminate or done.
    pub category: String,
    pub assignee: Option<String>,
    pub updated: String,
    pub url: String,
    pub labels: Vec<String>,
    pub links: Vec<Link>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub author: String,
    pub body: String,
    pub created: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IssueDetail {
    pub description: String,
    pub comments: Vec<Comment>,
    pub truncated: bool,
}

/// Where Jira's data comes from. There is no write here by design: a source
/// can only read, so nothing on the board can change an issue.
pub trait Source: Send + Sync {
    fn issues(&self, project_key: &str) -> Result<Vec<Issue>, String>;
    fn detail(&self, key: &str) -> Result<IssueDetail, String>;
}

/// The existing Jira connection (credentials stay in `jira-config.json`).
pub struct Live {
    pub data_dir: PathBuf,
}
impl Source for Live {
    fn issues(&self, project_key: &str) -> Result<Vec<Issue>, String> {
        use crate::inbox::jira;
        Ok(
            jira::jira_project_issues(self.data_dir.clone(), project_key, None)?
                .into_iter()
                .map(|b| Issue {
                    key: b.issue.identifier,
                    title: b.issue.title,
                    status: b.issue.state,
                    category: b.issue.state_type,
                    assignee: b.issue.assignees.into_iter().next().map(|a| a.login),
                    updated: b.issue.updated_at,
                    url: b.issue.url,
                    labels: b.issue.labels.into_iter().map(|l| l.name).collect(),
                    links: b
                        .links
                        .into_iter()
                        .map(|l| Link {
                            relation: l.relation,
                            key: l.key,
                            title: l.title,
                            status: l.status,
                            done: l.done,
                            blocks_this: l.blocks_this,
                        })
                        .collect(),
                })
                .collect(),
        )
    }
    fn detail(&self, key: &str) -> Result<IssueDetail, String> {
        use crate::inbox::jira;
        let details = jira::jira_issue_details(self.data_dir.clone(), key.into())?;
        let thread = jira::jira_issue_thread(self.data_dir.clone(), key.into())?;
        Ok(IssueDetail {
            description: details.body,
            truncated: thread.truncated,
            comments: thread
                .comments
                .into_iter()
                .map(|c| Comment {
                    author: c.author,
                    body: c.body,
                    created: c.created_at,
                })
                .collect(),
        })
    }
}

/// A canned Jira for tests and the fixture: issues from a JSON file, an
/// offline switch, and a record of every read it served.
pub struct Simulated {
    issues: Vec<Issue>,
    details: BTreeMap<String, IssueDetail>,
    offline: std::sync::atomic::AtomicBool,
    reads: std::sync::Mutex<Vec<String>>,
}

#[derive(Deserialize)]
struct SimulatedFile {
    issues: Vec<SimulatedIssue>,
}
#[derive(Deserialize)]
struct SimulatedIssue {
    #[serde(flatten)]
    issue: Issue,
    #[serde(default)]
    description: String,
    #[serde(default)]
    comments: Vec<Comment>,
}

impl Simulated {
    pub fn parse(json: &str) -> Result<Self, String> {
        let file: SimulatedFile =
            serde_json::from_str(json).map_err(|e| format!("Simulated Jira data: {e}"))?;
        let mut details = BTreeMap::new();
        let mut issues = Vec::new();
        for item in file.issues {
            details.insert(
                item.issue.key.clone(),
                IssueDetail {
                    description: item.description,
                    comments: item.comments,
                    truncated: false,
                },
            );
            issues.push(item.issue);
        }
        Ok(Self {
            issues,
            details,
            offline: false.into(),
            reads: Default::default(),
        })
    }
    pub fn load(path: &Path) -> Result<Self, String> {
        Self::parse(&std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?)
    }
    pub fn set_offline(&self, offline: bool) {
        self.offline
            .store(offline, std::sync::atomic::Ordering::SeqCst);
    }
    pub fn offline(&self) -> bool {
        self.offline.load(std::sync::atomic::Ordering::SeqCst)
    }
    /// Every read served so far, as `issues:<project>` or `detail:<key>`.
    pub fn reads(&self) -> Vec<String> {
        self.reads.lock().map(|r| r.clone()).unwrap_or_default()
    }
    fn serve(&self, what: String) -> Result<(), String> {
        if self.offline() {
            return Err("Could not reach Jira".into());
        }
        if let Ok(mut reads) = self.reads.lock() {
            reads.push(what);
        }
        Ok(())
    }
}
impl Source for Simulated {
    fn issues(&self, project_key: &str) -> Result<Vec<Issue>, String> {
        self.serve(format!("issues:{project_key}"))?;
        let prefix = format!("{project_key}-");
        Ok(self
            .issues
            .iter()
            .filter(|i| i.key.starts_with(&prefix))
            .cloned()
            .collect())
    }
    fn detail(&self, key: &str) -> Result<IssueDetail, String> {
        self.serve(format!("detail:{key}"))?;
        self.details
            .get(key)
            .cloned()
            .ok_or_else(|| "Jira could not find that issue".into())
    }
}

/// What was last read from Jira, and when. It is a read cache only.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Cache {
    pub project_key: String,
    pub fetched_at: Option<u64>,
    pub issues: Vec<Issue>,
    /// Descriptions and comments of the issues opened, with when each was read.
    pub details: BTreeMap<String, (u64, IssueDetail)>,
}

fn cache_key(project: &Path, key: &str) -> String {
    format!(
        "{}:{key}",
        store::record_key("workflow-jira-cache:", project)
    )
}
pub fn load_cache(store: &Store, project: &Path, key: &str) -> Result<Cache, String> {
    let name = cache_key(project, key);
    Ok(store
        .setting(&name)?
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_else(|| Cache {
            project_key: key.into(),
            ..Cache::default()
        }))
}
pub fn save_cache(store: &Store, project: &Path, cache: &Cache) -> Result<(), String> {
    store.save_setting(
        &cache_key(project, &cache.project_key),
        &serde_json::to_string(cache).map_err(|e| e.to_string())?,
    )
}

/// The outcome of asking Jira: the cache to show, and why it is not fresh.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fetched {
    pub cache: Cache,
    pub error: Option<String>,
}

/// Reads the project's issues. On failure the cached ones stay and the error
/// is returned beside them. Blocking: run it off the UI thread.
pub fn refresh(
    store: &std::sync::Mutex<Store>,
    source: &dyn Source,
    project: &Path,
    key: &str,
    now: u64,
) -> Result<Fetched, String> {
    let lock = || store.lock().map_err(|_| "The store is busy.".to_string());
    let mut cache = load_cache(&*lock()?, project, key)?;
    // The network call holds no lock on the store.
    match source.issues(key) {
        Ok(issues) => {
            // Other reads may have been saved meanwhile: only this one is
            // applied, on what is there now, and never over a later one.
            let store = lock()?;
            cache = load_cache(&store, project, key)?;
            if cache.fetched_at.is_none_or(|at| at <= now) {
                cache.issues = issues;
                cache.fetched_at = Some(now);
                // An issue no longer there has no detail worth keeping.
                let keys: Vec<String> = cache.issues.iter().map(|i| i.key.clone()).collect();
                cache.details.retain(|k, _| keys.contains(k));
                save_cache(&store, project, &cache)?;
            }
            Ok(Fetched { cache, error: None })
        }
        Err(error) => Ok(Fetched {
            cache,
            error: Some(error),
        }),
    }
}

/// Reads one issue's description and comments, keeping the cached ones when
/// Jira cannot be reached.
pub fn refresh_detail(
    store: &std::sync::Mutex<Store>,
    source: &dyn Source,
    project: &Path,
    project_key: &str,
    key: &str,
    now: u64,
) -> Result<Fetched, String> {
    let lock = || store.lock().map_err(|_| "The store is busy.".to_string());
    let mut cache = load_cache(&*lock()?, project, project_key)?;
    match source.detail(key) {
        Ok(detail) => {
            let store = lock()?;
            cache = load_cache(&store, project, project_key)?;
            if cache.details.get(key).is_none_or(|(at, _)| *at <= now) {
                cache.details.insert(key.into(), (now, detail));
                save_cache(&store, project, &cache)?;
            }
            Ok(Fetched { cache, error: None })
        }
        Err(error) => Ok(Fetched {
            cache,
            error: Some(error),
        }),
    }
}

/// Older than this, fetched data is called stale.
pub const STALE_AFTER_MS: u64 = 10 * 60 * 1000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Freshness {
    /// Nothing was ever fetched.
    Never,
    Fresh {
        age_ms: u64,
    },
    Stale {
        age_ms: u64,
    },
    /// The last attempt failed; `age_ms` is the age of what is shown, if any.
    Offline {
        age_ms: Option<u64>,
        error: String,
    },
}

pub fn freshness(fetched_at: Option<u64>, now: u64, error: Option<&str>) -> Freshness {
    let age_ms = fetched_at.map(|at| now.saturating_sub(at));
    match (error, age_ms) {
        (Some(error), age_ms) => Freshness::Offline {
            age_ms,
            error: error.into(),
        },
        (None, None) => Freshness::Never,
        (None, Some(age_ms)) if age_ms > STALE_AFTER_MS => Freshness::Stale { age_ms },
        (None, Some(age_ms)) => Freshness::Fresh { age_ms },
    }
}

/// A Jira timestamp the way the app writes dates: how long ago while it is
/// recent, the local date after a week. What cannot be read is shown as it
/// came. The exact value belongs in a tooltip.
pub fn updated_label(value: &str, now_ms: u64) -> String {
    let at = crate::inbox::timestamp_ms(value);
    if at == 0 {
        return value.to_owned();
    }
    let age = (now_ms as i64 - at).max(0) as u64;
    if age < 7 * 86_400_000 {
        return age_label(age);
    }
    chrono::DateTime::from_timestamp_millis(at)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%b %-d, %Y")
                .to_string()
        })
        .unwrap_or_else(|| value.to_owned())
}

/// The exact moment, in the local time zone, for a tooltip.
pub fn exact_label(value: &str) -> Option<String> {
    let at = crate::inbox::timestamp_ms(value);
    (at != 0).then(|| {
        chrono::DateTime::from_timestamp_millis(at)
            .map(|d| {
                d.with_timezone(&chrono::Local)
                    .format("%b %-d, %Y %H:%M")
                    .to_string()
            })
            .unwrap_or_default()
    })
}

pub fn age_label(ms: u64) -> String {
    let minutes = ms / 60_000;
    match minutes {
        0 => "just now".into(),
        1..=59 => format!("{minutes} min ago"),
        60..=1439 => format!("{} h ago", minutes / 60),
        _ => format!("{} d ago", minutes / 1440),
    }
}

// ----- cards ------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    /// A task the user made on the board.
    Local,
    /// A ticket of a workflow run.
    Ticket {
        run: String,
    },
    Jira,
}

/// Everything the detail view shows; the card keeps only the compact part.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Detail {
    pub description: String,
    /// Ids or keys, with what they are waiting on shown as text.
    pub depends_on: Vec<String>,
    pub files: Vec<String>,
    /// `(label, value)`: ticket id, run, session, Jira key and site.
    pub ids: Vec<(&'static str, String)>,
    pub comments: Vec<(String, String)>,
    /// Jira issue links, as `(relation, key, title, status, done)`.
    pub links: Vec<Link>,
    pub labels: Vec<String>,
    pub url: String,
    /// Local tasks that refer to this Jira issue (not shown as cards of their own).
    pub linked_local: Vec<String>,
    /// When the Jira description and comments were read; `None` if not yet.
    pub detail_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    /// Stable across refreshes: `local:L1`, `ticket:<run>:<id>` or `jira:KEY`.
    pub id: String,
    pub origin: Origin,
    /// `Local`, `Ticket` or the Jira key.
    pub badge: String,
    pub title: String,
    pub column: Column,
    /// Jira's own status name, or the local column's name.
    pub status: String,
    /// The assignee, or the role of a ticket.
    pub assignee: Option<String>,
    /// Why it cannot move on: the first thing it waits for.
    pub blocker: Option<String>,
    /// A delegated ticket waiting for the user's decision: when it was
    /// escalated (names the escalation they answer).
    pub escalation: Option<u64>,
    /// Unfinished tickets of the same run that wait for this one: the board
    /// lists the one that holds back the most first.
    pub held_back: usize,
    pub session: Option<i64>,
    /// Who works on a delegated ticket: harness id and model, once a chat
    /// received it.
    pub worker: Option<(String, Option<String>)>,
    /// The Jira issue a local task or ticket refers to.
    pub jira: Option<String>,
    pub updated: String,
    pub detail: Detail,
}

fn role_label(role: Role) -> &'static str {
    match role {
        Role::Clarify => "Clarify",
        Role::Design => "Design",
        Role::Implement => "Implement",
        Role::Review => "Review",
    }
}

fn session_id(session: &Option<String>) -> Option<i64> {
    session.as_deref().and_then(|s| s.parse().ok())
}

/// What holds a local ticket back: the user's decision, a stated blocker, a
/// pause or the first unfinished dependency.
fn ticket_blocker(ticket: &Ticket, all: &[Ticket]) -> Option<String> {
    let open: Vec<String> = ticket
        .spec
        .depends_on
        .iter()
        .filter(|d| {
            all.iter()
                .find(|t| t.id() == d.as_str())
                .is_some_and(|t| t.status != Status::Done)
        })
        .cloned()
        .collect();
    super::delegation::blocker(ticket, &open)
}

/// All cards of the board. A local task or ticket that refers to a Jira issue
/// that is on the board is folded into its card: one issue, one card.
pub fn build(tasks: &Tasks, runs: &[(String, Vec<Ticket>)], cache: &Cache) -> Vec<Card> {
    let jira_keys: Vec<&str> = cache.issues.iter().map(|i| i.key.as_str()).collect();
    let mut cards = Vec::new();
    // Chats and local notes of what refers to each issue.
    let mut linked: BTreeMap<String, (Option<i64>, Vec<String>)> = BTreeMap::new();
    let mut note = |key: &str, session: Option<i64>, what: String| {
        let entry = linked.entry(key.to_owned()).or_default();
        entry.0 = entry.0.or(session);
        entry.1.push(what);
    };

    for task in &tasks.tasks {
        let column = task
            .status
            .and_then(Column::of_status)
            .unwrap_or(Column::Pending);
        if let Some(key) = task.jira.as_deref().filter(|k| jira_keys.contains(k)) {
            note(key, task.session, format!("{} {}", task.id, task.title));
            continue;
        }
        let open_deps: Vec<&String> = task
            .depends_on
            .iter()
            .filter(|d| tasks.get(d).is_some_and(|t| t.status != Some(Status::Done)))
            .collect();
        cards.push(Card {
            id: format!("local:{}", task.id),
            origin: Origin::Local,
            badge: "Local".into(),
            title: task.title.clone(),
            column,
            status: column.label().into(),
            assignee: Some(task.assignee.clone()).filter(|a| !a.is_empty()),
            blocker: (column != Column::Done)
                .then(|| open_deps.first().map(|d| format!("Waiting for {d}")))
                .flatten(),
            escalation: None,
            held_back: crate::orchestration::held_back(
                tasks.tasks.iter().map(|t| {
                    (
                        t.id.as_str(),
                        t.depends_on.as_slice(),
                        t.status.is_some_and(Status::is_terminal),
                    )
                }),
                &task.id,
            ),
            session: task.session,
            worker: None,
            jira: task.jira.clone(),
            updated: task.updated_at.to_string(),
            detail: Detail {
                description: task.body.clone(),
                depends_on: task.depends_on.clone(),
                files: task.files.clone(),
                ids: {
                    let mut ids = vec![("Task", task.id.clone())];
                    if let Some(session) = task.session {
                        ids.push(("Chat", session.to_string()));
                    }
                    if let Some(key) = &task.jira {
                        ids.push(("Jira", key.clone()));
                    }
                    ids
                },
                comments: task
                    .comments
                    .iter()
                    .map(|c| ("You".to_owned(), c.text.clone()))
                    .collect(),
                ..Detail::default()
            },
        });
    }

    for (run, tickets) in runs {
        for ticket in tickets {
            let Some(column) = Column::of_status(ticket.status) else {
                continue;
            };
            let session = session_id(&ticket.session).or_else(|| session_id(&ticket.last_session));
            if let Some(key) = ticket
                .jira
                .as_ref()
                .map(|j| j.key.as_str())
                .filter(|k| jira_keys.contains(k))
            {
                note(
                    key,
                    session,
                    format!("{} {}", ticket.id(), ticket.spec.title),
                );
                continue;
            }
            let blocker = (column != Column::Done)
                .then(|| ticket_blocker(ticket, tickets))
                .flatten();
            let mut ids = vec![("Ticket", ticket.id().to_owned()), ("Run", run.clone())];
            if let Some(session) = session {
                ids.push(("Chat", session.to_string()));
            }
            if let Some(jira) = &ticket.jira {
                ids.push(("Jira", jira.key.clone()));
            }
            cards.push(Card {
                id: format!("ticket:{run}:{}", ticket.id()),
                origin: Origin::Ticket { run: run.clone() },
                badge: "Local".into(),
                title: ticket.spec.title.clone(),
                column,
                status: ticket.work().label().into(),
                assignee: Some(role_label(ticket.role).to_owned()),
                blocker,
                escalation: ticket.escalation.as_ref().map(|e| e.at),
                held_back: crate::orchestration::held_back(
                    tickets
                        .iter()
                        .map(|t| (t.id(), t.spec.depends_on.as_slice(), t.status.is_terminal())),
                    ticket.id(),
                ),
                session,
                worker: session.map(|_| (ticket.harness.clone(), ticket.model.clone())),
                jira: ticket.jira.as_ref().map(|j| j.key.clone()),
                updated: ticket.started_at.unwrap_or_default().to_string(),
                detail: Detail {
                    description: ticket.spec.body.clone(),
                    depends_on: ticket.spec.depends_on.clone(),
                    files: ticket.spec.scope.clone(),
                    ids,
                    comments: ticket
                        .errors
                        .iter()
                        .map(|e| ("Run".to_owned(), e.clone()))
                        .collect(),
                    ..Detail::default()
                },
            });
        }
    }

    for issue in &cache.issues {
        let column = Column::of_jira_category(&issue.category);
        let (session, local) = linked.remove(&issue.key).unwrap_or_default();
        let detail = cache.details.get(&issue.key);
        let blocker = (column != Column::Done)
            .then(|| {
                issue
                    .links
                    .iter()
                    .find(|l| l.blocks_this && !l.done)
                    .map(|l| format!("Blocked by {}", l.key))
            })
            .flatten();
        let mut ids = vec![("Jira", issue.key.clone())];
        if let Some(session) = session {
            ids.push(("Chat", session.to_string()));
        }
        cards.push(Card {
            id: format!("jira:{}", issue.key),
            origin: Origin::Jira,
            badge: issue.key.clone(),
            title: issue.title.clone(),
            column,
            status: issue.status.clone(),
            assignee: issue.assignee.clone(),
            blocker,
            escalation: None,
            held_back: 0,
            session,
            worker: None,
            jira: Some(issue.key.clone()),
            updated: issue.updated.clone(),
            detail: Detail {
                description: detail
                    .map(|(_, d)| d.description.clone())
                    .unwrap_or_default(),
                depends_on: issue
                    .links
                    .iter()
                    .map(|l| {
                        format!(
                            "{} {} ({}{})",
                            l.relation,
                            l.key,
                            l.status,
                            if l.done { ", done" } else { "" }
                        )
                    })
                    .collect(),
                ids,
                comments: detail
                    .map(|(_, d)| {
                        d.comments
                            .iter()
                            .map(|c| (c.author.clone(), c.body.clone()))
                            .collect()
                    })
                    .unwrap_or_default(),
                links: issue.links.clone(),
                labels: issue.labels.clone(),
                url: issue.url.clone(),
                linked_local: local,
                detail_at: detail.map(|(at, _)| *at),
                ..Detail::default()
            },
        });
    }
    cards
}

/// The cards of one column, in the order the board shows them: the project's
/// own work first (what holds back the most tickets before the rest), then
/// Jira by latest activity.
pub fn column_cards<'a>(cards: &'a [Card], column: Column, filter: &Filter) -> Vec<&'a Card> {
    let mut picked: Vec<&Card> = cards
        .iter()
        .filter(|c| c.column == column && filter.matches(c))
        .collect();
    picked.sort_by(|a, b| {
        let jira = |c: &Card| c.origin == Origin::Jira;
        jira(a).cmp(&jira(b)).then_with(|| {
            if jira(a) {
                b.updated.cmp(&a.updated)
            } else {
                // The work that holds back the most comes first.
                b.held_back.cmp(&a.held_back)
            }
        })
    });
    picked
}

// ----- search and filters -------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OriginFilter {
    #[default]
    All,
    Local,
    Jira,
}
impl OriginFilter {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Local => "Local",
            Self::Jira => "Jira",
        }
    }
    pub fn next(self) -> Self {
        match self {
            Self::All => Self::Local,
            Self::Local => Self::Jira,
            Self::Jira => Self::All,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    pub query: String,
    pub origin: OriginFilter,
    pub assignee: Option<String>,
    pub blocked_only: bool,
}
impl Filter {
    pub fn is_active(&self) -> bool {
        !self.query.trim().is_empty()
            || self.origin != OriginFilter::All
            || self.assignee.is_some()
            || self.blocked_only
    }
    pub fn matches(&self, card: &Card) -> bool {
        let origin = match self.origin {
            OriginFilter::All => true,
            OriginFilter::Local => card.origin != Origin::Jira,
            OriginFilter::Jira => card.origin == Origin::Jira,
        };
        let assignee = self
            .assignee
            .as_ref()
            .is_none_or(|a| card.assignee.as_ref() == Some(a));
        let blocked =
            !self.blocked_only || card.blocker.is_some() || card.column == Column::Blocked;
        let query = self.query.trim().to_lowercase();
        let text = query.is_empty()
            || [
                Some(card.title.as_str()),
                Some(card.badge.as_str()),
                Some(card.status.as_str()),
                card.assignee.as_deref(),
                card.jira.as_deref(),
            ]
            .into_iter()
            .flatten()
            .any(|field| field.to_lowercase().contains(&query));
        origin && assignee && blocked && text
    }
}

/// Everyone the cards name, for the assignee filter.
pub fn assignees(cards: &[Card]) -> Vec<String> {
    let mut names: Vec<String> = cards.iter().filter_map(|c| c.assignee.clone()).collect();
    names.sort();
    names.dedup();
    names
}

/// The card to select after moving: `direction` is (columns, rows). Moving
/// sideways lands on the nearest non-empty column at the same row, or the
/// last one if the target is shorter.
pub fn step(
    cards: &[Card],
    filter: &Filter,
    from: Option<&str>,
    columns: i32,
    rows: i32,
) -> Option<String> {
    let lists: Vec<Vec<&Card>> = Column::ALL
        .iter()
        .map(|c| column_cards(cards, *c, filter))
        .collect();
    let at = from.and_then(|id| {
        lists
            .iter()
            .enumerate()
            .find_map(|(col, list)| list.iter().position(|c| c.id == id).map(|row| (col, row)))
    });
    let Some((col, row)) = at else {
        return lists.iter().find_map(|l| l.first()).map(|c| c.id.clone());
    };
    if columns != 0 {
        let mut target = col as i32;
        loop {
            target += columns.signum();
            if target < 0 || target >= lists.len() as i32 {
                return Some(lists[col][row].id.clone());
            }
            let list = &lists[target as usize];
            if !list.is_empty() {
                return Some(list[row.min(list.len() - 1)].id.clone());
            }
        }
    }
    let list = &lists[col];
    let next = (row as i32 + rows).clamp(0, list.len() as i32 - 1) as usize;
    Some(list[next].id.clone())
}
