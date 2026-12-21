use sqlx::Row;
use std::collections::BTreeSet;
use std::error::Error;
use std::sync::Arc;

use super::{configure_local_file_catalog, run_migrations, test_migrations_dir};
use crate::sqlite_helpers::{empty_in_memory_sqlite, in_memory_sqlite, sqlite_before_migration};

async fn table_columns(pool: &sqlx::SqlitePool, table: &str) -> BTreeSet<String> {
    sqlx::query(&format!("PRAGMA table_info({table})"))
        .fetch_all(pool)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.get::<String, _>("name"))
        .collect()
}

#[tokio::test]
async fn migration_normalizes_session_owned_facts_without_context_or_model_copies() {
    let storage = sqlite_before_migration(202608300003).await;
    let pool = storage.pool().clone();
    sqlx::query(
        r#"
        INSERT INTO sessions (
            session_key, user_id, channel, scope, peer_id, agent_id,
            workspace_id, created_at, last_activity, context_json, model,
            conf_json, usage_json
        ) VALUES (
            'session-1', 'user-1', 'legacy-channel', 'api', 'user-1', 'agent-1',
            'workspace-1', 1, 2,
            '{"source_type":"desktop","provider":"sdk","user_id":"user-1","message_id":"request-message","trace_id":"request-trace","channel_id":"channel-1","thread_id":"thread-1","project_root":"/derived","environment":{"directory":"/workspace","connection_mode":"embedded"}}',
            'stale-model',
            '{"model_selection":{"model_ref":{"provider":"openai","id":"conf-model"},"reasoning_effort":null},"user_permission_mode":null}',
            '{"tokens":{"input_tokens":3,"output_tokens":2,"total_tokens":5},"context":null}'
        )
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();

    crate::sqlite_helpers::migrate_before(&pool, 202612200001).await;

    let columns = table_columns(&pool, "sessions").await;
    assert!(!columns.contains("context_json"));
    assert!(!columns.contains("model"));
    assert!(!columns.contains("scope"));
    assert!(!columns.contains("peer_id"));
    assert!(!columns.contains("account_id"));
    assert!(columns.contains("source_type"));
    assert!(columns.contains("source_provider"));
    assert!(columns.contains("environment_json"));

    let normalized = sqlx::query_as::<_, (String, String, String, String, String)>(
        r#"
        SELECT source_type, source_provider, channel_id, thread_id, conf_json
        FROM sessions WHERE session_key = 'session-1'
        "#,
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        normalized,
        (
            "desktop".to_string(),
            "sdk".to_string(),
            "channel-1".to_string(),
            "thread-1".to_string(),
            r#"{"model_selection":{"model_ref":{"provider":"openai","id":"conf-model"},"reasoning_effort":null},"user_permission_mode":null}"#.to_string(),
        )
    );
}

#[tokio::test]
async fn migration_normalizes_turn_idempotency_without_response_blobs() {
    let storage = sqlite_before_migration(202608300002).await;
    let pool = storage.pool().clone();
    sqlx::query(
        r#"
        INSERT INTO sessions (
            session_key, user_id, channel, scope, peer_id, agent_id,
            workspace_id, created_at, last_activity, context_json, conf_json, usage_json
        ) VALUES ('session-1', 'user-1', 'http', 'api', 'user-1', 'agent-1',
                  'default', 1, 1,
                  '{"source_type":"http","provider":"http","user_id":"user-1","message_id":"message-1","trace_id":"trace-1"}',
                  '{"model_selection":{"model_ref":{"provider":"anthropic","id":"default"},"reasoning_effort":null},"user_permission_mode":null}',
                  '{"tokens":{"input_tokens":0,"output_tokens":0,"total_tokens":0},"context":null}')
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO agent_events (
            session_id, turn_id, sequence, occurred_at, persisted_at, payload_json
        ) VALUES ('session-1', 'turn-1', 1, 1, 1, '{}')
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO message_idempotency_keys (
            session_id, idempotency_key, request_hash, turn_id, message_id,
            status, result_json, created_at, updated_at, expires_at
        ) VALUES (
            'session-1', 'key-1', 'hash-1', 'turn-1', 'message-1',
            'accepted', '{"request_id":"request-1","message_id":"message-1"}',
            10, 11, 100
        )
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();

    crate::sqlite_helpers::migrate_before(&pool, 202612200001).await;

    let record = sqlx::query_as::<_, (String, String, String, String, String, String)>(
        r#"
        SELECT command, request_hash, request_id, turn_id, message_id, outcome
        FROM agent_command_idempotency
        WHERE session_id = 'session-1' AND idempotency_key = 'key-1'
        "#,
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        record,
        (
            "turn_submission".to_string(),
            "hash-1".to_string(),
            "request-1".to_string(),
            "turn-1".to_string(),
            "message-1".to_string(),
            "accepted".to_string(),
        )
    );
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'message_idempotency_keys')",
    )
    .fetch_one(&pool)
    .await
    .unwrap());
}

