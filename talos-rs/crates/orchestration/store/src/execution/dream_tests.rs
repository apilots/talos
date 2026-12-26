use super::*;

#[tokio::test]
async fn dream_usage_replays_after_restart_and_is_isolated_by_session_generation() {
    use agent_protocol::{DreamMemoryFormation, DreamMemoryParams};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("execution.sqlite");
    let store = SqliteExecutionStore::open(&path).await.unwrap();
    assert!(store
        .read_dream_formation(&DreamMemoryParams {
            session: session(),
            after_cursor: None,
            managed: false,
            acknowledge: false,
        })
        .await
        .unwrap_err()
        .is_code(ErrorCode::SessionNotFound));
    admit(&store).await;
    let params = DreamMemoryParams {
        session: session(),
        after_cursor: None,
        managed: false,
        acknowledge: false,
    };
    assert!(store
        .read_dream_formation(&params)
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    finish_turn(&store, &session(), "turn", 2).await;
    let formation = DreamMemoryFormation {
        covers_until_seq: None,
        model_usage: test_model_usage("stable-dream-call", "execution", "inner", 100),
        failure: Some(
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Formation interrupted after model usage.",
            )
            .to_api_error(),
        ),
    };
    let cursor = {
        let mut writer = store.pool.begin().await.unwrap();
        sqlx::query("UPDATE sessions SET generation=generation WHERE session_key=?")
            .bind("session")
            .execute(&mut *writer)
            .await
            .unwrap();
        let scope = session();
        let append = store.append_dream_formation(&scope, &formation);
        tokio::pin!(append);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), &mut append)
                .await
                .is_err(),
            "A concurrent writer must serialize before Dream binding reads"
        );
        writer.commit().await.unwrap();
        append.await.unwrap()
    };
    // Simulate a crash after local progress commits but before the receipt is finalized.
    store
        .advance_memory_progress("session", 0, 2)
        .await
        .unwrap();
    store.pool.close().await;
    let reopened = SqliteExecutionStore::open(&path).await.unwrap();
    let replay = reopened.read_dream_formation(&params).await.unwrap();
    assert_eq!(
        replay,
        agent_protocol::DreamMemoryResult {
            processed_until_seq: 2,
            formation: Some(formation),
            next_cursor: cursor.clone()
        }
    );
    let drained = reopened
        .read_dream_formation(&DreamMemoryParams {
            session: session(),
            after_cursor: Some(cursor.clone()),
            managed: false,
            acknowledge: false,
        })
        .await
        .unwrap();
    assert!(drained.formation.is_none());
    assert_eq!(drained.processed_until_seq, 2);
    let mut other = params.clone();
    other.session.workspace.user_id = "other-user".into();
    assert!(reopened
        .read_dream_formation(&other)
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    reopened.clear(&session(), 0).await.unwrap();
    assert!(reopened
        .read_dream_formation(&DreamMemoryParams {
            session: session(),
            after_cursor: Some(cursor),
            managed: false,
            acknowledge: false,
        })
        .await
        .unwrap_err()
        .is_code(ErrorCode::EventCursorExpired));
    assert!(reopened
        .read_dream_formation(&params)
        .await
        .unwrap()
        .formation
        .is_none());
}

#[tokio::test]
async fn managed_dream_consumption_survives_restart_and_rejects_skips() {
    use agent_protocol::DreamMemoryFormation;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("execution.sqlite");
    let store = SqliteExecutionStore::open(&path).await.unwrap();
    admit(&store).await;
    finish_turn(&store, &session(), "turn", 2).await;
    let (cursor, pending) = store.dream_consumption(&session()).await.unwrap();
    assert!(cursor.is_none());
    assert!(pending);
    assert_eq!(
        store.pending_dream_root("alice").await.unwrap().as_deref(),
        Some("session")
    );
    assert_eq!(store.pending_dream_root("other").await.unwrap(), None);
    let formation = DreamMemoryFormation {
        covers_until_seq: Some(2),
        model_usage: test_model_usage("managed-call", "execution", "inner", 100),
        failure: None,
    };
    let first = store
        .append_dream_formation(&session(), &formation)
        .await
        .unwrap();
    let second = store
        .append_dream_formation(&session(), &formation)
        .await
        .unwrap();
    assert!(store
        .acknowledge_dream(&session(), &second)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    store.acknowledge_dream(&session(), &first).await.unwrap();
    store.pool.close().await;
    let store = SqliteExecutionStore::open(&path).await.unwrap();
    assert_eq!(
        store.dream_consumption(&session()).await.unwrap(),
        (Some(first), true)
    );
    store.acknowledge_dream(&session(), &second).await.unwrap();
    assert_eq!(
        store.dream_consumption(&session()).await.unwrap(),
        (Some(second), false)
    );
    store.clear(&session(), 0).await.unwrap();
    assert_eq!(
        store.dream_consumption(&session()).await.unwrap(),
        (None, false)
    );
}

#[tokio::test]
async fn direct_acp_turn_without_display_does_not_wake_for_dream() {
    let directory = tempfile::tempdir().unwrap();
    let store = SqliteExecutionStore::open(&directory.path().join("execution.sqlite"))
        .await
        .unwrap();
    let mut scope = session();
    scope.provider_kind = talos_types::AgentProviderKind::Codex;
    scope.bound_agent_id = Some("direct-acp".into());
    scope.definition = Some(talos_types::AgentDefinitionInfo {
        conversation_session_id: None,
        agent_id: "direct-acp".into(),
        name: "Direct".into(),
        enabled: true,
        description: String::new(),
        provider_kind: talos_types::AgentProviderKind::Codex,
        provider_available: true,
        definition_revision: 1,
        system: false,
    });
    store
        .admit(
            &scope,
            &command(),
            vec![event(
                1,
                AgentEventPayload::TurnStarted(AgentTurnStarted {}),
            )],
            &checkpoint(1),
        )
        .await
        .unwrap();
    finish_turn(&store, &scope, "turn", 2).await;
    assert_eq!(
        store.dream_consumption(&scope).await.unwrap(),
        (None, false)
    );
    assert_eq!(store.pending_dream_root("alice").await.unwrap(), None);
}
