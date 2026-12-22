//! Copies a desktop profile into Traziel's own. The source is only read, ids
//! are kept, and what Traziel already has is never overwritten, so repeating an
//! import adds nothing twice.
use super::{shared::handle, Store};
use crate::desktop_preferences::{DesktopPreferences, IMPORTED};
use rusqlite::{params_from_iter, types::Value as Cell, Connection, OpenFlags, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, HashSet},
    path::{Path, PathBuf},
};

/// Setting with the report of the last import.
pub const REPORT_KEY: &str = "profile-import";
/// Why the last import failed; empty after one that worked.
pub const IMPORT_ERROR_KEY: &str = "profile-import-error";
/// Left by the settings page: the profile to import on the next start, before
/// the database is open.
const REQUEST: &str = "import-profile.request";
/// `<prefix><run>`: a run copied from another profile, where it may still be going on.
/// It is shown as it was left and does nothing until the user continues it here.
pub const HELD_PREFIX: &str = "workflow-held:";

/// Folders of a profile, copied entry by entry. Provider accounts, remote
/// machines, paired phones and the Jira connection hold credentials and stay.
const FOLDERS: [&str; 6] = [
    "checkpoints",
    "workflow",
    "monos",
    "project-images",
    "backgrounds",
    "sounds",
];

/// A desktop profile uses com.<namespace>.desktop/<namespace>.db.
/// Only suggest an unambiguous profile with a session store and a GPUI sidecar.
fn find_profile(root: &Path) -> Option<PathBuf> {
    let mut profiles = std::fs::read_dir(root).ok()?.flatten().filter_map(|entry| {
        let dir = entry.path();
        let key = dir
            .file_name()?
            .to_str()?
            .strip_prefix("com.")?
            .strip_suffix(".desktop")?;
        if !crate::legacy::valid_namespace(key) || !entry.file_type().ok()?.is_dir() {
            return None;
        }
        let db = dir.join(format!("{key}.db"));
        if !db.is_file() || !sidecar(&db).is_file() {
            return None;
        }
        let conn = open_source(&db).ok()?;
        conn.prepare(
            "SELECT id, cwd, harness, blocks_json, provider_session_id FROM sessions LIMIT 0",
        )
        .ok()?;
        Some(db)
    });
    let first = profiles.next()?;
    profiles.next().is_none().then_some(first)
}

pub fn source_database() -> Option<PathBuf> {
    static FOUND: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    FOUND.get_or_init(|| find_profile(&data_root())).clone()
}

/// A source profile must be copied, never opened as the active writable store.
pub fn is_source_database(path: &Path) -> bool {
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let Some(key) = path.file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    path.extension().is_some_and(|ext| ext == "db")
        && crate::legacy::valid_namespace(key)
        && path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|dir| dir == std::ffi::OsStr::new(&format!("com.{key}.desktop")))
}

/// Where applications of this user keep their data.
pub fn data_root() -> PathBuf {
    #[cfg(target_os = "macos")]
    return crate::accounts::home()
        .unwrap_or_default()
        .join("Library/Application Support");
    #[cfg(windows)]
    return PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default());
    #[cfg(not(any(target_os = "macos", windows)))]
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            crate::accounts::home()
                .unwrap_or_default()
                .join(".local/share")
        })
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ImportReport {
    pub source: String,
    /// Conversations copied, and those Traziel already had (left as they are).
    pub sessions: usize,
    pub existing: usize,
    pub runs: usize,
    /// What has to be connected again, because its credentials were not copied.
    pub reconnect: Vec<String>,
}

/// Ask for an import on the next start.
pub fn request_import(data_dir: &Path, source: &Path) -> Result<(), String> {
    std::fs::write(data_dir.join(REQUEST), source.to_string_lossy().as_bytes())
        .map_err(|e| e.to_string())
}

/// The import asked for, once.
pub fn take_import_request(data_dir: &Path) -> Option<PathBuf> {
    let path = data_dir.join(REQUEST);
    let source = std::fs::read_to_string(&path).ok()?;
    std::fs::remove_file(path).ok()?;
    Some(source.into())
}

fn sql<T>(r: rusqlite::Result<T>) -> Result<T, String> {
    r.map_err(|e| e.to_string())
}

fn sidecar(database: &Path) -> PathBuf {
    with_suffix(database, ".gpui.sqlite3")
}

fn with_suffix(database: &Path, suffix: &str) -> PathBuf {
    let mut path = database.as_os_str().to_owned();
    path.push(suffix);
    path.into()
}