#[tokio::test]
async fn migration_backfills_and_requires_session_workspace_binding() {
    let storage = sqlite_before_migration(202608290001).await;
    let pool = storage.pool().clone();
    sqlx::query(
        r#"
        INSERT INTO sessions (
            session_key, user_id, channel, scope, peer_id, agent_id,
            created_at, last_activity, workspace_id, context_json, conf_json, usage_json
        ) VALUES
            ('session-unbound', 'user-1', 'http', 'api', 'user-1', 'agent-a', 1, 1, NULL,
             '{"source_type":"http","provider":"http","user_id":"user-1","message_id":"message-1","trace_id":"trace-1"}',
             '{"model_selection":{"model_ref":{"provider":"anthropic","id":"default"},"reasoning_effort":null},"user_permission_mode":null}',
             '{"tokens":{"input_tokens":0,"output_tokens":0,"total_tokens":0},"context":null}'),
            ('session-bound', 'user-1', 'http', 'api', 'user-1', 'agent-b', 1, 1, 'workspace-alpha',
             '{"source_type":"http","provider":"http","user_id":"user-1","message_id":"message-2","trace_id":"trace-2"}',
             '{"model_selection":{"model_ref":{"provider":"anthropic","id":"default"},"reasoning_effort":null},"user_permission_mode":null}',
             '{"tokens":{"input_tokens":0,"output_tokens":0,"total_tokens":0},"context":null}')
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();

    crate::sqlite_helpers::migrate_before(&pool, 202612200001).await;

    let bindings = sqlx::query_as::<_, (String, String, String)>(
        "SELECT session_key, agent_id, workspace_id FROM sessions ORDER BY session_key",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        bindings,
        vec![
            (
                "session-bound".to_string(),
                "agent-b".to_string(),
                "workspace-alpha".to_string(),
            ),
            (
                "session-unbound".to_string(),
                "agent-a".to_string(),
                "default".to_string(),
            ),
        ]
    );

    let workspace_column = sqlx::query("PRAGMA table_info(sessions)")
        .fetch_all(&pool)
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.get::<String, _>("name") == "workspace_id")
        .unwrap();
    assert_eq!(workspace_column.get::<i64, _>("notnull"), 1);
    assert_eq!(
        workspace_column.get::<Option<String>, _>("dflt_value"),
        None
    );
    let table_sql: String = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'sessions'",
    )
    .fetch_one(&pool)
    .await
    .expect("read rebuilt sessions schema");
    assert!(table_sql.contains("CHECK (length(trim(workspace_id)) > 0)"));
}

