use super::*;

#[tokio::test]
async fn history_identity_must_be_complete_even_before_admission() {
    let (_dir, store) = admitted_store().await;
    let mut absent = session();
    absent.session_id = "absent".into();
    assert_eq!(store.history_generation(&absent).await.unwrap(), None);
    for blank in ["", "  "] {
        let mut no_session = absent.clone();
        no_session.session_id = blank.into();
        let mut no_user = absent.clone();
        no_user.workspace.user_id = blank.into();
        let mut no_workspace = absent.clone();
        no_workspace.workspace.workspace_id = blank.into();
        let mut no_agent = session();
        no_agent.bound_agent_id = Some(blank.into());
        for scope in [no_session, no_user, no_workspace, no_agent] {
            assert!(store
                .history_generation(&scope)
                .await
                .unwrap_err()
                .is_code(ErrorCode::InvalidRequest));
            assert!(store
                .read_history_events(AgentSessionEventsParams {
                    session: scope,
                    after_cursor: None,
                    limit: 1
                })
                .await
                .unwrap_err()
                .is_code(ErrorCode::InvalidRequest));
        }
    }
}

async fn assert_reader_observes_rebinding<T>(
    store: &SqliteExecutionStore,
    read: impl std::future::Future<Output = TalosResult<T>>,
) {
    let gate = store.session_gate("session").unwrap();
    let writer = gate.clone().write_owned().await;
    let next_writer = gate.write_owned();
    tokio::pin!(read, next_writer);
    // Poll in order under the writer. Tokio's fair lock must queue the reader
    // ahead of the next writer, before any asynchronous identity lookup.
    tokio::select! {
        biased;
        _ = &mut read => panic!("read bypassed the writer"),
        _ = &mut next_writer => panic!("writers overlapped"),
        _ = std::future::ready(()) => {}
    }

    let mut rebound = session();
    rebound.workspace.user_id = "replacement".into();
    let changed = sqlx::query("UPDATE sessions SET binding_json = ? WHERE session_key = ?")
        .bind(encode(&rebound).unwrap())
        .bind(&rebound.session_id)
        .execute(&store.pool)
        .await
        .unwrap();
    assert_eq!(changed.rows_affected(), 1);
    drop(writer);

    tokio::select! {
        biased;
        _ = &mut next_writer => panic!("reader did not queue before the second writer"),
        result = &mut read => assert!(result.is_err_and(|e| e.is_code(ErrorCode::PermissionDenied))),
    }
}

#[tokio::test]
async fn history_events_queue_before_resolving_the_session_binding() {
    let (_dir, store) = admitted_store().await;
    let mut ids = session();
    ids.workspace.root.clear();
    let query = AgentSessionEventsParams {
        session: ids,
        after_cursor: None,
        limit: 1,
    };
    assert_reader_observes_rebinding(&store, store.read_history_events(query)).await;
}

#[tokio::test]
async fn history_payloads_queue_before_resolving_the_session_binding() {
    let (_dir, store) = admitted_store().await;
    store
        .append_supplement(history_supplement().0)
        .await
        .unwrap();
    seal_and_read_capture(&store).await;
    let mut ids = session();
    ids.workspace.root.clear();
    let params = agent_protocol::AgentExecutionPayloadParams {
        session: ids,
        identity: AgentTurnRef::new("session", "turn"),
        payload_id: "payload".into(),
        offset: 0,
        limit: 17,
    };
    assert_reader_observes_rebinding(&store, store.read_history_payload(params)).await;
}

#[tokio::test]
async fn history_accepts_saved_ids_but_execution_and_writes_require_the_exact_context() {
    let (_dir, store) = admitted_store().await;
    let mut ids = session();
    ids.workspace.root = Default::default();
    let query = AgentSessionEventsParams {
        session: ids.clone(),
        after_cursor: None,
        limit: 1,
    };
    assert_eq!(
        store
            .read_history_events(query.clone())
            .await
            .unwrap()
            .events
            .len(),
        1
    );
    assert!(store
        .read_events(query)
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    let mut tx = store.pool.begin().await.unwrap();
    assert!(SqliteExecutionStore::reserve_writer_binding(&mut tx, &ids)
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
}