/// Opens the source without ever writing beside it: a database nobody has open
/// has no WAL, and only then may SQLite skip creating one.
fn open_source(path: &Path) -> Result<Connection, String> {
    let mut name = crate::scm::path_to_js(path);
    // Windows' canonical form, `\\?\C:\…` or `\\?\UNC\server\…`, is not one
    // a URI can hold.
    if cfg!(windows) {
        if let Some(share) = name.strip_prefix("//?/UNC/") {
            name = format!("//{share}");
        } else if let Some(plain) = name.strip_prefix("//?/") {
            name = plain.into();
        }
    }
    let name = name
        .replace('%', "%25")
        .replace('?', "%3f")
        .replace('#', "%23");
    let slash = if name.starts_with('/') { "" } else { "/" };
    let mode = if with_suffix(path, "-wal").exists() {
        "mode=ro"
    } else {
        "immutable=1"
    };
    let conn = sql(Connection::open_with_flags(
        format!("file://{slash}{name}?{mode}"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    ))?;
    sql(conn.busy_timeout(std::time::Duration::from_secs(5)))?;
    Ok(conn)
}

struct Column {
    name: String,
    kind: String,
}

fn columns(conn: &Connection, table: &str) -> Result<Vec<Column>, String> {
    let mut query = sql(conn.prepare(&format!("PRAGMA table_info(\"{table}\")")))?;
    let rows = sql(query.query_map([], |r| {
        Ok(Column {
            name: r.get(1)?,
            kind: r.get(2)?,
        })
    }))?;
    sql(rows.collect())
}

fn strings(conn: &Connection, query: &str) -> Result<HashSet<String>, String> {
    let mut query = sql(conn.prepare(query))?;
    let rows = sql(query.query_map([], |r| r.get(0)))?;
    sql(rows.collect())
}

/// Creates the tables this version has no use for, to keep their data. All of
/// them before any row: some name others in their foreign keys.
fn create_missing(
    source: &Connection,
    tx: &Transaction,
    tables: &HashSet<String>,
) -> Result<(), String> {
    for table in tables {
        if !columns(tx, table)?.is_empty() {
            continue;
        }
        let mut query = sql(source.prepare(
            "SELECT sql FROM sqlite_master WHERE tbl_name=?1 AND sql IS NOT NULL
             ORDER BY type<>'table'",
        ))?;
        let rows = sql(query.query_map([table], |r| r.get::<_, String>(0)))?;
        for statement in sql(rows.collect::<rusqlite::Result<Vec<_>>>())? {
            sql(tx.execute_batch(&statement))?;
        }
    }
    Ok(())
}

/// Copies the rows of `table` the destination lacks. `edit` may change a row
/// (cells follow `names`) or leave it out.
fn copy_table(
    source: &Connection,
    tx: &Transaction,
    table: &str,
    mut edit: impl FnMut(&[String], &mut Vec<Cell>) -> bool,
) -> Result<usize, String> {
    let from = columns(source, table)?;
    let to = columns(tx, table)?;
    for column in &from {
        if !to.iter().any(|c| c.name == column.name) {
            sql(tx.execute_batch(&format!(
                "ALTER TABLE \"{table}\" ADD COLUMN \"{}\" {}",
                column.name, column.kind
            )))?;
        }
    }
    let names: Vec<String> = from.into_iter().map(|c| c.name).collect();
    let list = format!("\"{}\"", names.join("\",\""));
    let marks = vec!["?"; names.len()].join(",");
    let mut insert = sql(tx.prepare(&format!(
        "INSERT OR IGNORE INTO \"{table}\"({list}) VALUES({marks})"
    )))?;
    let mut query = sql(source.prepare(&format!("SELECT {list} FROM \"{table}\"")))?;
    let mut rows = sql(query.query([]))?;
    let mut copied = 0;
    while let Some(row) = sql(rows.next())? {
        let mut cells = (0..names.len())
            .map(|i| row.get::<_, Cell>(i))
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|e| e.to_string())?;
        if edit(&names, &mut cells) {
            copied += sql(insert.execute(params_from_iter(cells)))?;
        }
    }
    Ok(copied)
}

fn text<'a>(names: &[String], cells: &'a [Cell], name: &str) -> Option<&'a str> {
    match &cells[names.iter().position(|n| n == name)?] {
        Cell::Text(text) => Some(text),
        _ => None,
    }
}

/// Where files of the old profile are now, for the paths saved in its rows.
struct Moved(Vec<(String, String)>);