#[tokio::test]
async fn migration_wraps_legacy_session_token_usage_without_losing_totals() {
    let storage = sqlite_before_migration(202608190001).await;
    let pool = storage.pool().clone();
    sqlx::query(
        r#"
        INSERT INTO sessions (
            session_key, user_id, channel, scope, peer_id, agent_id,
            created_at, last_activity, usage_json, context_json, conf_json
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind("session-legacy-usage")
    .bind("user-1")
    .bind("http")
    .bind("api")
    .bind("user-1")
    .bind("talos")
    .bind(1_i64)
    .bind(1_i64)
    .bind(r#"{"input_tokens":21,"output_tokens":8,"total_tokens":29}"#)
    .bind(r#"{"source_type":"http","provider":"http","user_id":"user-1","message_id":"message-1","trace_id":"trace-1"}"#)
    .bind(r#"{"model_selection":{"model_ref":{"provider":"anthropic","id":"default"},"reasoning_effort":null},"user_permission_mode":null}"#)
    .execute(&pool)
    .await
    .unwrap();

    crate::sqlite_helpers::migrate_before(&pool, 202612200001).await;

    let usage_json =
        sqlx::query_scalar::<_, String>("SELECT usage_json FROM sessions WHERE session_key = ?")
            .bind("session-legacy-usage")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&usage_json).unwrap(),
        serde_json::json!({
            "tokens": {
                "input_tokens": 21,
                "output_tokens": 8,
                "total_tokens": 29
            },
            "context": null
        })
    );
}

#[tokio::test]
async fn migration_rejects_unsettled_legacy_active_turns() {
    let storage = Arc::new(empty_in_memory_sqlite().await.unwrap());
    let pool = storage.pool().clone();
    sqlx::raw_sql(
        r#"
        CREATE TABLE active_turns (
            session_id TEXT PRIMARY KEY,
            turn_id TEXT NOT NULL,
            message_id TEXT,
            status TEXT NOT NULL,
            last_event_seq INTEGER,
            pending_user_action_json TEXT,
            updated_at INTEGER NOT NULL
        );
        INSERT INTO active_turns VALUES (
            'waiting-session', 'turn-1', 'message-1', 'waiting_user_action', 1,
            '{"type":"dynamic_tool_result"}', 10
        );
        INSERT INTO active_turns VALUES (
            'running-session', 'turn-2', 'message-2', 'running', 2, NULL, 11
        );
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();

    let error = run_migrations(&pool, &test_migrations_dir())
        .await
        .expect_err("unsettled legacy Turn must block migration");

    let migration_error = error
        .source()
        .and_then(|source| source.downcast_ref::<sqlx::migrate::MigrateError>())
        .expect("migration failure must retain the typed SQLx source");
    let sqlx::migrate::MigrateError::Execute(sqlx::Error::Database(database_error)) =
        migration_error
    else {
        panic!("migration must fail with a database constraint");
    };
    assert_eq!(
        database_error.kind(),
        sqlx::error::ErrorKind::CheckViolation
    );
}

#[tokio::test]
async fn migration_preserves_legacy_archive_until_handoff() {
    let storage = Arc::new(sqlite_before_migration(202608300003).await);
    let pool = storage.pool().clone();
    sqlx::query(
        r#"
        INSERT INTO active_turns (
            session_id, turn_id, message_id, status, last_event_seq,
            current_action_id, updated_at
        ) VALUES ('settled-session', 'turn-1', 'message-1', 'completed', 1, NULL, 10)
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO timeline_events (
            session_id, turn_id, message_id, sequence, event_type,
            payload_json, created_at_ms
        ) VALUES (
            'settled-session', 'turn-1', 'message-1', 1, 'turn_started',
            '{}', 10
        )
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();

    for _ in 0..2 {
        let error = run_migrations(&pool, &test_migrations_dir())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("0.1.8 history repair"));
    }
    let archived: (String,String,String,i64) = sqlx::query_as(
        "SELECT turn_id,event_type,payload_json,created_at_ms FROM timeline_events WHERE session_id='settled-session'",
    ).fetch_one(&pool).await.unwrap();
    assert_eq!(
        archived,
        ("turn-1".into(), "turn_started".into(), "{}".into(), 10)
    );
    let applied: i64 =
        sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations WHERE version>=202608300003")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(applied, 0);
}

#[tokio::test]
async fn migration_archives_empty_timeline_and_drops_settled_execution_state() {
    let storage = Arc::new(sqlite_before_migration(202608300003).await);
    let pool = storage.pool().clone();
    sqlx::query(
        r#"
        INSERT INTO active_turns (
            session_id, turn_id, message_id, status, last_event_seq,
            current_action_id, updated_at
        ) VALUES ('settled-session', 'turn-1', 'message-1', 'completed', 1, NULL, 10)
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();

    run_migrations(&pool, &test_migrations_dir()).await.unwrap();

    let removed_tables = sqlx::query_scalar::<_, String>(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name IN ('timeline_events', 'active_turns', 'user_actions') ORDER BY name",
    )
    .fetch_all(storage.pool())
    .await
    .unwrap();
    assert!(removed_tables.is_empty());
    let archived_events: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE name='session_transfers'")
            .fetch_one(storage.pool())
            .await
            .unwrap();
    assert_eq!(archived_events, 0);
}

#[tokio::test]
async fn migration_initializes_base_schema_once() {
    let storage = empty_in_memory_sqlite().await.unwrap();
    let pool = storage.pool().clone();

    run_migrations(&pool, &test_migrations_dir()).await.unwrap();
    run_migrations(&pool, &test_migrations_dir()).await.unwrap();

    let tables = sqlx::query_scalar::<_, String>(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name IN ('sessions', 'bindings', 'projects', 'users', 'user_tokens', 'sync_identity', 'sync_bindings', 'sync_account_preferences', 'timeline_events', 'active_turns', 'agent_command_idempotency', 'user_actions') ORDER BY name",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        tables,
        vec!["projects".to_string(), "sessions".to_string(),]
    );
    let retired: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('agent_events','agent_active_turns','legacy_timeline_events')"
    ).fetch_one(&pool).await.unwrap();
    assert_eq!(retired, 0);
}

#[tokio::test]
async fn migration_adopts_supported_unversioned_schema_without_losing_sessions() {
    let storage = empty_in_memory_sqlite().await.unwrap();
    let pool = storage.pool().clone();
    sqlx::raw_sql(
        r#"
        CREATE TABLE sessions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_key TEXT UNIQUE NOT NULL,
            user_id TEXT NOT NULL,
            channel TEXT NOT NULL,
            scope TEXT NOT NULL,
            peer_id TEXT NOT NULL,
            agent_id TEXT NOT NULL,
            account_id TEXT,
            thread_id TEXT,
            created_at INTEGER NOT NULL,
            last_activity INTEGER NOT NULL,
            title TEXT NOT NULL DEFAULT 'Untitled Session',
            context_json TEXT,
            model TEXT,
            message_count INTEGER NOT NULL DEFAULT 0,
            usage_json TEXT,
            conf_json TEXT,
            project_id TEXT,
            current_directory TEXT,
            workspace_id TEXT,
            memory_processed_until_seq INTEGER NOT NULL DEFAULT 0
        );
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO sessions (session_key, user_id, channel, scope, peer_id, agent_id, created_at, last_activity, message_count, memory_processed_until_seq, context_json, conf_json, usage_json) VALUES ('session-1', 'user-1', 'http', 'api', 'user-1', 'talos', 1, 1, 5, 4, '{\"source_type\":\"http\",\"provider\":\"http\",\"user_id\":\"user-1\",\"message_id\":\"message-1\",\"trace_id\":\"trace-1\"}', '{\"model_selection\":{\"model_ref\":{\"provider\":\"anthropic\",\"id\":\"default\"},\"reasoning_effort\":null},\"user_permission_mode\":null}', '{\"tokens\":{\"input_tokens\":0,\"output_tokens\":0,\"total_tokens\":0},\"context\":null}')",
    )
    .execute(&pool)
    .await
    .unwrap();

    run_migrations(&pool, &test_migrations_dir()).await.unwrap();

    let session_id =
        sqlx::query_scalar::<_, String>("SELECT session_key FROM sessions WHERE session_key = ?")
            .bind("session-1")
            .fetch_one(&pool)
            .await
            .unwrap();
    let columns = table_columns(&pool, "sessions").await;
    let latest_turn_seq =
        sqlx::query_scalar::<_, i64>("SELECT json_extract(payload,'$.latest') FROM pending_handoffs WHERE kind='session' AND resource = ?")
            .bind("session-1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        (session_id, latest_turn_seq, columns.contains("agent_path")),
        ("session-1".to_string(), 4, false)
    );
}

#[tokio::test]
async fn migration_creates_profile_usage_schema() {
    let storage = sqlite_before_migration(202608230001).await;
    let pool = storage.pool().clone();
    sqlx::query(
        r#"
        INSERT INTO profile_turn_usage (
            user_id, session_id, turn_id, last_request_id, model_provider, model_id,
            input_tokens, output_tokens, total_tokens, usage_available, finalized,
            usage_date, timezone, completed_at_ms
        ) VALUES ('user-1', 'session-1', 'turn-1', 'request-1', 'deepseek',
                  'deepseek-v4-flash', 11, 3, 14, 1, 1, '2026-08-23', 'UTC', 1000)
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();

    crate::sqlite_helpers::migrate_before(&pool, 202612200001).await;
    crate::sqlite_helpers::migrate_before(&pool, 202612200001).await;

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'profile_turn_usage'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 1);

    let index_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_profile_turn_usage_finalized_completed'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let columns = table_columns(&pool, "profile_turn_usage").await;
    let model_call_index_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_profile_model_call_usage_request'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let legacy_row = sqlx::query(
        "SELECT usage_kind, session_id, turn_id, total_tokens, reasoning_tokens FROM profile_turn_usage WHERE last_request_id = 'request-1'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (
            index_count,
            model_call_index_count,
            columns.contains("usage_kind"),
            legacy_row.get::<String, _>("usage_kind"),
            legacy_row.get::<String, _>("session_id"),
            legacy_row.get::<String, _>("turn_id"),
            legacy_row.get::<i64, _>("total_tokens"),
            legacy_row.get::<Option<i64>, _>("reasoning_tokens"),
        ),
        (
            1,
            1,
            true,
            "turn".to_string(),
            "session-1".to_string(),
            "turn-1".to_string(),
            14,
            None,
        )
    );
}

#[tokio::test]
async fn migration_enforces_file_state_invariants() {
    let storage = in_memory_sqlite().await.unwrap();
    let pool = storage.pool().clone();

    sqlx::query(
        r#"
        INSERT INTO files (
            file_id, owner_user_id, project_id, storage_id, object_key,
            original_filename, mime_type, size_bytes, status, metadata_json,
            created_at, updated_at
        ) VALUES (?, ?, NULL, ?, ?, ?, NULL, NULL, 'uploading', '{}', ?, ?)
        "#,
    )
    .bind("file-uploading")
    .bind("user-1")
    .bind("local")
    .bind("files/file-uploading/content.pdf")
    .bind("content.pdf")
    .bind(100_i64)
    .bind(100_i64)
    .execute(&pool)
    .await
    .unwrap();

    let invalid = sqlx::query(
        r#"
        INSERT INTO files (
            file_id, owner_user_id, project_id, storage_id, object_key,
            original_filename, mime_type, size_bytes, status, metadata_json,
            created_at, updated_at
        ) VALUES (?, ?, NULL, ?, ?, ?, NULL, NULL, 'ready', '{}', ?, ?)
        "#,
    )
    .bind("file-invalid")
    .bind("user-1")
    .bind("local")
    .bind("files/file-invalid/content.pdf")
    .bind("content.pdf")
    .bind(100_i64)
    .bind(100_i64)
    .execute(&pool)
    .await;

    assert!(invalid.is_err());
}

#[tokio::test]
async fn migration_owns_subagent_session_schema() {
    let storage = in_memory_sqlite().await.unwrap();
    let pool = storage.pool().clone();
    let columns = table_columns(&pool, "sessions").await;
    assert!(columns.contains("tree_root_session_id"));
    for column in ["parent_session_id", "parent_turn_id", "agent_path"] {
        assert!(!columns.contains(column));
    }
    let index = sqlx::query_scalar::<_, String>(
        "SELECT name FROM sqlite_master WHERE name='sessions_tree_root_binding'",
    )
    .fetch_optional(&pool)
    .await
    .unwrap();
    assert!(index.is_some());
}

#[tokio::test]
async fn execution_details_upgrade_preserves_main_history_with_null_details() {
    let storage = sqlite_before_migration(202610300001).await;
    let pool = storage.pool().clone();
    sqlx::query("INSERT INTO sessions (session_key,user_id,agent_id,workspace_id,source_type,source_provider,environment_json,conf_json,usage_json,created_at,last_activity) VALUES ('old-session','old-user','default','default','http','http','{}','{}','{}',10,20)")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO agent_events (session_id,turn_id,sequence,occurred_at,persisted_at,payload_json) VALUES ('old-session','old-turn',1,10,11,'{\"type\":\"turnStarted\",\"data\":{}}'),('old-session','old-turn',2,20,21,'{\"type\":\"turnCompleted\",\"data\":{\"stopReason\":\"endTurn\"}}')")
        .execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO agent_command_idempotency (
            session_id, command, idempotency_key, request_id, request_hash, turn_id,
            status, outcome, committed_event_seq, created_at, updated_at
         )
         SELECT session_id, 'turn_submission', 'old-key', 'old-request', 'old-hash', turn_id,
                'completed', 'accepted', event_seq, occurred_at, persisted_at
         FROM agent_events WHERE session_id = 'old-session' AND sequence = 1",
    )
    .execute(&pool)
    .await
    .unwrap();
    let event_query = "SELECT event_seq,session_id,turn_id,sequence,occurred_at,persisted_at,payload_json FROM agent_events ORDER BY event_seq";
    let before = sqlx::query_as::<_, (i64, String, String, i64, i64, i64, String)>(event_query)
        .fetch_all(&pool)
        .await
        .unwrap();
    let session_query = "SELECT session_key,user_id,agent_id,workspace_id,created_at FROM sessions";
    let session_before = sqlx::query_as::<_, (String, String, String, String, i64)>(session_query)
        .fetch_all(&pool)
        .await
        .unwrap();
    run_migrations(&pool, &test_migrations_dir()).await.unwrap();

    assert_eq!(
        sqlx::query_as::<_, (String, String, String, String, i64)>(session_query)
            .fetch_all(&pool)
            .await
            .unwrap(),
        session_before
    );
    let columns = table_columns(&pool, "sessions").await;
    for retired in ["last_activity", "channel_id", "thread_id"] {
        assert!(!columns.contains(retired));
    }
    let activity: i64 = sqlx::query_scalar("SELECT json_extract(payload,'$.activity') FROM pending_handoffs WHERE kind='session' AND resource='old-session'").fetch_one(&pool).await.unwrap();
    assert_eq!(activity, 20);
    let retired: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('agent_command_idempotency', 'sessions_cleanup_after_delete')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(retired, 0);
    let body: String = sqlx::query_scalar(
        "SELECT json_extract(payload,'$.rows') FROM pending_handoffs WHERE resource='old-session' AND kind='timeline'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let timeline: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(timeline.as_array().unwrap().len(), before.len());
    assert_eq!(timeline[0]["id"], before[0].0);
    assert!(timeline[0]["unmapped"].is_object());
}

#[tokio::test]
async fn migration_adds_session_pinned_column_defaulting_to_false() {
    let storage = sqlite_before_migration(202611270001).await;
    let pool = storage.pool().clone();
    sqlx::query(
        r#"
        INSERT INTO sessions (
            session_key, user_id, source_type, source_provider, agent_id,
            execution_node_id, workspace_id, created_at, last_activity,
            environment_json, conf_json, usage_json, session_kind
        ) VALUES (
            'session-legacy', 'user-1', 'desktop', 'sdk', 'agent-1',
            'embedded', 'workspace-1', 1, 2, 'null',
            '{"modelSelection":null,"userPermissionMode":null}',
            '{"tokens":{"input_tokens":0,"output_tokens":0,"total_tokens":0},"context":null}',
            'standard'
        )
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();

    crate::sqlite_helpers::migrate_before(&pool, 202612200001).await;

    let pinned = sqlx::query_scalar::<_, i64>(
        "SELECT pinned FROM sessions WHERE session_key = 'session-legacy'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(pinned, 0);
}

#[tokio::test]
async fn migration_preserves_existing_management_host_identity() {
    let storage = sqlite_before_migration(202612200001).await;
    let pool = storage.pool();
    sqlx::query(
        "INSERT INTO management_host_identity (singleton, host_id) VALUES (1, 'existing-host')",
    )
    .execute(pool)
    .await
    .unwrap();

    run_migrations(pool, &test_migrations_dir()).await.unwrap();

    let host_id: String =
        sqlx::query_scalar("SELECT host_id FROM management_host_identity WHERE singleton = 1")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(host_id, "existing-host");
}

#[tokio::test]
async fn agent_bindings_keep_claims_and_conversations_without_definition_details() {
    let storage = sqlite_before_migration(202612200001).await;
    let pool = storage.pool();
    sqlx::query("INSERT INTO agent_nodes(node_id,display_name,mode,status,owner_user_id,credential_hash,credential_expires_at,created_at,updated_at) VALUES('one','One','remote','enabled','owner',zeroblob(32),100,1,1),('two','Two','remote','enabled','owner',zeroblob(32),100,1,1)").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO agent_definition_observations(node_id,agent_id,conversation_session_id,name,enabled,provider_kind,definition_revision,system,created_at,observed_at) VALUES('one','a','fixed',' Reviewer ',0,'kernel',14,0,1,2)").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO agent_name_reservations(node_id,agent_id,name_key) VALUES('two','b','reviewer')").execute(pool).await.unwrap();
    assert!(run_migrations(pool, &test_migrations_dir()).await.is_err());
    sqlx::query("UPDATE agent_name_reservations SET name_key='planner'")
        .execute(pool)
        .await
        .unwrap();
    for _ in 0..2 {
        run_migrations(pool, &test_migrations_dir()).await.unwrap();
    }
    let binding: (String,String,String) = sqlx::query_as("SELECT a.name_key,a.conversation_session_id,r.name_key FROM agent_bindings a CROSS JOIN agent_bindings r WHERE a.pending=0 AND r.pending=1").fetch_one(pool).await.unwrap();
    assert_eq!(
        binding,
        ("reviewer".into(), "fixed".into(), "planner".into())
    );
    assert!(table_columns(pool, "agent_definition_observations")
        .await
        .is_empty());
    assert!(table_columns(pool, "agent_name_reservations")
        .await
        .is_empty());
    let columns = table_columns(pool, "agent_bindings").await;
    for field in [
        "name",
        "enabled",
        "provider_kind",
        "provider_available",
        "definition_revision",
    ] {
        assert!(!columns.contains(field));
    }
}

#[tokio::test]
async fn migration_preserves_untransferred_session_memory_progress() {
    let storage = sqlite_before_migration(202612200001).await;
    let pool = storage.pool();
    sqlx::query(
        "INSERT INTO sessions (session_key, user_id, agent_id, workspace_id, source_type, source_provider, environment_json, conf_json, usage_json, created_at, last_activity, memory_processed_until_event_seq) VALUES ('session-1', 'user-1', 'agent-1', 'workspace-1', 'http', 'http', 'null', '{}', '{}', 1, 1, 42)",
    )
    .execute(pool)
    .await
    .unwrap();

    for _ in 0..2 {
        run_migrations(pool, &test_migrations_dir()).await.unwrap();
    }
    let cursor:i64=sqlx::query_scalar("SELECT json_extract(payload,'$.memory') FROM pending_handoffs WHERE kind='memory' AND resource='session-1'").fetch_one(pool).await.unwrap();
    assert_eq!(cursor, 42);
    assert!(!table_columns(pool, "sessions")
        .await
        .contains("memory_processed_until_event_seq"));
}

#[tokio::test]
async fn migration_keeps_populated_legacy_accounts_and_consent() {
    let storage = sqlite_before_migration(202612200001).await;
    let pool = storage.pool();
    sqlx::raw_sql("INSERT INTO users(user_id,username,password_hash,role,token_version,created_at,updated_at) VALUES ('owner','Owner','hash','admin',1,1,1);
        INSERT INTO user_tokens(token_id,user_id,name,token_hash,prefix,created_at) VALUES ('token','owner','token','hash','prefix',1);
        INSERT INTO sync_account_preferences(account_id,enabled) VALUES ('owner',0);")
        .execute(pool).await.unwrap();
    for _ in 0..2 {
        run_migrations(pool, &test_migrations_dir()).await.unwrap();
    }
    let owner: (String, String, i64) = sqlx::query_as("SELECT users.user_id, user_tokens.token_id, sync_account_preferences.enabled FROM users JOIN user_tokens USING(user_id) JOIN sync_account_preferences ON account_id=users.user_id")
        .fetch_one(pool).await.unwrap();
    assert_eq!(owner, ("owner".into(), "token".into(), 0));
    assert!(table_columns(pool, "bindings").await.is_empty());
}

#[tokio::test]
async fn local_file_catalog_tracks_execution_capability_without_losing_records() {
    use crate::project::{ProjectStore, StorageProjectStore};

    let storage = empty_in_memory_sqlite().await.unwrap();
    let pool = storage.pool();
    run_migrations(pool, &test_migrations_dir()).await.unwrap();
    for _ in 0..2 {
        configure_local_file_catalog(pool, false).await.unwrap();
        assert!(table_columns(pool, "files").await.is_empty());
        assert!(table_columns(pool, "file_tags").await.is_empty());
    }
    let projects = StorageProjectStore::new(Arc::new(storage.clone()))
        .await
        .unwrap();
    projects
        .reserve_project("remote", "owner", "node")
        .await
        .unwrap();
    projects.begin_retirement("remote").await.unwrap();
    projects.delete_project("remote").await.unwrap();

    configure_local_file_catalog(pool, true).await.unwrap();
    sqlx::raw_sql("INSERT INTO files(file_id,owner_user_id,storage_id,object_key,original_filename,status,metadata_json,created_at,updated_at) VALUES ('file','owner','local','object','name','uploading','{}',1,1);
        INSERT INTO file_tags(file_id,tag) VALUES ('file','tag');")
        .execute(pool).await.unwrap();
    for enabled in [false, true] {
        configure_local_file_catalog(pool, enabled).await.unwrap();
        let file: (String, String) =
            sqlx::query_as("SELECT object_key,tag FROM files JOIN file_tags USING(file_id)")
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(file, ("object".into(), "tag".into()));
    }
}
