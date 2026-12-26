use super::*;
#[tokio::test]
async fn title_result_replays_after_restart_and_rejects_other_scope_or_generation() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("execution.sqlite");
    let store = SqliteExecutionStore::open(&path).await.unwrap();
    admit(&store).await;
    let params = agent_protocol::AgentSessionTitleParams {
        mode: agent_protocol::AgentSessionTitleMode::Generate,
        session: session(),
        identity: talos_agent_api::AgentTurnRef::new("session", "turn"),
    };
    assert!(store
        .read_session_title(&params)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    let AgentExecutionCommand::Input { params: input } = command() else {
        unreachable!()
    };
    let mut message = input.input;
    message.blocks.push(talos_agent_api::AgentMessageBlock {
        block_id: "title-input".into(),
        status: talos_agent_api::AgentMessageBlockStatus::Completed,
        content: talos_agent_api::AgentMessageBlockContent::UserContent(
            talos_agent_api::AgentUserContent::Text {
                text: "\u{754c}".repeat(100_000),
            },
        ),
        started_at: 1,
        completed_at: Some(1),
    });
    store
        .append(
            &session(),
            vec![event(2, AgentEventPayload::MessageCompleted(message))],
            &checkpoint(2),
            None,
        )
        .await
        .unwrap();
    finish_turn(&store, &session(), "turn", 3).await;
    assert!(store.needs_session_title(&params).await.unwrap());
    let text = store.session_title_text(&params).await.unwrap();
    assert_eq!(text.user_message, "\u{754c}".repeat(400));
    assert!(text.assistant_response.is_empty());
    let mut next = command();
    let AgentExecutionCommand::Input { params: input } = &mut next else {
        unreachable!()
    };
    input.identity.turn_id = "next".into();
    input.input.turn_id = "next".into();
    input.input.message_id = "next-message".into();
    let mut started = event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    started.identity.turn_id = "next".into();
    store
        .admit(&session(), &next, vec![started], &checkpoint(1))
        .await
        .unwrap();
    assert_eq!(
        store
            .session_title_text(&params)
            .await
            .unwrap()
            .user_message,
        text.user_message
    );
    let result = agent_protocol::AgentSessionTitleResult {
        outcome: agent_protocol::AgentSessionTitleOutcome::Generated {
            title: "Local execution title".into(),
        },
        model_usage: Some(test_model_usage(
            "execution-title-call",
            "target",
            "inner",
            42,
        )),
    };
    {
        let mut writer = store.pool.begin().await.unwrap();
        sqlx::query("UPDATE sessions SET generation=generation WHERE session_key=?")
            .bind("session")
            .execute(&mut *writer)
            .await
            .unwrap();
        let save = store.save_session_title(&params, &result);
        tokio::pin!(save);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), &mut save)
                .await
                .is_err(),
            "A concurrent writer must serialize before title binding reads"
        );
        writer.commit().await.unwrap();
        save.await.unwrap();
    }
    store.pool.close().await;
    let store = SqliteExecutionStore::open(&path).await.unwrap();
    assert!(!store.needs_session_title(&params).await.unwrap());
    assert_eq!(
        store.read_session_title(&params).await.unwrap(),
        Some(result)
    );
    let mut other = params.clone();
    other.session.workspace.user_id = "other".into();
    assert!(store
        .read_session_title(&other)
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    finish_turn(&store, &session(), "next", 2).await;
    let sessions = register_session(&store, &session().session_id, None).await;
    use crate::session::SessionStore;
    assert!(sessions
        .set_session_pinned(&session().session_id, true)
        .await
        .unwrap());
    assert!(
        sessions
            .load_hydrated_session(&session().session_id)
            .await
            .unwrap()
            .unwrap()
            .pinned
    );
    store.clear(&session(), 0).await.unwrap();
    let current = sessions
        .load_hydrated_session(&session().session_id)
        .await
        .unwrap()
        .unwrap();
    assert!(current.pinned);
    assert_eq!(current.title, talos_types::DEFAULT_SESSION_TITLE);
    assert!(store
        .read_session_title(&params)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
}

async fn register_session(
    store: &SqliteExecutionStore,
    session_id: &str,
    title: Option<&str>,
) -> crate::session::SqliteSessionStore {
    let sessions =
        crate::session::SqliteSessionStore::new(std::sync::Arc::new(store.storage.clone()))
            .await
            .unwrap();
    let mut record = crate::test_support::test_session_record(session_id);
    record.provider_kind = session().provider_kind;
    record.bound_agent_id = session().bound_agent_id;
    record.user_id = session().workspace.user_id;
    record.workspace_id = session().workspace.workspace_id;
    if let Some(title) = title {
        record.title = title.into();
    }
    use crate::session::SessionStore;
    sessions.insert_session_record(&record).await.unwrap();
    sessions
}

#[tokio::test]
async fn user_title_suppresses_generation_without_a_retained_result() {
    let (_directory, store) = admitted_store().await;
    let params = agent_protocol::AgentSessionTitleParams {
        mode: agent_protocol::AgentSessionTitleMode::Generate,
        session: session(),
        identity: AgentTurnRef::new("session", "turn"),
    };
    let sessions = register_session(&store, &session().session_id, Some("User title")).await;
    use crate::session::SessionStore;
    let current = sessions
        .load_hydrated_session(&session().session_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(current.title, "User title");
    finish_turn(&store, &session(), "turn", 2).await;
    assert!(store.read_session_title(&params).await.unwrap().is_none());
    assert!(!store.needs_session_title(&params).await.unwrap());
}
