//! Hermes keeps cumulative counters per session, model, billing route and task.
//! Both local and SSH readers execute this same projection. Never select messages,
//! titles, billing URLs, model config, or the overlapping sessions token totals.
use crate::{model::*, store::Store};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path, time::Duration};

pub const USAGE_SQL: &str = "
SELECT json_object(
    'profile', ?1, 'session', u.session_id, 'parent', s.parent_session_id,
    'model', u.model, 'provider', u.billing_provider, 'task', u.task,
    'last_ms', CAST(MAX(u.last_seen) * 1000 AS INTEGER),
    'counts', json_object('calls', SUM(u.api_call_count),
        'input', SUM(u.input_tokens), 'output', SUM(u.output_tokens),
        'read', SUM(u.cache_read_tokens), 'write', SUM(u.cache_write_tokens),
        'reasoning', SUM(u.reasoning_tokens)))
FROM session_model_usage u JOIN sessions s ON s.id = u.session_id
GROUP BY u.session_id, u.model, u.billing_provider, u.task";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    profile: String,
    session: String,
    parent: Option<String>,
    model: String,
    provider: String,
    task: String,
    last_ms: Option<i64>,
    counts: Counts,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Counts {
    calls: u64,
    input: u64,
    output: u64,
    read: u64,
    write: u64,
    reasoning: u64,
}

impl Counts {
    fn delta(&self, old: &Self) -> Option<Tokens> {
        let output = self.output.checked_sub(old.output)?;
        let reasoning = self.reasoning.checked_sub(old.reasoning)?;
        let mut tokens = Tokens {
            input_uncached: Some(self.input.checked_sub(old.input)?),
            cache_read: Some(self.read.checked_sub(old.read)?),
            cache_write: Some(self.write.checked_sub(old.write)?),
            // Hermes CanonicalUsage includes reasoning in output.
            output: Some(output.max(reasoning)),
            reasoning: Some(reasoning),
            ..Tokens::default()
        };
        tokens.total = Some(tokens.known_total());
        Some(tokens)
    }
}

fn digest(value: &impl Serialize) -> String {
    format!("{:x}", Sha256::digest(serde_json::to_vec(value).unwrap()))
}

fn read_db(path: &Path, profile: &str) -> CoreResult<Vec<String>> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| e.to_string())?;
    db.busy_timeout(Duration::from_secs(2))
        .map_err(|e| e.to_string())?;
    db.pragma_update(None, "query_only", true)
        .map_err(|e| e.to_string())?;
    let mut statement = db.prepare(USAGE_SQL).map_err(|e| e.to_string())?;
    let rows = statement
        .query_map([profile], |row| row.get(0))
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

fn local_rows(config: &CoreConfig, report: &mut ScanReport) -> CoreResult<Vec<String>> {
    let mut root = config.home.join(".hermes");
    if std::env::var_os("HOME").as_deref() == Some(config.home.as_os_str()) {
        if let Some(path) = std::env::var_os("HERMES_HOME").filter(|p| !p.is_empty()) {
            root = path.into();
        }
    }
    // HERMES_HOME may point directly at a named profile. Use the same key
    // when that database is later discovered from the default Hermes home.
    let mut databases = vec![root.join("state.db")];
    let profiles = root.join("profiles");
    if profiles.is_dir() {
        for entry in profiles.read_dir().map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            databases.push(entry.path().join("state.db"));
        }
    }
    let mut rows = Vec::new();
    for path in databases {
        if path.is_file() {
            let profile = path
                .parent()
                .filter(|dir| dir.parent().and_then(Path::file_name) == Some("profiles".as_ref()))
                .and_then(Path::file_name)
                .unwrap_or_default()
                .to_string_lossy();
            report.files_discovered += 1;
            match read_db(&path, &profile) {
                Ok(records) => rows.extend(records),
                Err(error) => report.warnings.push(format!("Hermes state.db: {error}")),
            }
        }
    }
    Ok(rows)
}

const CURSOR: &str = "hermes:usage";

pub fn collect(
    store: &Store,
    config: &CoreConfig,
    remote: Option<&str>,
    report: &mut ScanReport,
) -> CoreResult<()> {
    let local = local_rows(config, report)?;
    if remote.is_some() {
        report.files_discovered += 1;
    }
    // The same profile can be observed both locally and over SSH. Fold mirrors
    // before subtracting the high-water marks, including after a restart.
    let mut rows = BTreeMap::new();
    for line in local
        .iter()
        .map(String::as_str)
        .chain(remote.into_iter().flat_map(str::lines))
    {
        let Ok(row) = serde_json::from_str::<Row>(line) else {
            report.warnings.push("Hermes: invalid usage row".into());
            continue;
        };
        let key = digest(&(
            &row.profile,
            &row.session,
            &row.model,
            &row.provider,
            &row.task,
        ));
        if rows
            .get(&key)
            .is_none_or(|old: &Row| old.last_ms < row.last_ms)
        {
            rows.insert(key, row);
        }
    }
    if rows.is_empty() {
        return Ok(());
    }
    let mut previous_hash = String::new();
    let mut counters: BTreeMap<String, Counts> = match store.load_cursor(CURSOR)? {
        Some(cursor) => {
            previous_hash = cursor.head_hash;
            serde_json::from_value(cursor.parser_state).map_err(|e| e.to_string())?
        }
        None => BTreeMap::new(),
    };
    let mut sessions = BTreeMap::new();
    let mut events = Vec::new();
    for (key, row) in rows {
        let old = counters.entry(key.clone()).or_default();
        let Some(tokens) = row.counts.delta(old) else {
            report
                .warnings
                .push("Hermes: cumulative counts decreased, retained previous usage".into());
            continue;
        };
        if tokens.total == Some(0) {
            continue;
        }
        let session_id = digest(&(&row.profile, &row.session));
        sessions
            .entry(session_id.clone())
            .or_insert_with(|| SessionMetadata {
                id: session_id.clone(),
                provider: Provider::Hermes,
                parent_id: row.parent.as_ref().map(|p| digest(&(&row.profile, p))),
                project_path: None,
                title: None,
            });
        let timestamp = row.last_ms.filter(|t| *t > 0);
        let aggregate = row.counts.calls.checked_sub(old.calls) != Some(1);
        events.push(UsageEvent {
            id: format!("{key}:{}", digest(&row.counts)),
            provider: Provider::Hermes,
            session_id,
            timestamp_ms: timestamp.unwrap_or_default(),
            revision_ms: timestamp,
            uncertain_time: timestamp.is_none().then(TimeBounds::default),
            model: (!row.model.is_empty() && row.model != "unknown").then_some(row.model),
            model_provider: (!row.provider.is_empty()).then_some(row.provider),
            attribution: if aggregate {
                "hermes_aggregate"
            } else {
                "explicit"
            }
            .into(),
            incomplete: timestamp.is_none()
                || row.counts.reasoning - old.reasoning > row.counts.output - old.output,
            tokens,
        });
        *old = row.counts;
    }
    if events.is_empty() {
        return Ok(());
    }
    let cursor = SourceCursor {
        identity: CURSOR.into(),
        path: CURSOR.into(),
        offset: 0,
        length: counters.len() as u64,
        modified_ns: report.checked_at_ms.to_string(),
        head_hash: digest(&counters),
        parser_state: serde_json::to_value(counters).map_err(|e| e.to_string())?,
    };
    let sessions: Vec<_> = sessions.into_values().collect();
    store.commit_deltas(&cursor, &sessions, &events, &previous_hash)?;
    report.events_upserted += events.len();
    report.files_changed += 1;
    Ok(())
}
