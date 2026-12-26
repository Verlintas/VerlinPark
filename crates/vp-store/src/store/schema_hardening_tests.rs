//! Schema/open hardening regression tests (ADR-0301: ST-11/ST-12).

use super::*;
use tempfile::TempDir;

#[test]
fn fresh_database_records_version_ledger_and_private_permissions() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    let store = Store::open(data.path()).unwrap();
    let project = store
        .add_project(repo.path().to_str().unwrap(), Some("hardening"))
        .unwrap();
    let session = store.create_session(&project.id, "schema perms").unwrap();
    store
        .append_event(&session.id, "test.event", serde_json::json!({"ok": true}))
        .unwrap();
    let db_path = data.path().join("verlinpark.db");
    {
        let conn = Connection::open(&db_path).unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, STORE_SCHEMA_VERSION);
        let mut stmt = conn
            .prepare("SELECT version FROM schema_migrations ORDER BY version ASC")
            .unwrap();
        let versions = stmt
            .query_map([], |row| row.get::<_, i64>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            versions,
            super::schema_guard::SCHEMA_MIGRATIONS
                .iter()
                .map(|migration| migration.version)
                .collect::<Vec<_>>()
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let db_mode = std::fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(db_mode, 0o600, "database must be private");
        let mirror = data
            .path()
            .join("sessions")
            .join(&session.id)
            .join("events.jsonl");
        let mirror_mode = std::fs::metadata(&mirror).unwrap().permissions().mode() & 0o777;
        assert_eq!(mirror_mode, 0o600, "event mirror must be private");
    }
}

#[test]
fn opens_and_migrates_a_pre_hardening_v1_database() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    let db_path = data.path().join("verlinpark.db");
    {
        let store = Store::open(data.path()).unwrap();
        let project = store
            .add_project(repo.path().to_str().unwrap(), Some("legacy"))
            .unwrap();
        store.create_session(&project.id, "legacy session").unwrap();
    }
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "DROP TABLE IF EXISTS claims;
             DROP TABLE IF EXISTS schema_migrations;
             ALTER TABLE sessions DROP COLUMN priority;
             PRAGMA user_version = 1;",
        )
        .unwrap();
    }
    let reopened = Store::open(data.path()).unwrap();
    assert_eq!(reopened.list_projects().unwrap().len(), 1);
    let conn = Connection::open(&db_path).unwrap();
    let version: i64 = conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, STORE_SCHEMA_VERSION);
    let has_priority = {
        let mut stmt = conn.prepare("PRAGMA table_info(sessions)").unwrap();
        stmt.query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
            .iter()
            .any(|column| column == "priority")
    };
    assert!(
        has_priority,
        "additive column migration must re-add priority"
    );
    let has_claims: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'claims'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(has_claims, 1);
}

#[test]
fn opens_an_empty_v1_database_file() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    let db_path = data.path().join("verlinpark.db");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
    }
    let store = Store::open(data.path()).unwrap();
    let project = store
        .add_project(repo.path().to_str().unwrap(), Some("empty legacy"))
        .unwrap();
    store
        .create_session(&project.id, "fresh after legacy")
        .unwrap();
}

#[test]
fn refuses_a_newer_schema_or_ledger_version() {
    let data = TempDir::new().unwrap();
    {
        let _store = Store::open(data.path()).unwrap();
    }
    let db_path = data.path().join("verlinpark.db");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.pragma_update(None, "user_version", STORE_SCHEMA_VERSION + 1)
            .unwrap();
    }
    let error = match Store::open(data.path()) {
        Ok(_) => panic!("newer schema must fail closed"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("downgrade refused"), "{error:#}");

    {
        let conn = Connection::open(&db_path).unwrap();
        conn.pragma_update(None, "user_version", STORE_SCHEMA_VERSION)
            .unwrap();
        conn.execute(
            "INSERT INTO schema_migrations (version, name, applied_at)
             VALUES (?1, 'future', '2026-01-01T00:00:00Z')",
            [STORE_SCHEMA_VERSION + 1],
        )
        .unwrap();
    }
    let error = match Store::open(data.path()) {
        Ok(_) => panic!("newer migration ledger must fail closed"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("downgrade refused"), "{error:#}");
}

#[test]
fn concurrent_opens_serialize_schema_initialization() {
    let data = TempDir::new().unwrap();
    let path = data.path().to_path_buf();
    let handles = (0..4)
        .map(|_| {
            let path = path.clone();
            std::thread::spawn(move || {
                let store = Store::open(&path)?;
                store.project_count()?;
                Ok::<(), anyhow::Error>(())
            })
        })
        .collect::<Vec<_>>();
    for handle in handles {
        handle.join().unwrap().unwrap();
    }
    let _store = Store::open(data.path()).unwrap();
}

#[test]
fn repeated_concurrent_open_stress_keeps_schema_ledger_current() {
    for round in 0..12 {
        let data = TempDir::new().unwrap();
        let path = data.path().to_path_buf();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(12));
        let handles = (0..12)
            .map(|_| {
                let path = path.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    let store = Store::open(path)?;
                    store.project_count()?;
                    Ok::<(), anyhow::Error>(())
                })
            })
            .collect::<Vec<_>>();
        for handle in handles {
            handle.join().unwrap().unwrap_or_else(|error| {
                panic!("concurrent open failed in stress round {round}: {error:#}")
            });
        }
        let conn = Connection::open(data.path().join("verlinpark.db")).unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, STORE_SCHEMA_VERSION);
        let ledger: i64 = conn
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(ledger, STORE_SCHEMA_VERSION);
    }
}
