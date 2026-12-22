use super::*;
use crate::workflow::{engine::Event, log::EventLog};
use std::{collections::BTreeMap, fs};

fn run_started(at: u64) -> Event {
    Event::RunStarted {
        request_id: "ask".into(),
        project: "/work/shop".into(),
        at,
    }
}

fn events(store: &Store, run: &str) -> Vec<Event> {
    let stored = EventLog::load(store, run).unwrap();
    stored.into_iter().map(|e| e.event).collect()
}

fn session(database: &Path, id: &str, blocks: &str) {
    Connection::open(database)
        .unwrap()
        .execute(
            "INSERT INTO sessions(id,cwd,harness,model,runtime_mode,title,blocks_json,
             created_at,updated_at,provider_account_id)
             VALUES(?1,'/work/shop','claude','opus','auto',?1,?2,1,2,'work')",
            [id, blocks],
        )
        .unwrap();
}

fn title(database: &Path, id: &str) -> String {
    Connection::open(database)
        .unwrap()
        .query_row("SELECT title FROM sessions WHERE id=?1", [id], |r| r.get(0))
        .unwrap()
}

/// Every file below `dir` with its bytes.
fn contents(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut all = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap().flatten() {
        if entry.path().is_dir() {
            all.extend(contents(&entry.path()));
        } else {
            all.insert(entry.path(), fs::read(entry.path()).unwrap());
        }
    }
    all
}

struct Profiles {
    _dir: tempfile::TempDir,
    old: PathBuf,
    own: PathBuf,
}