impl Moved {
    /// `sources` are the ways the old database's path may be written.
    fn new(sources: &[&Path], database: &Path) -> Self {
        // As it is written in JSON.
        let quoted = |path: &Path| {
            let text = json!(path.to_string_lossy()).to_string();
            text.trim_matches('"').to_owned()
        };
        // What follows the folder: Windows takes both, and saved paths mix them.
        let separators: &[&str] = if cfg!(windows) {
            &["\\\\", "/"]
        } else {
            &["/"]
        };
        let mut pairs = vec![];
        let mut add = |from: &Path, to: &Path| {
            let (from, to) = (quoted(from), quoted(to));
            pairs.extend(
                separators
                    .iter()
                    .map(|s| (format!("{from}{s}"), format!("{to}{s}"))),
            );
        };
        for source in sources {
            add(
                &with_suffix(source, ".threads"),
                &with_suffix(database, ".threads"),
            );
            for name in FOLDERS {
                add(&parent(source).join(name), &parent(database).join(name));
            }
        }
        Self(pairs)
    }
    fn fix(&self, names: &[String], cells: &mut [Cell], column: &str) {
        let Some(at) = names.iter().position(|n| n == column) else {
            return;
        };
        if let Cell::Text(text) = &mut cells[at] {
            for (from, to) in &self.0 {
                if text.contains(from.as_str()) {
                    *text = text.replace(from.as_str(), to);
                }
            }
        }
    }
}

fn parent(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new("."))
}

impl Store {
    /// Imports the desktop profile of `source` into the one of `database`,
    /// which must not be open.
    pub fn import_profile(database: &Path, source: &Path) -> Result<ImportReport, String> {
        let given = source;
        let source = given
            .canonicalize()
            .map_err(|e| format!("{}: {e}", given.display()))?;
        import(database, &source, given)
            .map_err(|e| format!("Cannot import {}: {e}", source.display()))
    }
}

/// `given` is `source` as the user wrote it: the rows may name either, when a
/// folder on the way is a link.
fn import(database: &Path, source: &Path, given: &Path) -> Result<ImportReport, String> {
    if database.canonicalize().is_ok_and(|own| own == source) {
        return Err("This is Traziel's own database".into());
    }
    let old = open_source(source)?;
    let found = columns(&old, "sessions")?;
    for required in ["id", "cwd", "harness", "blocks_json", "provider_session_id"] {
        if !found.iter().any(|c| c.name == required) {
            return Err(format!(
                "Not a compatible session database (missing {required})"
            ));
        }
    }
    // Both snapshots start here, the metadata first: every conversation it
    // names is then in the other one.
    let old_side = sidecar(source)
        .exists()
        .then(|| open_source(&sidecar(source)))
        .transpose()?;
    if let Some(side) = &old_side {
        sql(side.execute_batch("BEGIN; SELECT 1 FROM sqlite_master;"))?;
    }
    sql(old.execute_batch("BEGIN; SELECT 1 FROM sqlite_master;"))?;

    // Creates the schema of a new profile, and the metadata file beside it.
    drop(Store::open_shared(database)?);
    let moved = Moved::new(&[source, given], database);
    let mut own = sql(Connection::open(database))?;
    let mut own_side = sql(Connection::open(sidecar(database)))?;
    for conn in [&own, &own_side] {
        sql(conn.busy_timeout(std::time::Duration::from_secs(5)))?;
    }
    let mut report = ImportReport {
        source: source.to_string_lossy().into_owned(),
        ..Default::default()
    };

    let kept = strings(&own, "SELECT id FROM sessions")?;
    copy_files(source, database, &kept)?;
    // The metadata goes first: if anything stops the import, the next one finds
    // the conversations missing and completes it.
    if let Some(side) = &old_side {
        report.runs = import_metadata(side, &mut own_side, &kept, &moved)?;
    }
    let tx = sql(own.transaction())?;
    sql(tx.execute_batch("PRAGMA defer_foreign_keys=ON;"))?;
    let tables = strings(
        &old,
        "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'
         AND name<>'schema_migrations'",
    )?;
    create_missing(&old, &tx, &tables)?;
    for table in &tables {
        let copied = copy_table(&old, &tx, table, |names, cells| {
            // A conversation Traziel already has may have gone on: nothing of
            // the old one is mixed into it.
            let owner = if table == "sessions" {
                "id"
            } else {
                "session_id"
            };
            let owned = text(names, cells, owner)
                .or_else(|| text(names, cells, "lead_id"))
                .is_some_and(|id| kept.contains(id));
            if table == "sessions" {
                report.existing += usize::from(owned);
                moved.fix(names, cells, "blocks_json");
            } else {
                moved.fix(names, cells, "block_json");
            }
            !owned
        })?;
        if table == "sessions" {
            report.sessions = copied;
        }
    }
    sql(tx.commit())?;
    import_preferences(source, database)?;
    report.reconnect = reconnect(&old, source);
    sql(own_side.execute(
        "INSERT INTO settings(key,value) VALUES(?1,?2)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [REPORT_KEY, &json!(report).to_string()],
    ))?;
    Ok(report)
}

