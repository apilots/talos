use sha2::{Digest, Sha256};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::SqlitePool;
use std::collections::BTreeSet;
use std::path::Path;
use talos_error::ErrorCode;

use super::{run_migrations, test_migrations_dir};

async fn open_raw_pool(path: &Path, create_if_missing: bool) -> SqlitePool {
    SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(create_if_missing),
        )
        .await
        .unwrap()
}

fn sha256_file(path: &Path) -> [u8; 32] {
    let bytes = std::fs::read(path).unwrap();
    Sha256::digest(&bytes).into()
}

#[tokio::test]
async fn fresh_database_applies_init_migration_and_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("talos.sqlite");
    let pool = open_raw_pool(&db_path, true).await;

    run_migrations(&pool, &test_migrations_dir()).await.unwrap();

    let tables: BTreeSet<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT GLOB 'sqlite_*'",
    )
    .fetch_all(&pool)
    .await
    .unwrap()
    .into_iter()
    .collect();
    for expected in [
        "_sqlx_migrations",
        "agents",
        "agent_teams",
        "agent_work",
        "agent_nodes",
        "artifacts",
        "artifact_revisions",
        "artifact_outputs",
        "artifact_publications",
        "execution_events",
        "file_tags",
        "files",
        "management_host_identity",
        "projects",
        "sessions",
        "swarm_tasks",
        "swarm_assignments",
        "swarm_board_posts",
        "swarm_private_roots",
        "timeline",
        "turn_usage",
    ] {
        assert!(tables.contains(expected), "missing table {expected}");
    }
    let user_version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    let latest = super::max_embedded_version();
    assert_eq!(user_version, latest);

    let ledger: Vec<(i64, bool)> =
        sqlx::query_as("SELECT version, success FROM _sqlx_migrations ORDER BY version")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(ledger, (1..=latest).map(|v| (v, true)).collect::<Vec<_>>());

    pool.close().await;
    let hash_after_first = sha256_file(&db_path);

    let pool = open_raw_pool(&db_path, false).await;
    run_migrations(&pool, &test_migrations_dir()).await.unwrap();
    let ledger_after_second: Vec<(i64, bool)> =
        sqlx::query_as("SELECT version, success FROM _sqlx_migrations ORDER BY version")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(ledger_after_second, ledger);
    pool.close().await;

    assert_eq!(sha256_file(&db_path), hash_after_first);
}

#[tokio::test]
async fn legacy_tables_are_rejected_without_touching_disk_bytes() {
    let legacy_tables = [
        "execution_sessions",
        "session_display",
        "project_details",
        "agent_presentation",
        "agent_bindings",
        "agent_events",
        "worker_event_projection",
        "managed_workers",
        "pending_handoffs",
        "handoff_receipts",
        "users",
        "user_tokens",
        "bindings",
        "sync_identity",
        "sync_bindings",
        "sync_account_preferences",
    ];
    let dir = tempfile::tempdir().unwrap();

    for table in legacy_tables {
        let db_path = dir.path().join(format!("legacy_{table}.sqlite"));
        let pool = open_raw_pool(&db_path, true).await;
        sqlx::query(&format!("CREATE TABLE {table} (id INTEGER PRIMARY KEY)"))
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;

        let before_hash = sha256_file(&db_path);

        let pool = open_raw_pool(&db_path, false).await;
        let error = run_migrations(&pool, &test_migrations_dir())
            .await
            .expect_err(&format!("legacy table {table} must be rejected"));
        assert!(
            error.is_code(ErrorCode::Conflict),
            "expected Conflict for {table}, got {error:?}"
        );
        assert!(error
            .to_string()
            .contains("Incompatible legacy Talos database detected."));
        pool.close().await;

        let after_hash = sha256_file(&db_path);
        assert_eq!(
            before_hash, after_hash,
            "legacy database file with {table} was modified on disk"
        );
    }
}

