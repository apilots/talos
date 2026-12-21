use std::fs;

use super::*;

#[tokio::test]
async fn sqlx_ledger_skips_an_already_applied_migration() {
    let temp = tempfile::tempdir().expect("temp migration directory");
    fs::write(
        temp.path().join("202608290001_create_upgrade_probe.sql"),
        "CREATE TABLE upgrade_probe (id INTEGER PRIMARY KEY);",
    )
    .unwrap();
    let pool = SqlitePool::connect("sqlite::memory:")
        .await
        .expect("connect sqlite");

    let first = DatabaseMigrationRunner::new(&pool, temp.path())
        .run()
        .await
        .expect("apply migration");
    let second = DatabaseMigrationRunner::new(&pool, temp.path())
        .run()
        .await
        .expect("skip applied migration");

    assert_eq!(
        (
            first.applied_versions,
            first.previously_applied_count,
            first.total_applied_count,
            second.applied_versions,
            second.previously_applied_count,
            second.total_applied_count,
        ),
        (vec![202608290001], 0, 1, Vec::<i64>::new(), 1, 1)
    );
}

#[tokio::test]
async fn session_kind_upgrade_preserves_managed_ownership_and_captured_metadata() {
    let migrations =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite");
    let pool = SqlitePool::connect("sqlite::memory:").await.unwrap();
    let all = sqlx::migrate::Migrator::new(migrations.clone())
        .await
        .unwrap();
    let prior = sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(
            all.iter()
                .filter(|entry| entry.version < 202611210001)
                .cloned()
                .collect(),
        ),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    prior.run(&pool).await.unwrap();
    sqlx::raw_sql(
        r#"INSERT INTO agent_nodes(node_id, owner_user_id, display_name, mode, credential_hash,
                credential_expires_at, created_at, updated_at)
           VALUES ('managed-node', 'user', 'Talo', 'remote', zeroblob(32), 10000, 1, 1);
           INSERT INTO managed_workers(instance_id, owner_user_id, node_id, short_id, image,
                revision, generation, desired, step, home_ready, last_activity_at, operation_at,
                conversation_session_id)
           VALUES ('instance', 'user', 'managed-node', '12345678', 'worker', 1, 1,
                'running', 'stable', 1, 1, 1, 'canonical');
           INSERT INTO managed_worker_deletions(instance_id, owner_user_id, node_id, generation)
           VALUES ('retired', 'user', 'retired-node', 1);
           INSERT INTO sync_bindings(hub_id, account_id, source_user_id, computers_json)
           VALUES ('hub', 'user', 'user', '[]');"#,
    )
    .execute(&pool)
    .await
    .unwrap();

    let cases = [
        ("ordinary", "embedded", "standard"),
        ("canonical", "managed-node", "talo"),
        ("additional", "managed-node", "talo"),
        ("retired-chat", "retired-node", "talo"),
    ];
    for (id, node, _) in cases {
        sqlx::query(
            "INSERT INTO sessions (session_key, agent_id, workspace_id, user_id, source_type,
             source_provider, execution_node_id, created_at, last_activity, environment_json,
             conf_json, usage_json)
             VALUES (?, 'agent', 'workspace', 'user', 'desktop', 'sdk', ?, 1, 2, 'null', '{}', '{}')",
        )
        .bind(id)
        .bind(node)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            r#"INSERT INTO resource_revisions(kind, resource_id, owner_user_id, execution_node_id, changes_json)
             VALUES ('session', ?, 'user', ?,
             '{"before":{"fields":{"title":"before"}},"after":{"fields":{"title":"after"}}}')"#,
        )
        .bind(id)
        .bind(node)
        .execute(&pool)
        .await
        .unwrap();
        let projection = serde_json::json!({
            "snapshot": {"session": {"id": id, "nodeId": node}}, "active_turns": []
        });
        sqlx::query(
            "INSERT INTO sync_documents(hub_id, account_id, kind, resource_id, generation, deleted,
             snapshot_blob, version_vector, session_projection_json)
             VALUES ('hub', 'user', 'session', ?, 0, 0, X'', X'', ?)",
        )
        .bind(id)
        .bind(projection.to_string())
        .execute(&pool)
        .await
        .unwrap();
        let snapshot = serde_json::json!({
            "kind": "session", "data": {"session": {"id": id, "nodeId": node}}
        });
        let changes = serde_json::json!([
            {"type": "metadata", "data": {"before": null, "after": snapshot}},
            {"type": "reset", "data": {"historyGeneration": 1}},
            {"type": "metadata", "data": {"before": snapshot, "after": snapshot}}
        ]);
        sqlx::query(
            "INSERT INTO sync_outbox(hub_id, account_id, source_user_id, kind, resource_id,
             changes_json, created_at) VALUES ('hub', 'user', 'user', 'session', ?, ?, 1)",
        )
        .bind(id)
        .bind(changes.to_string())
        .execute(&pool)
        .await
        .unwrap();
    }

    // Verify the historical migration before retiring its replica tables.
    let through_replica = sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(
            all.iter()
                .filter(|entry| entry.version < 202612200001)
                .cloned()
                .collect(),
        ),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    through_replica.run(&pool).await.unwrap();
    for (id, node, kind) in cases {
        let stored: String =
            sqlx::query_scalar("SELECT session_kind FROM sessions WHERE session_key=?")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(stored, kind);
        let revision: String =
            sqlx::query_scalar("SELECT changes_json FROM resource_revisions WHERE resource_id=?")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&revision).unwrap(),
            serde_json::json!({
                "before": {"fields": {"title": "before", "session_kind": kind}},
                "after": {"fields": {"title": "after", "session_kind": kind}}
            })
        );
        let projection: String = sqlx::query_scalar(
            "SELECT json_extract(session_projection_json, '$.snapshot.session.sessionKind')
             FROM sync_documents WHERE resource_id=?",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(projection, kind);
        let outbox: String =
            sqlx::query_scalar("SELECT changes_json FROM sync_outbox WHERE resource_id=?")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
        let snapshot = serde_json::json!({
            "kind": "session",
            "data": {"session": {"id": id, "nodeId": node, "sessionKind": kind}}
        });
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&outbox).unwrap(),
            serde_json::json!([
                {"type": "metadata", "data": {"before": null, "after": snapshot}},
                {"type": "reset", "data": {"historyGeneration": 1}},
                {"type": "metadata", "data": {"before": snapshot, "after": snapshot}}
            ])
        );
    }
    // Each pending source must independently survive a failed upgrade.
    for (table, seed, expected) in [
        // Exporting a version does not prove the remote acknowledged it.
        ("sync_outbox", "UPDATE sync_outbox SET exported_version_json='{}'", 4),
        ("sync_import_stages", "INSERT INTO sync_import_stages(hub_id,account_id,session_id,version_json,base_generation,base_event_seq) VALUES ('hub','user','pending','{}',0,0)", 1),
        ("sync_capture_batches", "INSERT INTO sync_capture_batches(id,state) VALUES ('pending','staged')", 1),
        ("sync_snapshots", "INSERT INTO sync_snapshots(id,state,bytes) VALUES ('pending','staged',0)", 1),
    ] {
        sqlx::query(seed).execute(&pool).await.unwrap();
        assert!(DatabaseMigrationRunner::new(&pool, &migrations).run().await.is_err(), "{table}");
        let retained: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
            .fetch_one(&pool).await.unwrap();
        assert_eq!(retained, expected, "{table}");
        sqlx::query(&format!("DELETE FROM {table}")).execute(&pool).await.unwrap();
    }

    DatabaseMigrationRunner::new(&pool, &migrations)
        .run()
        .await
        .unwrap();
    let retired: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sqlite_master WHERE name IN
         ('resource_revisions','sync_documents','sync_outbox','sync_resource_capture',
          'sync_import_stages','sync_snapshots','sync_snapshot_chunks','sync_capture_batches','visible_sync_outbox')",
    ).fetch_one(&pool).await.unwrap();
    assert_eq!(retired, 0);
    let binding: String = sqlx::query_scalar(
        "SELECT source_user_id FROM sync_bindings WHERE hub_id='hub' AND account_id='user'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(binding, "user");
    let second = DatabaseMigrationRunner::new(&pool, &migrations)
        .run()
        .await
        .unwrap();
    assert!(second.applied_versions.is_empty());
}