/// Settings, contracts, approvals and run records. Returns the runs copied.
fn import_metadata(
    old: &Connection,
    own: &mut Connection,
    kept: &HashSet<String>,
    moved: &Moved,
) -> Result<usize, String> {
    let has = |conn: &Connection, table: &str| columns(conn, table).map(|c| !c.is_empty());
    let runs = "SELECT DISTINCT run_id FROM workflow_events";
    let known = if has(own, "workflow_events")? {
        strings(own, runs)?
    } else {
        HashSet::new()
    };
    // Keys end in the conversation or the run they belong to.
    let mut owners: HashSet<String> = kept.iter().map(|id| handle(id).to_string()).collect();
    owners.extend(known.iter().cloned());
    let tx = sql(own.transaction())?;
    let workspace: Option<String> = tx
        .query_row(
            "SELECT value FROM settings WHERE key='workspace'",
            [],
            |r| r.get(0),
        )
        .ok();
    copy_table(old, &tx, "settings", |names, cells| {
        let key = text(names, cells, "key").unwrap_or_default().to_owned();
        if key == "workspace" || key == REPORT_KEY {
            return key == "workspace" && workspace.is_none();
        }
        moved.fix(names, cells, "value");
        !key.split(':').skip(1).any(|part| owners.contains(part))
    })?;
    if let Some(own) = workspace {
        let old: Option<String> = old
            .query_row(
                "SELECT value FROM settings WHERE key='workspace'",
                [],
                |r| r.get(0),
            )
            .ok();
        if let Some(merged) = old.and_then(|old| merge_workspace(&own, &old)) {
            sql(tx.execute(
                "UPDATE settings SET value=?1 WHERE key='workspace'",
                [merged],
            ))?;
        }
    }
    let tables = strings(
        old,
        "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
    )?;
    create_missing(old, &tx, &tables)?;
    let mut copied = BTreeSet::new();
    // Order numbers are shared by all runs: those of the old profile go after
    // the ones already here.
    let mut offset = 0;
    for table in ["workflow_events", "workflow_intents"] {
        if !has(old, table)? {
            continue;
        }
        if table == "workflow_events" {
            offset = sql(tx.query_row(
                "SELECT COALESCE(MAX(seq),0) FROM workflow_events",
                [],
                |r| r.get::<_, i64>(0),
            ))?;
        }
        copy_table(old, &tx, table, |names, cells| {
            let Some(run) = text(names, cells, "run_id") else {
                return false;
            };
            if known.contains(run) {
                return false;
            }
            copied.insert(run.to_owned());
            for name in ["seq", "requested_seq"] {
                if let Some(at) = names.iter().position(|n| n == name) {
                    if let Cell::Integer(seq) = &mut cells[at] {
                        *seq += offset;
                    }
                }
            }
            moved.fix(names, cells, "payload");
            true
        })?;
    }
    let done = ["settings", "workflow_events", "workflow_intents"];
    for table in tables.iter().filter(|t| !done.contains(&t.as_str())) {
        copy_table(old, &tx, table, |names, cells| {
            names
                .iter()
                .position(|n| n == "session_id")
                .is_none_or(|at| {
                    let id = match &cells[at] {
                        Cell::Integer(id) => id.to_string(),
                        Cell::Text(id) => id.clone(),
                        _ => return true,
                    };
                    !owners.contains(&id) && !kept.contains(&id)
                })
        })?;
    }
    for run in &copied {
        sql(tx.execute(
            "INSERT OR IGNORE INTO settings(key,value) VALUES(?1,'1')",
            [format!("{HELD_PREFIX}{run}")],
        ))?;
    }
    sql(tx.commit())?;
    Ok(copied.len())
}

