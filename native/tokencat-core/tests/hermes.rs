use rusqlite::Connection;
use serde_json::json;
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
use tokencat_core::{hermes, model::*, pricing::PricingCatalog, store::Store, Engine};

struct Fixture {
    home: PathBuf,
    config: CoreConfig,
}

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let home = std::env::temp_dir().join(format!(
            "tokencat-hermes-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&home).unwrap();
        let config =
            serde_json::from_value(json!({"home":home,"database_path":home.join("ledger.db")}))
                .unwrap();
        Self { home, config }
    }

    fn db(&self, profile: &str) -> Connection {
        let root = self.home.join(".hermes").join(profile);
        fs::create_dir_all(&root).unwrap();
        let db = Connection::open(root.join("state.db")).unwrap();
        db.execute_batch("
            PRAGMA journal_mode=WAL;
            PRAGMA wal_autocheckpoint=0;
            CREATE TABLE sessions(id TEXT PRIMARY KEY,parent_session_id TEXT,title TEXT,input_tokens INTEGER);
            CREATE TABLE session_model_usage(session_id TEXT,model TEXT,billing_provider TEXT,task TEXT,
                api_call_count INTEGER,input_tokens INTEGER,output_tokens INTEGER,cache_read_tokens INTEGER,
                cache_write_tokens INTEGER,reasoning_tokens INTEGER,last_seen REAL,billing_base_url TEXT);
            INSERT INTO sessions VALUES('PRIVATE_ID',NULL,'PRIVATE_TITLE',100);
            INSERT INTO session_model_usage VALUES('PRIVATE_ID','deepseek-flash','deepseek','',2,100,40,500,10,15,100.25,'PRIVATE_URL');").unwrap();
        db
    }

    fn scan(&self, remote: Option<&str>) -> ScanReport {
        Engine::open(self.config.clone())
            .unwrap()
            .scan_with_hermes(remote)
            .unwrap()
    }

    fn store(&self) -> Store {
        Store::open(&self.config.database_path).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.home);
    }
}

#[test]
fn profiles_auxiliary_tasks_and_switched_models_count_once_without_bodies() {
    let f = Fixture::new();
    let db = f.db("");
    let _profile = f.db("profiles/PRIVATE_PROFILE");
    db.execute_batch("
        INSERT INTO session_model_usage VALUES('PRIVATE_ID','deepseek-flash','deepseek','approval',1,5,2,0,0,1,100.5,NULL);
        INSERT INTO session_model_usage VALUES('PRIVATE_ID','gpt-5.4','openai','',1,50,25,0,0,2,100.75,NULL);
        INSERT INTO sessions VALUES('child','PRIVATE_ID','PRIVATE_TITLE',8);
        INSERT INTO session_model_usage VALUES('child','gpt-5.4','openai','',1,8,0,0,0,0,101,NULL);
    ").unwrap();
    let wal = f.home.join(".hermes/state.db-wal");
    let before = fs::read(&wal).unwrap();
    let report = f.scan(None);
    assert!(report.warnings.is_empty());
    assert_eq!(report.events_upserted, 5);
    assert_eq!(fs::read(&wal).unwrap(), before);
    let store = f.store();
    let events = store.events().unwrap();
    let sessions = store.sessions().unwrap();
    assert_eq!(sessions.len(), 3);
    assert!(sessions.iter().any(|s| s
        .parent_id
        .as_ref()
        .is_some_and(|p| sessions.iter().any(|r| &r.id == p))));
    assert_eq!(
        events.iter().map(|e| e.tokens.known_total()).sum::<u64>(),
        1390
    );
    assert_eq!(events[0].tokens.output, Some(40));
    assert_eq!(events[0].tokens.reasoning, Some(15));
    assert_eq!(events[0].tokens.cache_write, Some(10));
    assert_eq!(events[0].timestamp_ms, 100250);
    assert_eq!(events[0].provider, Provider::Hermes);
    assert!(!serde_json::to_string(&(events, sessions, report))
        .unwrap()
        .contains("PRIVATE"));
}

#[test]
fn wal_increments_survive_restart_mirrors_and_removed_sources() {
    let f = Fixture::new();
    let db = f.db("");
    let row: String = db.query_row(hermes::USAGE_SQL, [""], |r| r.get(0)).unwrap();
    assert_eq!(f.scan(Some(&row)).events_upserted, 1);
    assert_eq!(f.scan(None).files_changed, 0);
    db.execute_batch(
        "UPDATE session_model_usage SET api_call_count=3,input_tokens=125,cache_read_tokens=800,
        output_tokens=60,reasoning_tokens=25,last_seen=86500.5",
    )
    .unwrap();
    assert_eq!(f.scan(Some(&row)).events_upserted, 1);
    let store = f.store();
    assert_eq!(
        store.events_between(0, 86400000).unwrap()[0].tokens.total,
        Some(650)
    );
    let new = store.events_between(86400000, 172800000).unwrap();
    assert_eq!(new.len(), 1);
    assert_eq!(new[0].tokens.total, Some(345));
    assert_eq!(new[0].tokens.reasoning, Some(10));
    assert_eq!(new[0].attribution, "explicit");
    db.execute_batch("DELETE FROM session_model_usage").unwrap();
    assert_eq!(f.scan(None).events_upserted, 0);
    assert_eq!(f.scan(Some(&row)).events_upserted, 0);
    assert_eq!(store.events().unwrap().len(), 2);
}

#[test]
fn aggregates_use_tier_ranges_instead_of_a_single_request_limit() {
    let f = Fixture::new();
    let db = f.db("");
    db.execute_batch("UPDATE session_model_usage SET cache_write_tokens=0")
        .unwrap();
    f.scan(None);
    let event = f.store().events().unwrap().pop().unwrap();
    let raw = json!({"deepseek-flash":{"litellm_provider":"deepseek","max_input_tokens":500,
        "input_cost_per_token":0.000002,"output_cost_per_token":0.000005,
        "cache_read_input_token_cost":0.000001,
        "input_cost_per_token_above_1k_tokens":0.000004,
        "cache_read_input_token_cost_above_1k_tokens":0.000002,
        "output_cost_per_token_above_1k_tokens":0.00001}});
    let cost = PricingCatalog::from_json(&raw.to_string(), "2026-10-01")
        .unwrap()
        .price(&event);
    assert!(cost.uncertain);
    assert_eq!(cost.priced_tokens, 640);
    assert!(cost.tier_max_extra_units > 0);
}

#[test]
fn malformed_counts_do_not_leak_source_values_or_block_other_rows() {
    let f = Fixture::new();
    let db = f.db("");
    db.execute_batch("INSERT INTO session_model_usage VALUES('PRIVATE_ID','unknown','','bad',1,-1,0,0,0,0,100,NULL)").unwrap();
    let report = f.scan(Some("PRIVATE_INVALID_JSON"));
    assert_eq!(report.events_upserted, 1);
    assert_eq!(report.warnings.len(), 2);
    assert!(!report.warnings.join("").contains("PRIVATE"));
}