#[tokio::test]
async fn disconnected_bindings_do_not_block_upgrade_or_change_an_acknowledged_worker() {
    let migrations =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite");
    let pool = SqlitePool::connect("sqlite::memory:").await.unwrap();
    let all = sqlx::migrate::Migrator::new(migrations.clone())
        .await
        .unwrap();
    sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(
            all.iter()
                .filter(|m| m.version < 202612200001)
                .cloned()
                .collect(),
        ),
        ..sqlx::migrate::Migrator::DEFAULT
    }
    .run(&pool)
    .await
    .unwrap();
    for node in ["online", "offline"] {
        sqlx::query("INSERT INTO sessions(session_key,user_id,execution_node_id,agent_id,workspace_id,source_type,source_provider,created_at,last_activity,title,pinned,environment_json,conf_json,usage_json,message_count)
          VALUES(?,'owner',?,'agent','ws','http','http',1,2,?,1,'null','{}','{}',4)")
          .bind(node).bind(node).bind(format!("private-{node}")).execute(&pool).await.unwrap();
    }
    for _ in 0..2 {
        DatabaseMigrationRunner::new(&pool, &migrations)
            .run()
            .await
            .unwrap();
    }
    let messages: i64 = sqlx::query_scalar("SELECT SUM(json_extract(m.value,'$.messages')) FROM pending_handoffs p,json_each(p.payload,'$.messages') m WHERE p.kind='execution_authority'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(messages, 8);
    let jobs:Vec<(String,String,String,String)>=sqlx::query_as("SELECT receipt,kind,resource,payload FROM pending_handoffs WHERE owner='owner' AND node='online' AND kind='session'").fetch_all(&pool).await.unwrap();
    assert_eq!(jobs.len(), 1);
    let (receipt, kind, resource_id, payload) = jobs.into_iter().next().unwrap();
    let batch = agent_protocol::HandoffBatch {
        receipt: receipt.clone(),
        kind,
        resource_id,
        payload,
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("execution.db");
    let worker = talos_agent_store::WorkerExecutionStore::open(&path)
        .await
        .unwrap();
    let request = agent_protocol::SessionDisplayRequest {
        session_id: "online".into(),
        agent_id: "agent".into(),
        ..Default::default()
    };
    assert_eq!(
        worker
            .import_handoff("owner", batch.clone())
            .await
            .unwrap()
            .receipt,
        receipt
    );
    let saved = worker
        .session_display("owner", request.clone())
        .await
        .unwrap();
    assert_eq!(saved.title, "private-online");
    assert!(saved.pinned);
    worker
        .session_display(
            "owner",
            agent_protocol::SessionDisplayRequest {
                pinned: Some(false),
                ..request.clone()
            },
        )
        .await
        .unwrap();
    drop(worker);
    // Lose the first reply. Reopening and retrying must not replay over a newer edit.
    let worker = talos_agent_store::WorkerExecutionStore::open(&path)
        .await
        .unwrap();
    assert!(worker
        .import_handoff("another", batch.clone())
        .await
        .is_err());
    assert_eq!(
        worker.import_handoff("owner", batch).await.unwrap().receipt,
        receipt
    );
    assert!(
        !worker
            .session_display("owner", request)
            .await
            .unwrap()
            .pinned
    );
    assert!(
        sqlx::query("DELETE FROM sessions WHERE session_key='offline'")
            .execute(&pool)
            .await
            .is_err()
    );
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM pending_handoffs WHERE node='offline' AND json_extract(payload,'$.title')='private-offline'").fetch_one(&pool).await.unwrap();
    assert_eq!(count, 1);
    sqlx::query("INSERT INTO projects(project_id,user_id,execution_node_id,state) VALUES('p','owner','offline','active');
        INSERT INTO pending_handoffs(owner,node,kind,resource,payload) VALUES
        ('owner','offline','agent','a','{}'), ('owner','offline','project','p','{}')")
        .execute(&pool).await.unwrap();
    assert!(
        sqlx::query("UPDATE projects SET state='retiring' WHERE project_id='p'")
            .execute(&pool)
            .await
            .is_err()
    );
    sqlx::query("INSERT INTO agent_nodes(node_id,owner_user_id,display_name,mode,status,created_at,updated_at,revoked) VALUES('offline','owner','','remote','disabled',0,0,1)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE projects SET state='retiring' WHERE project_id='p'; DELETE FROM projects WHERE project_id='p'")
        .execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM sessions WHERE session_key='offline'")
        .execute(&pool)
        .await
        .unwrap();
    let remaining: Vec<(String, String)> =
        sqlx::query_as("SELECT node,kind FROM pending_handoffs ORDER BY node,kind")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        remaining,
        [
            ("online".into(), "execution_authority".into()),
            ("online".into(), "session".into()),
        ]
    );
}

#[tokio::test]
async fn failed_ddl_releases_schema_locks_before_returning_to_another_connection() {
    let migrations = tempfile::tempdir().unwrap();
    fs::write(
        migrations.path().join("202608290001_failed_probe.sql"),
        "CREATE TABLE upgrade_probe(id INTEGER);
         CREATE TRIGGER reject_probe BEFORE INSERT ON upgrade_probe
         BEGIN SELECT RAISE(ABORT,'controlled upgrade failure'); END;
         INSERT INTO upgrade_probe VALUES(1);",
    )
    .unwrap();
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(2)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    let mut reader = pool.acquire().await.unwrap();
    assert!(DatabaseMigrationRunner::new(&pool, migrations.path())
        .run()
        .await
        .is_err());
    let retained: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sqlite_master WHERE name='upgrade_probe'")
            .fetch_one(&mut *reader)
            .await
            .unwrap();
    assert_eq!(retained, 0);
}
