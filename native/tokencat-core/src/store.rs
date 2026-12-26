use crate::model::*;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{de::DeserializeOwned, Serialize};
use std::{path::Path, time::Duration};

// Order the compound query directly so SQLite can merge the two index scans.
const EVENTS_BETWEEN: &str = "
    SELECT payload,timestamp_ms,provider,id FROM events
    WHERE timestamp_ms>=?1 AND timestamp_ms<?2
      AND json_extract(payload,'$.uncertain_time') IS NULL
    UNION ALL
    SELECT payload,timestamp_ms,provider,id FROM events
    WHERE timestamp_ms=0
      AND json_extract(payload,'$.uncertain_time') IS NOT NULL
      AND (json_extract(payload,'$.uncertain_time.since_ms') IS NULL OR json_extract(payload,'$.uncertain_time.since_ms')<?2)
      AND (json_extract(payload,'$.uncertain_time.until_ms') IS NULL OR json_extract(payload,'$.uncertain_time.until_ms')>?1)
    ORDER BY timestamp_ms,provider,id";

pub struct Store {
    connection: Connection,
}

fn encoded<T: Serialize>(value: &T) -> CoreResult<String> {
    serde_json::to_string(value).map_err(|error| error.to_string())
}

fn decoded<T: DeserializeOwned>(value: String) -> CoreResult<T> {
    serde_json::from_str(&value).map_err(|error| error.to_string())
}

impl Store {
    pub fn open(path: &Path) -> CoreResult<Self> {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let connection = Connection::open(path).map_err(|error| error.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
                .map_err(|error| error.to_string())?;
        }
        Self::from_connection(connection)
    }