/// A closed desktop profile, in a folder whose name needs quoting.
fn profiles() -> Profiles {
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("old 100% #1");
    let to = dir.path().join("traziel");
    fs::create_dir_all(from.join("workflow/run-1/reports")).unwrap();
    fs::create_dir_all(&to).unwrap();
    let old = from.join("source.db");
    let store = Store::open_shared(&old).unwrap();
    let report = from.join("workflow/run-1/reports/a.md");
    fs::write(&report, "evidence").unwrap();
    session(&old, "one", &json!([{ "file": report }]).to_string());
    session(&old, "two", "[]");
    store
        .save_setting("workflow-contract:run-1:1", "contract")
        .unwrap();
    store
        .save_setting("workflow-facts:shop", &json!({ "log": report }).to_string())
        .unwrap();
    store
        .save_setting("workspace", r#"{"projects":["/work/shop"],"theme":"old"}"#)
        .unwrap();
    EventLog::append(&store, "run-1", &run_started(7)).unwrap();
    drop(store);
    for secret in ["jira-config.json", "remote-machines.json", "accounts.json"] {
        fs::write(from.join(secret), "secret").unwrap();
    }
    Profiles {
        old,
        own: to.join("traziel.db"),
        _dir: dir,
    }
}

#[test]
fn tables_that_name_each_other_are_copied_in_any_order() {
    let p = profiles();
    let old = Connection::open(&p.old).unwrap();
    old.execute_batch("PRAGMA foreign_keys=OFF;").unwrap();
    // Each one names the next: whichever is copied first, another is missing.
    for n in 0..8 {
        old.execute_batch(&format!(
            "CREATE TABLE plan_{n}(id TEXT PRIMARY KEY, next TEXT REFERENCES plan_{}(id));
             INSERT INTO plan_{n} VALUES('a','a');",
            (n + 1) % 8
        ))
        .unwrap();
    }
    drop(old);
    Store::import_profile(&p.own, &p.old).unwrap();
    Store::import_profile(&p.own, &p.old).unwrap();
    let own = Connection::open(&p.own).unwrap();
    for n in 0..8 {
        let rows = strings(&own, &format!("SELECT id FROM plan_{n}")).unwrap();
        assert_eq!(rows.len(), 1, "plan_{n}");
    }
}

#[cfg(unix)]
#[test]
fn paths_saved_through_a_link_also_lead_to_the_copy() {
    let p = profiles();
    let link = p._dir.path().join("link");
    std::os::unix::fs::symlink(parent(&p.old), &link).unwrap();
    let real = parent(&p.old).canonicalize().unwrap();
    for (id, folder) in [("real", &real), ("link", &link)] {
        let file = folder.join("workflow/run-1/reports/a.md");
        session(&p.old, id, &json!([{ "file": file }]).to_string());
    }
    Store::import_profile(&p.own, &link.join("source.db")).unwrap();
    let copy = parent(&p.own).join("workflow/run-1/reports/a.md");
    let own = Connection::open(&p.own).unwrap();
    for id in ["real", "link"] {
        let blocks: String = own
            .query_row("SELECT blocks_json FROM sessions WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(blocks, json!([{ "file": copy }]).to_string(), "{id}");
    }
}

#[test]
fn an_import_copies_everything_and_writes_nothing_to_the_source() {
    let p = profiles();
    let before = contents(parent(&p.old));
    let report = Store::import_profile(&p.own, &p.old).unwrap();
    assert_eq!(contents(parent(&p.old)), before, "the source is only read");
    assert_eq!((report.sessions, report.existing, report.runs), (2, 0, 1));
    assert!(report.reconnect.contains(&"Jira".to_owned()));
    assert!(report.reconnect.contains(&"Remote machines".to_owned()));
    assert!(report
        .reconnect
        .iter()
        .any(|name| name.ends_with(" account")));

    let own = parent(&p.own);
    let store = Store::open_shared(&p.own).unwrap();
    assert_eq!(events(&store, "run-1"), [run_started(7)]);
    assert_eq!(
        store
            .setting("workflow-contract:run-1:1")
            .unwrap()
            .as_deref(),
        Some("contract")
    );
    assert!(store.setting("workflow-held:run-1").unwrap().is_some());
    // Paths into the old profile lead to the copy.
    let copy = own.join("workflow/run-1/reports/a.md");
    assert_eq!(fs::read_to_string(&copy).unwrap(), "evidence");
    let facts = store.setting("workflow-facts:shop").unwrap().unwrap();
    assert_eq!(facts, json!({ "log": copy }).to_string());
    let blocks: String = Connection::open(&p.own)
        .unwrap()
        .query_row("SELECT blocks_json FROM sessions WHERE id='one'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(blocks, json!([{ "file": copy }]).to_string());
    assert!(
        !contents(own).values().any(|bytes| bytes == b"secret"),
        "no credentials are copied"
    );
}

#[test]
fn repeating_an_import_adds_nothing_and_keeps_later_work() {
    let p = profiles();
    Store::import_profile(&p.own, &p.old).unwrap();
    let store = Store::open_shared(&p.own).unwrap();
    EventLog::append(&store, "run-1", &run_started(9)).unwrap();
    store
        .save_setting("workflow-contract:run-1:1", "newer")
        .unwrap();
    drop(store);
    Connection::open(&p.own)
        .unwrap()
        .execute("UPDATE sessions SET title='renamed' WHERE id='one'", [])
        .unwrap();
    session(&p.old, "three", "[]");

    let report = Store::import_profile(&p.own, &p.old).unwrap();
    assert_eq!((report.sessions, report.existing, report.runs), (1, 2, 0));
    assert_eq!(title(&p.own, "one"), "renamed");
    let store = Store::open_shared(&p.own).unwrap();
    assert_eq!(events(&store, "run-1").len(), 2);
    assert_eq!(
        store
            .setting("workflow-contract:run-1:1")
            .unwrap()
            .as_deref(),
        Some("newer")
    );
}

#[test]
fn an_import_joins_a_profile_already_in_use() {
    let p = profiles();
    let store = Store::open_shared(&p.own).unwrap();
    EventLog::append(&store, "own-run", &run_started(1)).unwrap();
    store
        .save_setting("workspace", r#"{"projects":["/mine"],"theme":"own"}"#)
        .unwrap();
    drop(store);
    Store::import_profile(&p.own, &p.old).unwrap();
    let store = Store::open_shared(&p.own).unwrap();
    assert_eq!(events(&store, "own-run"), [run_started(1)]);
    assert_eq!(events(&store, "run-1"), [run_started(7)]);
    assert!(store.setting("workflow-held:own-run").unwrap().is_none());
    let workspace: Value =
        serde_json::from_str(&store.setting("workspace").unwrap().unwrap()).unwrap();
    assert_eq!(workspace["projects"], json!(["/mine", "/work/shop"]));
    assert_eq!(workspace["theme"], "own");
}

#[test]
fn a_profile_open_in_another_app_is_read_with_its_latest_changes() {
    let p = profiles();
    let open = Connection::open(&p.old).unwrap();
    open.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;")
        .unwrap();
    open.execute("UPDATE sessions SET title='latest' WHERE id='two'", [])
        .unwrap();
    Store::import_profile(&p.own, &p.old).unwrap();
    assert_eq!(title(&p.own, "two"), "latest");
}

#[test]
fn only_a_compatible_database_is_imported() {
    let p = profiles();
    let other = p.old.with_file_name("other.db");
    Connection::open(&other)
        .unwrap()
        .execute_batch("CREATE TABLE sessions(id TEXT)")
        .unwrap();
    assert!(Store::import_profile(&p.own, &other)
        .unwrap_err()
        .contains("Not a compatible"));
    assert!(!p.own.exists(), "a refused import leaves no profile behind");
    assert!(Store::import_profile(&p.old, &p.old)
        .unwrap_err()
        .contains("own database"));
    assert!(Store::import_profile(&p.own, &p.old.with_file_name("none.db")).is_err());
}

#[test]
fn an_import_request_is_taken_once() {
    let dir = tempfile::tempdir().unwrap();
    let source = Path::new("/old/source.db");
    assert_eq!(take_import_request(dir.path()), None);
    request_import(dir.path(), source).unwrap();
    assert_eq!(take_import_request(dir.path()).as_deref(), Some(source));
    assert_eq!(take_import_request(dir.path()), None);
}

#[test]
fn suggest_only_one_compatible_desktop_profile_and_protect_its_store() {
    let root = tempfile::tempdir().unwrap();
    let profile = |name: &str| {
        let dir = root.path().join(format!("com.{name}.desktop"));
        fs::create_dir_all(&dir).unwrap();
        let db = dir.join(format!("{name}.db"));
        drop(Store::open_shared(&db).unwrap());
        db
    };
    let own = profile("traziel");
    assert!(!is_source_database(&own));
    assert_eq!(find_profile(root.path()), None);
    let first = profile("archive");
    assert!(is_source_database(&first));
    assert_eq!(find_profile(root.path()), Some(first));
    profile("archive2");
    assert_eq!(find_profile(root.path()), None);
}