#[tokio::test]
async fn legacy_sqlx_migrations_ledger_is_rejected_without_touching_disk_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("legacy_ledger.sqlite");
    let pool = open_raw_pool(&db_path, true).await;
    sqlx::raw_sql(
        "CREATE TABLE _sqlx_migrations (
            version BIGINT PRIMARY KEY,
            description TEXT NOT NULL,
            installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
            success BOOLEAN NOT NULL,
            checksum BLOB NOT NULL,
            execution_time BIGINT NOT NULL
        );
        INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
        VALUES (202612200001, 'worker_ownership', 1, X'00', 1);",
    )
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;

    let before_hash = sha256_file(&db_path);

    let pool = open_raw_pool(&db_path, false).await;
    let error = run_migrations(&pool, &test_migrations_dir())
        .await
        .expect_err("legacy _sqlx_migrations version must be rejected");
    assert!(
        error.is_code(ErrorCode::Conflict),
        "expected Conflict, got {error:?}"
    );
    assert!(error
        .to_string()
        .contains("Incompatible legacy Talos database detected."));
    pool.close().await;

    let after_hash = sha256_file(&db_path);
    assert_eq!(
        before_hash, after_hash,
        "legacy database file with _sqlx_migrations was modified on disk"
    );
}

#[tokio::test]
async fn run_migrations_validates_checksums_and_applies_pending_migrations() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("migrated.sqlite");
    let mig_dir = dir.path().join("migrations");
    std::fs::create_dir_all(&mig_dir).unwrap();
    std::fs::write(
        mig_dir.join("0001_initial.sql"),
        "PRAGMA user_version = 1;\nCREATE TABLE sessions (id TEXT PRIMARY KEY);\n",
    )
    .unwrap();

    let pool = open_raw_pool(&db_path, true).await;
    run_migrations(&pool, &mig_dir).await.unwrap();

    // Add a pending 0002 migration -> must be applied (not short-circuited on version = 1).
    std::fs::write(
        mig_dir.join("0002_second.sql"),
        "PRAGMA user_version = 2;\nCREATE TABLE second_table (id TEXT PRIMARY KEY);\n",
    )
    .unwrap();
    run_migrations(&pool, &mig_dir).await.unwrap();
    let has_second: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'second_table')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(has_second);

    // Tamper with 0001 checksum -> SQLx must reject with checksum mismatch.
    std::fs::write(
        mig_dir.join("0001_initial.sql"),
        "PRAGMA user_version = 1;\nCREATE TABLE sessions (id TEXT PRIMARY KEY, extra TEXT);\n",
    )
    .unwrap();
    assert!(run_migrations(&pool, &mig_dir).await.is_err());
    pool.close().await;
}

#[tokio::test]
async fn worktree_upgrade_only_strips_retired_fields_from_product_receipts() {
    let dir = tempfile::tempdir().unwrap();
    let pool = open_raw_pool(&dir.path().join("talos.db"), true).await;
    let migrations = test_migrations_dir();
    let init = "0001_init.sql";
    std::fs::copy(migrations.join(init), dir.path().join(init)).unwrap();
    run_migrations(&pool, dir.path()).await.unwrap();
    use talos_types::{GitPlacement, WorktreeCommand, WorktreeRequest};
    let place = r#"{"sessionId":"s","operationId":"place","caller":null,"command":{"action":"place","placement":{"kind":"bindWorktree","checkout":"/tree"}}}"#;
    let remove = r#"{"sessionId":"s","operationId":"remove","caller":null,"command":{"action":"remove","checkout":"/tree","deleteBranch":false}}"#;
    let tool = remove.replace("null", r#"{"turnId":"tool"}"#);
    let delete = remove.replace("false", "true");
    let switch = r#"{"turn":"a"}"#;
    let cases = [
        ("place", "place", place),
        ("remove", "remove", remove),
        ("delete", "delete", &delete),
        ("turn", "other", remove),
        ("tool", "tool", &tool),
        ("switch:a", "switch:a", switch),
    ];
    for (turn, id, json) in cases {
        sqlx::query("INSERT INTO worktree_operations(session_id,turn_id,operation_id,user_id,request_json,git_operation_id,notice_json,source_json)
                     VALUES('s',?,?,'u',?,'git','{}','{}')")
            .bind(turn).bind(id).bind(json).execute(&pool).await.unwrap();
    }
    run_migrations(&pool, &migrations).await.unwrap();
    for (_, id, original) in cases {
        let json: String =
            sqlx::query_scalar("SELECT request_json FROM worktree_operations WHERE operation_id=?")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
        let expected = match id {
            "place" => WorktreeCommand::Place {
                placement: GitPlacement::BindWorktree {
                    checkout: "/tree".into(),
                },
            },
            "remove" => WorktreeCommand::Remove {
                checkout: "/tree".into(),
            },
            _ => {
                assert_eq!(json, original, "{id}");
                continue;
            }
        };
        assert_eq!(
            serde_json::from_str::<WorktreeRequest>(&json)
                .unwrap()
                .command,
            expected
        );
    }
}

#[tokio::test]
async fn existing_fixed_conversations_and_execution_only_children_upgrade_together() {
    let dir = tempfile::tempdir().unwrap();
    let pool = open_raw_pool(&dir.path().join("talos.db"), true).await;
    let migrations = test_migrations_dir();
    let original = migrations.join("0001_init.sql");
    std::fs::copy(&original, dir.path().join("0001_init.sql")).unwrap();
    run_migrations(&pool, dir.path()).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO agents(agent_id,conversation_session_id,retired) VALUES('linus','home',1);
         INSERT INTO sessions(session_key,provider_kind,binding_json)
            VALUES('home','kernel','{}'),('child','kernel','{}'),('home-2','kernel',NULL);
         INSERT INTO child_sessions VALUES('child','home','/child','kernel','u','w','{}',NULL,1,1);",
    ).execute(&pool).await.unwrap();
    run_migrations(&pool, &migrations).await.unwrap();
    let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT session_key,kind,json_extract(binding_json,'$.session_kind') FROM sessions ORDER BY session_key",
    ).fetch_all(&pool).await.unwrap();
    assert_eq!(
        rows,
        vec![
            ("child".into(), "primary".into(), Some("primary".into())),
            ("home".into(), "primary".into(), Some("primary".into())),
            ("home-2".into(), "standard".into(), None),
        ]
    );
}