/// Traziel's own window layout and preferences stay; the projects of the old
/// profile, with their look, are added to them.
fn merge_workspace(own: &str, old: &str) -> Option<String> {
    let mut own: Value = serde_json::from_str(own).ok()?;
    let old: Value = serde_json::from_str(old).ok()?;
    let projects = own["projects"].as_array().cloned().unwrap_or_default();
    let added: Vec<Value> = old["projects"]
        .as_array()?
        .iter()
        .filter(|p| !projects.contains(p))
        .cloned()
        .collect();
    own["projects"] = json!([projects, added].concat());
    if let Some(looks) = old["project_appearance"].as_object() {
        if !own["project_appearance"].is_object() {
            own["project_appearance"] = json!({});
        }
        let mine = own["project_appearance"].as_object_mut()?;
        for (project, look) in looks {
            mine.entry(project.clone()).or_insert_with(|| look.clone());
        }
    }
    Some(own.to_string())
}

fn copy_files(source: &Path, database: &Path, kept: &HashSet<String>) -> Result<(), String> {
    let (from, to) = (parent(source), parent(database));
    let mut pairs = vec![(
        with_suffix(source, ".threads"),
        with_suffix(database, ".threads"),
    )];
    pairs.extend(FOLDERS.map(|name| (from.join(name), to.join(name))));
    let kept: HashSet<String> = kept.iter().map(|id| handle(id).to_string()).collect();
    for (from, to) in pairs {
        let Ok(entries) = std::fs::read_dir(&from) else {
            continue;
        };
        std::fs::create_dir_all(&to).map_err(|e| e.to_string())?;
        for entry in entries.flatten() {
            let target = to.join(entry.file_name());
            if target.exists() || kept.contains(&*entry.file_name().to_string_lossy()) {
                continue;
            }
            // An entry appears complete or not at all.
            let partial = to.join(format!(".importing-{}", uuid::Uuid::new_v4()));
            let copied = copy_entry(&entry.path(), &partial)
                .and_then(|()| {
                    if partial.exists() {
                        std::fs::rename(&partial, &target)
                    } else {
                        Ok(())
                    }
                })
                .map_err(|e| format!("{}: {e}", entry.path().display()));
            if copied.is_err() {
                let _ = std::fs::remove_dir_all(&partial);
            }
            copied?;
        }
    }
    Ok(())
}

/// Files and folders; links and special files are left out.
fn copy_entry(from: &Path, to: &Path) -> std::io::Result<()> {
    let kind = std::fs::symlink_metadata(from)?.file_type();
    if kind.is_dir() {
        std::fs::create_dir(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_entry(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else if kind.is_file() {
        std::fs::copy(from, to)?;
    }
    Ok(())
}

/// Preferences the old desktop app kept in its webview. Taken once: later
/// changes are Traziel's.
fn import_preferences(source: &Path, database: &Path) -> Result<(), String> {
    let target = parent(database).join(IMPORTED);
    let copied = parent(source).join(IMPORTED);
    if target.exists() {
        return Ok(());
    }
    if copied.is_file() {
        return std::fs::copy(copied, target)
            .map(drop)
            .map_err(|e| e.to_string());
    }
    DesktopPreferences::load_source(source).save(&target)
}

/// Which services the source profile used whose credentials were not copied.
fn reconnect(old: &Connection, source: &Path) -> Vec<String> {
    let folder = parent(source);
    let mut names = Vec::new();
    if folder.join("jira-config.json").is_file() {
        names.push("Jira".to_owned());
    }
    if folder.join("remote-machines.json").is_file() {
        names.push("Remote machines".into());
    }
    if folder.join("mobile-access.json").is_file() {
        names.push("Paired phones".into());
    }
    let accounts = old
        .prepare(
            "SELECT DISTINCT harness FROM sessions WHERE provider_account_id NOT IN ('','default')",
        )
        .and_then(|mut query| {
            query
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .unwrap_or_default();
    names.extend(accounts.into_iter().map(|name| {
        let label = crate::provider::Kind::parse(&name).map_or(name.as_str(), |kind| kind.label());
        format!("{label} account")
    }));
    names
}

pub fn native_model(model: &str, provider: &str) -> Option<String> {
    let model = model.trim();
    let model = model.strip_prefix(&format!("{provider}:")).unwrap_or(model);
    let model = model.split('[').next().unwrap_or(model);
    if model.is_empty() || model == "default" {
        return None;
    }
    let model = if provider == "claude"
        && !model.starts_with("claude-")
        && model.chars().any(|c| c.is_ascii_digit())
    {
        format!("claude-{}", model.replace('.', "-"))
    } else {
        model.into()
    };
    Some(model)
}

#[cfg(test)]
mod tests;
