//! Engineering workflow event log, kept in the native sidecar next to the other
//! `native_*`/extra tables; the shared desktop schema is untouched and
//! `user_version` is not raised. `workflow_events` is append-only (triggers
//! refuse UPDATE and DELETE); `workflow_intents` gives every outside action a
//! unique key so a restart never requests it twice.
use super::Store;
use crate::workflow::engine::{Event, IntentState};
use crate::workflow::log::{EventLog, Stored};
use rusqlite::{params, Connection, OptionalExtension};

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS workflow_events(
    seq INTEGER PRIMARY KEY AUTOINCREMENT, run_id TEXT NOT NULL, kind TEXT NOT NULL,
    payload TEXT NOT NULL, at INTEGER NOT NULL);
  CREATE INDEX IF NOT EXISTS workflow_events_by_run ON workflow_events(run_id, seq);
  CREATE TRIGGER IF NOT EXISTS workflow_events_no_update BEFORE UPDATE ON workflow_events
    BEGIN SELECT RAISE(ABORT, 'workflow_events is append-only'); END;
  CREATE TRIGGER IF NOT EXISTS workflow_events_no_delete BEFORE DELETE ON workflow_events
    BEGIN SELECT RAISE(ABORT, 'workflow_events is append-only'); END;
  CREATE TABLE IF NOT EXISTS workflow_intents(
    run_id TEXT NOT NULL, key TEXT NOT NULL, kind TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'pending', result_json TEXT,
    requested_seq INTEGER NOT NULL, PRIMARY KEY(run_id, key));";

fn sql<T>(r: rusqlite::Result<T>) -> Result<T, String> {
    r.map_err(|e| e.to_string())
}

fn kind_and_at(event: &Event) -> Result<(String, i64), String> {
    let value = serde_json::to_value(event).map_err(|e| e.to_string())?;
    let kind = value
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let at = value
        .get("at")
        .or_else(|| value.get("verdict").and_then(|v| v.get("at")))
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    Ok((kind, at))
}

impl Store {
    fn workflow_db(&self) -> Result<&Connection, String> {
        let conn = self
            .native_db()
            .ok_or("The workflow store is not available in this data directory.")?;
        sql(conn.execute_batch(SCHEMA))?;
        Ok(conn)
    }

    /// Intent rows of a run: `(key, kind, state)`; an index over the log.
    pub fn workflow_intents(&self, run: &str) -> Result<Vec<(String, String, String)>, String> {
        let conn = self.workflow_db()?;
        let mut stmt = sql(conn.prepare(
            "SELECT key, kind, state FROM workflow_intents WHERE run_id=?1 ORDER BY requested_seq",
        ))?;
        let rows = sql(stmt.query_map([run], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))))?;
        sql(rows.collect())
    }

    /// Runs with stored events, oldest first.
    pub fn workflow_runs(&self) -> Result<Vec<String>, String> {
        let conn = self.workflow_db()?;
        let mut stmt =
            sql(conn
                .prepare("SELECT run_id FROM workflow_events GROUP BY run_id ORDER BY MIN(seq)"))?;
        let rows = sql(stmt.query_map([], |r| r.get(0)))?;
        sql(rows.collect())
    }
}

impl EventLog for Store {
    fn append(&self, run: &str, event: &Event) -> Result<Option<u64>, String> {
        let conn = self.workflow_db()?;
        let payload = serde_json::to_string(event).map_err(|e| e.to_string())?;
        let (kind, at) = kind_and_at(event)?;
        let tx = sql(conn.unchecked_transaction())?;
        if let Event::IntentRequested { key, intent, .. } = event {
            let exists: Option<i64> = sql(tx
                .query_row(
                    "SELECT 1 FROM workflow_intents WHERE run_id=?1 AND key=?2",
                    params![run, key],
                    |r| r.get(0),
                )
                .optional())?;
            if exists.is_some() {
                return Ok(None);
            }
            let intent_kind = serde_json::to_value(intent)
                .ok()
                .and_then(|v| v.get("kind").and_then(|k| k.as_str()).map(String::from))
                .unwrap_or_default();
            sql(tx.execute(
                "INSERT INTO workflow_events(run_id,kind,payload,at) VALUES(?1,?2,?3,?4)",
                params![run, kind, payload, at],
            ))?;
            let seq = tx.last_insert_rowid();
            sql(tx.execute(
                "INSERT INTO workflow_intents(run_id,key,kind,state,requested_seq) VALUES(?1,?2,?3,'pending',?4)",
                params![run, key, intent_kind, seq],
            ))?;
            sql(tx.commit())?;
            return Ok(Some(seq as u64));
        }
        sql(tx.execute(
            "INSERT INTO workflow_events(run_id,kind,payload,at) VALUES(?1,?2,?3,?4)",
            params![run, kind, payload, at],
        ))?;
        let seq = tx.last_insert_rowid();
        let finished = match event {
            Event::IntentCompleted { key, session, .. } => Some((
                key,
                IntentState::Done {
                    session: session.clone(),
                },
            )),
            Event::IntentFailed { key, error, .. } => Some((
                key,
                IntentState::Failed {
                    error: error.clone(),
                },
            )),
            _ => None,
        };
        if let Some((key, state)) = finished {
            let label = if matches!(state, IntentState::Done { .. }) {
                "done"
            } else {
                "failed"
            };
            let result = serde_json::to_string(&state).map_err(|e| e.to_string())?;
            sql(tx.execute(
                "UPDATE workflow_intents SET state=?3, result_json=?4 WHERE run_id=?1 AND key=?2",
                params![run, key, label, result],
            ))?;
        }
        sql(tx.commit())?;
        Ok(Some(seq as u64))
    }

    fn load(&self, run: &str) -> Result<Vec<Stored>, String> {
        let conn = self.workflow_db()?;
        let mut stmt =
            sql(conn
                .prepare("SELECT seq, payload FROM workflow_events WHERE run_id=?1 ORDER BY seq"))?;
        let rows =
            sql(stmt.query_map([run], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))))?;
        let mut out = Vec::new();
        for row in rows {
            let (seq, payload) = sql(row)?;
            let event = serde_json::from_str(&payload)
                .map_err(|e| format!("Cannot read workflow event {seq}: {e}"))?;
            out.push(Stored {
                seq: seq as u64,
                run: run.into(),
                event,
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_append_only_and_intents_unique() {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let started = Event::RunStarted {
            request_id: "q".into(),
            project: "/p".into(),
            at: 1,
        };
        assert_eq!(store.append("r", &started).unwrap(), Some(1));
        let conn = store.workflow_db().unwrap();
        assert!(conn
            .execute("UPDATE workflow_events SET payload='{}'", [])
            .unwrap_err()
            .to_string()
            .contains("append-only"));
        assert!(conn.execute("DELETE FROM workflow_events", []).is_err());
        let intent = crate::workflow::engine::Intent::Stop {
            ticket: "a".into(),
            session: "s".into(),
        };
        let request = Event::IntentRequested {
            key: intent.key(),
            intent,
            at: 2,
        };
        assert_eq!(store.append("r", &request).unwrap(), Some(2));
        assert_eq!(store.append("r", &request).unwrap(), None);
        assert_eq!(store.append("other", &request).unwrap(), Some(3));
        assert_eq!(EventLog::load(&store, "r").unwrap().len(), 2);
    }
}