#[tokio::test]
async fn artifact_database_upgrade_preserves_primary_outputs_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("talos.db");
    let pool = open_raw_pool(&path, true).await;
    let migrations = test_migrations_dir();
    for file in ["0001_init.sql", "0002_session_artifacts.sql"] {
        std::fs::copy(migrations.join(file), dir.path().join(file)).unwrap();
    }
    run_migrations(&pool, dir.path()).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO agents(agent_id,user_id,conversation_session_id) VALUES('a','u','home');
         INSERT INTO sessions(session_key,user_id,provider_kind) VALUES('home','u','pi');
         INSERT INTO artifacts(artifact_id,owner_user_id,session_id,generation,agent_id)
             VALUES('doc','u','home',0,'a');
         INSERT INTO artifact_revisions(artifact_id,revision,owner_user_id,file_id,created_at)
             VALUES('doc',1,'u','file',1);
         INSERT INTO artifact_outputs VALUES('u','home',0,1);",
    )
    .execute(&pool)
    .await
    .unwrap();
    super::run_embedded_migrations(&pool).await.unwrap();
    pool.close().await;

    let pool = open_raw_pool(&path, false).await;
    run_migrations(&pool, &migrations).await.unwrap();
    let outputs: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT s.kind, r.artifact_id, r.file_id FROM sessions s
         JOIN artifact_outputs o ON o.session_id=s.session_key AND o.generation=s.generation
         JOIN artifact_revisions r USING(publication)",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        outputs,
        vec![("primary".into(), "doc".into(), "file".into())]
    );
}