    fn from_connection(connection: Connection) -> CoreResult<Self> {
        connection
            .busy_timeout(Duration::from_secs(5))
            .map_err(|error| error.to_string())?;
        let version: u32 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(|error| error.to_string())?;
        if version > 1 {
            return Err(format!("Unsupported database schema version {version}"));
        }
        connection.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=FULL;
             PRAGMA foreign_keys=ON;
             BEGIN IMMEDIATE;
             CREATE TABLE IF NOT EXISTS cursors(identity TEXT PRIMARY KEY, path TEXT NOT NULL, payload TEXT NOT NULL);
             CREATE INDEX IF NOT EXISTS cursors_path ON cursors(path);
             CREATE TABLE IF NOT EXISTS sessions(provider TEXT NOT NULL, id TEXT NOT NULL, payload TEXT NOT NULL, PRIMARY KEY(provider,id));
             CREATE TABLE IF NOT EXISTS events(provider TEXT NOT NULL, id TEXT NOT NULL, timestamp_ms INTEGER NOT NULL, revision_ms INTEGER NOT NULL, payload TEXT NOT NULL, PRIMARY KEY(provider,id));
             CREATE INDEX IF NOT EXISTS events_order ON events(timestamp_ms,provider,id);
             DROP INDEX IF EXISTS events_timestamp;
             CREATE TABLE IF NOT EXISTS states(provider TEXT NOT NULL, session_id TEXT NOT NULL, kind TEXT NOT NULL, timestamp_ms INTEGER NOT NULL, payload TEXT NOT NULL, PRIMARY KEY(provider,session_id,kind));
             CREATE TABLE IF NOT EXISTS source_events(identity TEXT NOT NULL, provider TEXT NOT NULL, event_id TEXT NOT NULL, PRIMARY KEY(identity,provider,event_id));
             CREATE TABLE IF NOT EXISTS source_states(identity TEXT NOT NULL, provider TEXT NOT NULL, session_id TEXT NOT NULL, kind TEXT NOT NULL, PRIMARY KEY(identity,provider,session_id,kind));
             CREATE TABLE IF NOT EXISTS metadata(key TEXT PRIMARY KEY, payload TEXT NOT NULL);
             PRAGMA user_version=1;
             COMMIT;"
        ).map_err(|error| error.to_string())?;
        Ok(Self { connection })
    }

    pub fn load_cursor(&self, identity: &str) -> CoreResult<Option<SourceCursor>> {
        let payload = self
            .connection
            .query_row(
                "SELECT payload FROM cursors WHERE identity=?1",
                [identity],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|error| error.to_string())?;
        payload.map(decoded).transpose()
    }

    pub fn outdated_source_at(&self, path: &str, version: u64) -> CoreResult<bool> {
        self.connection.query_row("SELECT EXISTS(SELECT 1 FROM cursors WHERE path=?1
            AND coalesce(json_extract(payload,'$.parser_state.analysis_version'),0)<>?2)",
            params![path,version], |row|row.get(0)).map_err(|e|e.to_string())
    }

    /// Usage, parser state and offset become durable in one transaction.
    pub fn commit_source(
        &self,
        cursor: &SourceCursor,
        sessions: &[SessionMetadata],
        events: &[UsageEvent],
        states: &[ObservedState],
    ) -> CoreResult<()> {
        self.commit_usage(cursor, sessions, events, states, false, None)
    }

    /// Deltas are only valid against the counters used to calculate them.
    pub(crate) fn commit_deltas(
        &self, cursor: &SourceCursor, sessions: &[SessionMetadata], events: &[UsageEvent],
        previous_hash: &str,
    ) -> CoreResult<()> {
        self.commit_usage(cursor, sessions, events, &[], false, Some(previous_hash))
    }

    /// Replace results of an older analyzer atomically; ordinary log rotation
    /// still retains history. Shared obsolete IDs represent copies of the same
    /// superseded result; retire those too, even when a copy is unavailable.
    pub fn reparse_source(
        &self, cursor: &SourceCursor, sessions: &[SessionMetadata],
        events: &[UsageEvent], states: &[ObservedState],
    ) -> CoreResult<()> {
        self.commit_usage(cursor, sessions, events, states, true, None)
    }

    fn commit_usage(
        &self, cursor: &SourceCursor, sessions: &[SessionMetadata],
        events: &[UsageEvent], states: &[ObservedState], replace: bool, expected_hash: Option<&str>,
    ) -> CoreResult<()> {
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|error| error.to_string())?;
        let old: Option<String> = transaction
            .query_row(
                "SELECT payload FROM cursors WHERE identity=?1",
                [&cursor.identity],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| error.to_string())?;
        let previous: Option<SourceCursor> = old.map(decoded).transpose()?;
        if let Some(expected) = expected_hash {
            if previous.as_ref().map_or("", |c| c.head_hash.as_str()) != expected {
                return Err("Usage changed during another scan. Rerun to collect newer counts.".into());
            }
        }
        if let Some(previous) = previous {
            if generation(&previous) != generation(cursor) {
                retire_source(&transaction, &cursor.identity)?;
            }
        }
        let retired = {
            let mut statement = transaction
                .prepare("SELECT identity FROM cursors WHERE path=?1 AND identity<>?2")
                .map_err(|error| error.to_string())?;
            let rows = statement
                .query_map(params![cursor.path, cursor.identity], |row| {
                    row.get::<_, String>(0)
                })
                .map_err(|error| error.to_string())?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|error| error.to_string())?
        };
        let replaced: Vec<(String, String)> = if replace {
            let mut ids=Vec::new();
            for identity in std::iter::once(&cursor.identity).chain(retired.iter()) {
                let mut statement = transaction.prepare("SELECT provider,event_id FROM source_events WHERE identity=?1")
                    .map_err(|e| e.to_string())?;
                let rows = statement.query_map([identity], |row| Ok((row.get(0)?, row.get(1)?)))
                    .map_err(|e| e.to_string())?;
                ids.extend(rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?);
                transaction.execute("DELETE FROM source_events WHERE identity=?1", [identity])
                    .map_err(|e| e.to_string())?;
            }
            ids
        } else { Vec::new() };
        for identity in retired {
            retire_source(&transaction, &identity)?;
        }
        for session in sessions {
            transaction.execute("INSERT INTO sessions(provider,id,payload) VALUES(?1,?2,?3) ON CONFLICT(provider,id) DO UPDATE SET payload=excluded.payload", params![session.provider.as_str(), session.id, encoded(session)?]).map_err(|error| error.to_string())?;
        }
        for event in events {
            let mut revised = event.clone();
            if let Some(bounds) = &mut revised.uncertain_time {
                revised.timestamp_ms = 0;
                // Observation is an upper time bound, never the occurrence date.
                bounds.until_ms.get_or_insert_with(|| chrono::Utc::now().timestamp_millis().saturating_add(1));
            }
            let old: Option<String> = transaction
                .query_row(
                    "SELECT payload FROM events WHERE provider=?1 AND id=?2",
                    params![event.provider.as_str(), event.id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| error.to_string())?;
            if let Some(old) = old {
                let old: UsageEvent = decoded(old)?;
                revised.model = revised.model.or(old.model.clone());
                revised.model_provider = revised.model_provider.or(old.model_provider.clone());
                if old.uncertain_time.is_none() {
                    revised.timestamp_ms = old.timestamp_ms;
                    revised.uncertain_time = None;
                } else if let (Some(old),Some(next)) = (old.uncertain_time.as_ref(),revised.uncertain_time.as_mut()) {
                    next.since_ms = old.since_ms.into_iter().chain(next.since_ms).max();
                    next.until_ms = old.until_ms.into_iter().chain(next.until_ms).min();
                }
                if old.tokens.upper_key() > revised.tokens.upper_key() {
                    revised.tokens = old.tokens;
                    revised.model = old.model.or(revised.model);
                    revised.model_provider = old.model_provider.or(revised.model_provider);
                    revised.incomplete = true;
                }
                revised.revision_ms = Some(old.revision_ms.unwrap_or(old.timestamp_ms)
                    .max(event.revision_ms.unwrap_or(event.timestamp_ms)));
            }
            transaction.execute("INSERT INTO events(provider,id,timestamp_ms,revision_ms,payload) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(provider,id) DO UPDATE SET timestamp_ms=excluded.timestamp_ms,revision_ms=excluded.revision_ms,payload=excluded.payload", params![revised.provider.as_str(), revised.id, revised.timestamp_ms, revised.revision_ms.unwrap_or(revised.timestamp_ms), encoded(&revised)?]).map_err(|error| error.to_string())?;
            transaction.execute("INSERT OR IGNORE INTO source_events(identity,provider,event_id) VALUES(?1,?2,?3)", params![cursor.identity, event.provider.as_str(), event.id]).map_err(|error| error.to_string())?;
        }
        for (provider, id) in replaced {
            if !events.iter().any(|event| event.provider.as_str()==provider && event.id==id) {
                transaction.execute("DELETE FROM source_events WHERE provider=?1 AND event_id=?2", params![provider,id])
                    .map_err(|e|e.to_string())?;
                transaction.execute("DELETE FROM events WHERE provider=?1 AND id=?2", params![provider,id])
                    .map_err(|e|e.to_string())?;
            }
        }
        for state in states {
            transaction.execute("INSERT INTO states(provider,session_id,kind,timestamp_ms,payload) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(provider,session_id,kind) DO UPDATE SET timestamp_ms=excluded.timestamp_ms,payload=excluded.payload WHERE excluded.timestamp_ms>=states.timestamp_ms", params![state.provider.as_str(), state.session_id, state.kind, state.timestamp_ms, encoded(state)?]).map_err(|error| error.to_string())?;
            transaction.execute("INSERT OR IGNORE INTO source_states(identity,provider,session_id,kind) VALUES(?1,?2,?3,?4)", params![cursor.identity, state.provider.as_str(), state.session_id, state.kind]).map_err(|error| error.to_string())?;
        }
        transaction.execute("INSERT INTO cursors(identity,path,payload) VALUES(?1,?2,?3) ON CONFLICT(identity) DO UPDATE SET path=excluded.path,payload=excluded.payload", params![cursor.identity, cursor.path, encoded(cursor)?]).map_err(|error| error.to_string())?;
        transaction.commit().map_err(|error| error.to_string())
    }

    pub fn save_scan(&self, report: &ScanReport) -> CoreResult<()> {
        self.connection.execute("INSERT INTO metadata(key,payload) VALUES('last_scan',?1) ON CONFLICT(key) DO UPDATE SET payload=excluded.payload", [encoded(report)?]).map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Consolidate identities only after the adapter has observed evidence that
    /// they refer to the same request. Missing source files never trigger this.
    pub fn merge_event_ids(
        &self,
        provider: Provider,
        canonical: &str,
        retired: &[String],
    ) -> CoreResult<()> {
        let transaction = self.connection.unchecked_transaction().map_err(|e| e.to_string())?;
        let mut best: Option<(i64, UsageEvent)> = None;
        let mut earliest: Option<i64> = None;
        for id in std::iter::once(canonical).chain(retired.iter().map(String::as_str)) {
            let row: Option<(i64, i64, String)> = transaction.query_row(
                "SELECT timestamp_ms,revision_ms,payload FROM events WHERE provider=?1 AND id=?2",
                params![provider.as_str(), id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            ).optional().map_err(|e| e.to_string())?;
            if let Some((timestamp, revision, payload)) = row {
                let event: UsageEvent = decoded(payload)?;
                if event.uncertain_time.is_none() {
                    earliest = Some(earliest.map_or(timestamp, |old| old.min(timestamp)));
                }
                if best.as_ref().is_none_or(|(old_revision, old)|
                    (event.tokens.upper_key(), revision) > (old.tokens.upper_key(), *old_revision)) {
                    best = Some((revision, event));
                }
            }
        }
        if let Some((revision, mut event)) = best {
            event.id = canonical.into();
            if let Some(timestamp) = earliest {
                event.timestamp_ms = timestamp;
                event.uncertain_time = None;
            }
            transaction.execute(
                "INSERT INTO events(provider,id,timestamp_ms,revision_ms,payload) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(provider,id) DO UPDATE SET timestamp_ms=excluded.timestamp_ms,revision_ms=excluded.revision_ms,payload=excluded.payload",
                params![provider.as_str(), canonical, event.timestamp_ms, revision, encoded(&event)?],
            ).map_err(|e| e.to_string())?;
            for id in retired.iter().filter(|id| id.as_str() != canonical) {
                transaction.execute(
                    "INSERT OR IGNORE INTO source_events(identity,provider,event_id) SELECT identity,provider,?1 FROM source_events WHERE provider=?2 AND event_id=?3",
                    params![canonical, provider.as_str(), id],
                ).map_err(|e| e.to_string())?;
                transaction.execute("DELETE FROM source_events WHERE provider=?1 AND event_id=?2",
                    params![provider.as_str(), id]).map_err(|e| e.to_string())?;
                transaction.execute("DELETE FROM events WHERE provider=?1 AND id=?2",
                    params![provider.as_str(), id]).map_err(|e| e.to_string())?;
            }
        }
        transaction.commit().map_err(|e| e.to_string())
    }

    fn records<T: DeserializeOwned>(&self, sql: &str) -> CoreResult<Vec<T>> {
        let mut statement = self
            .connection
            .prepare(sql)
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|error| error.to_string())?;
        rows.map(|row| decoded(row.map_err(|error| error.to_string())?))
            .collect()
    }

    pub fn events(&self) -> CoreResult<Vec<UsageEvent>> {
        self.records("SELECT payload FROM events ORDER BY timestamp_ms,provider,id")
    }
    pub fn events_between(&self, since: i64, until: i64) -> CoreResult<Vec<UsageEvent>> {
        let mut statement = self
            .connection
            .prepare(EVENTS_BETWEEN)
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map(params![since, until], |row| row.get::<_, String>(0))
            .map_err(|error| error.to_string())?;
        rows.map(|row| decoded(row.map_err(|error| error.to_string())?))
            .collect()
    }
    pub fn sessions(&self) -> CoreResult<Vec<SessionMetadata>> {
        self.records("SELECT payload FROM sessions ORDER BY provider,id")
    }
    pub fn states(&self) -> CoreResult<Vec<ObservedState>> {
        self.records("SELECT payload FROM states ORDER BY provider,session_id,kind")
    }
    pub fn last_scan(&self) -> CoreResult<Option<ScanReport>> {
        let payload = self
            .connection
            .query_row(
                "SELECT payload FROM metadata WHERE key='last_scan'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|error| error.to_string())?;
        payload.map(decoded).transpose()
    }
}

fn generation(cursor: &SourceCursor) -> u64 {
    cursor
        .parser_state
        .get("generation")
        .and_then(|value| value.as_u64())
        .unwrap_or(0)
}

fn retire_source(transaction: &Transaction<'_>, identity: &str) -> CoreResult<()> {
    for table in ["source_events", "source_states", "cursors"] {
        transaction
            .execute(
                &format!("DELETE FROM {table} WHERE identity=?1"),
                [identity],
            )
            .map_err(|error| error.to_string())?;
    }
    // Provider logs may be rotated or deleted. They are not the retention
    // authority for the user's ledger; stable event IDs reconcile replay.
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_ledger_uses_ordered_index_without_sorting() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "PRAGMA user_version=1;
             CREATE TABLE events(provider TEXT, id TEXT, timestamp_ms INTEGER, revision_ms INTEGER,
                                 payload TEXT, PRIMARY KEY(provider,id));
             CREATE INDEX events_timestamp ON events(timestamp_ms);
             INSERT INTO events VALUES ('codex','b',10,0,'{}'), ('claude','z',10,0,'{}'),
                 ('claude','a',10,0,'{}'), ('claude','later',20,0,'{}'),
                 ('codex','unknown',0,0,'{\"uncertain_time\":{}}');",
        )
        .unwrap();
        let store = Store::from_connection(db).unwrap();
        let mut query = store.connection.prepare(EVENTS_BETWEEN).unwrap();
        let ids = query
            .query_map(params![10, 20], |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(ids, ["unknown", "a", "z", "b"]);
        assert_eq!(query.get_status(rusqlite::StatementStatus::Sort), 0);
    }
}