#[tokio::test]
async fn swarm_upgrade_preserves_existing_sessions_and_artifacts_and_allows_join() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("talos.db");
    let pool = open_raw_pool(&path, true).await;
    let init = "0001_init.sql";
    std::fs::copy(test_migrations_dir().join(init), dir.path().join(init)).unwrap();
    run_migrations(&pool, dir.path()).await.unwrap();
    sqlx::query("INSERT INTO sessions(session_key, provider_kind) VALUES ('existing', 'kernel')")
        .execute(&pool)
        .await
        .unwrap();
    assert!(crate::SqliteExecutionStore::open_current(&path)
        .await
        .is_err());
    let artifacts = "0002_session_artifacts.sql";
    std::fs::copy(
        test_migrations_dir().join(artifacts),
        dir.path().join(artifacts),
    )
    .unwrap();
    run_migrations(&pool, dir.path()).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO artifacts(artifact_id, owner_user_id, session_id, generation)
         VALUES ('report', 'anonymous', 'existing', 0);
         INSERT INTO artifact_revisions(artifact_id, revision, owner_user_id, file_id, created_at)
         VALUES ('report', 1, 'anonymous', 'report-file', 1);
         INSERT INTO artifact_outputs(owner_user_id, session_id, generation, publication)
         VALUES ('anonymous', 'existing', 0, last_insert_rowid());",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(crate::SqliteExecutionStore::open_current(&path)
        .await
        .is_err());

    // A current pragma cannot substitute for the missing Swarm migration.
    sqlx::query(&format!(
        "PRAGMA user_version = {}",
        super::max_embedded_version()
    ))
    .execute(&pool)
    .await
    .unwrap();
    assert!(crate::SqliteExecutionStore::open_current(&path)
        .await
        .is_err());
    sqlx::query("PRAGMA user_version = 2")
        .execute(&pool)
        .await
        .unwrap();
    let swarm = "0003_swarm.sql";
    std::fs::copy(test_migrations_dir().join(swarm), dir.path().join(swarm)).unwrap();
    run_migrations(&pool, dir.path()).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO sessions(session_key,provider_kind,binding_json,tree_root_session_id)
         VALUES('member','pi','{}',NULL),('child','pi','{}','member');
         INSERT INTO swarm_private_roots VALUES('member','task','assignment');",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(crate::SqliteExecutionStore::open_current(&path)
        .await
        .is_err());
    super::run_embedded_migrations(&pool).await.unwrap();
    crate::SqliteExecutionStore::open_current(&path)
        .await
        .unwrap();
    let private: Vec<String> = sqlx::query_scalar(
        "SELECT s.session_key FROM sessions s JOIN swarm_private_sessions p ON p.session_id=s.session_key
         WHERE s.kind='standard' AND json_extract(s.binding_json,'$.session_kind')='standard'
           AND p.task_id='task' AND p.assignment_id='assignment' ORDER BY s.session_key",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(private, ["child", "member"]);
    let output: (String, String, String) = sqlx::query_as(
        "SELECT s.session_key, a.artifact_id, r.file_id
         FROM sessions s
         JOIN artifact_outputs o ON o.session_id = s.session_key AND o.generation = s.generation
         JOIN artifact_revisions r ON r.publication = o.publication
         JOIN artifacts a ON a.artifact_id = r.artifact_id AND a.session_id = s.session_key",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        output,
        ("existing".into(), "report".into(), "report-file".into())
    );
}

#[tokio::test]
async fn current_version_cannot_hide_a_missing_earlier_migration() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gap.sqlite");
    let pool = open_raw_pool(&path, true).await;
    let branch = dir.path().join("branch");
    std::fs::create_dir(&branch).unwrap();
    for version in [1, 3] {
        std::fs::write(
            branch.join(format!("{version:04}_branch.sql")),
            format!("PRAGMA user_version = {version};"),
        )
        .unwrap();
    }
    run_migrations(&pool, &branch).await.unwrap();
    std::fs::write(
        branch.join("0002_intermediate.sql"),
        "CREATE TABLE skipped (id INTEGER PRIMARY KEY); PRAGMA user_version = 2;",
    )
    .unwrap();
    let error = run_migrations(&pool, &branch).await.unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::Conflict));
    let versions: Vec<i64> =
        sqlx::query_scalar("SELECT version FROM _sqlx_migrations ORDER BY version")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(versions, vec![1, 3]);
    pool.close().await;
}

#[tokio::test]
async fn side_title_migration_preserves_existing_titles() {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::raw_sql(
        "CREATE TABLE sessions(session_key TEXT PRIMARY KEY, title TEXT);
         CREATE TABLE child_sessions(session_id TEXT PRIMARY KEY, side_title TEXT);
         INSERT INTO sessions VALUES ('missing', ''), ('manual', 'Renamed'), ('other', '');
         INSERT INTO child_sessions VALUES ('missing', 'Original'), ('manual', 'Old');",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::raw_sql(include_str!(
        "../../../../../conf/migrations/sqlite/0011_side_title_and_fork_context.sql"
    ))
    .execute(&pool)
    .await
    .unwrap();
    let titles: Vec<(String, String)> =
        sqlx::query_as("SELECT session_key, title FROM sessions ORDER BY session_key")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        titles,
        vec![
            ("manual".into(), "Renamed".into()),
            ("missing".into(), "Original".into()),
            ("other".into(), "".into()),
        ]
    );
    let old_column: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('child_sessions') WHERE name='side_title')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!old_column);
}
