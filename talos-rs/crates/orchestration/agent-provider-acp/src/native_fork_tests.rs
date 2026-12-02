use super::*;
use talos_agent::AgentResult;

fn fork_events(dir: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(dir.join("workspace/native-fork-events.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

async fn open_source_and_fork(
    worker: &LocalExecutionHarness,
    session: &AgentSessionContext,
) -> AgentResult<AgentNativeSessionResult> {
    native(
        worker,
        session,
        AgentNativeSessionCommand::Open {
            target: source(),
            config_options: None,
        },
    )
    .await?;
    native(
        worker,
        session,
        AgentNativeSessionCommand::Fork {
            target: AgentNativeSessionTarget::Current,
            cursor_id: Some("source-cursor".into()),
            config_options: Some(vec![AgentNativeInitialConfigOption {
                config_id: "toggle".into(),
                value: AgentNativeConfigValue::Boolean { value: true },
            }]),
        },
    )
    .await
}

#[tokio::test]
async fn native_fork_uses_new_identity_for_prompt_and_restart_without_deleting_source() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let (dir, worker, session) = fixture::<5>().await;
        let AgentNativeSessionResult::Fork {
            session_id,
            config_options,
            ..
        } = open_source_and_fork(&worker, &session).await.unwrap()
        else {
            panic!("Expected acknowledged native Fork")
        };
        assert_ne!(session_id, "source");
        assert_eq!(
            config_options[1].kind,
            AgentNativeConfigKind::Boolean {
                current_value: true
            }
        );
        let binding_path = crate::binding::path(&dir.path().join("acp"), "python3", &session);
        assert!(
            matches!(crate::binding::Binding::load(&binding_path).unwrap().unwrap().session,
            crate::binding::SessionId::V2(id) if id == session_id)
        );
        let before = worker
            .read_session_events(AgentSessionEventsParams {
                session: session.clone(),
                after_cursor: None,
                limit: 32,
            })
            .await
            .unwrap();
        assert!(before.events.is_empty());
        run(&worker, params(dir.path(), "fork-first")).await;
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
        drop(worker);
        let store = Arc::new(
            WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
                .await
                .unwrap(),
        );
        let restored = native_harness::<5>(dir.path(), store);
        run(&restored, params(dir.path(), "fork-restored")).await;
        assert_eq!(
            persisted_texts(&restored, session).await,
            [
                format!("fork={session_id};input=fork-first"),
                format!("fork={session_id};input=fork-restored"),
            ]
        );
        let events = fork_events(dir.path());
        assert!(events
            .iter()
            .any(|event| event["method"] == "session/close"
                && event["params"]["sessionId"] == "source"));
        assert!(!events
            .iter()
            .any(|event| event["method"] == "session/delete"));
        assert!(events
            .iter()
            .any(|event| event["method"] == "session/resume"
                && event["params"]["sessionId"] == session_id
                && event["params"]["replayFrom"]["type"] == "start"));
        restored.shutdown(Duration::from_secs(5)).await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn native_fork_binding_save_failure_closes_acknowledged_fork_and_preserves_source_binding() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let (dir, worker, session) = fixture::<6>().await;
        let error = open_source_and_fork(&worker, &session).await.unwrap_err();
        assert!(error.is_code(talos_error::ErrorCode::InternalError), "{:?}", error.to_api_error());
        let state: serde_json::Value = serde_json::from_slice(
            &std::fs::read(dir.path().join("workspace/native-fork-state.json")).unwrap(),
        ).unwrap();
        let events = fork_events(dir.path());
        assert!(events.iter().any(|event| event["method"] == "session/close" && event["params"]["sessionId"] == state["fork"]));
        assert!(!events.iter().any(|event| event["method"] == "session/delete"));
        std::fs::remove_file(dir.path().join("acp")).unwrap();
        std::fs::rename(dir.path().join("acp-held"), dir.path().join("acp")).unwrap();
        let binding_path = crate::binding::path(&dir.path().join("acp"), "python3", &session);
        assert!(matches!(crate::binding::Binding::load(&binding_path).unwrap().unwrap().session,
            crate::binding::SessionId::V2(id) if id == "source"));
        let opened = native(&worker, &session, AgentNativeSessionCommand::Open {
            target: AgentNativeSessionTarget::Current, config_options: None,
        }).await.unwrap();
        assert!(matches!(opened, AgentNativeSessionResult::Opened { session_id, .. } if session_id == "source"));
        let replay = worker.read_session_events(AgentSessionEventsParams {
            session, after_cursor: None, limit: 32,
        }).await.unwrap();
        assert!(replay.events.is_empty());
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    }).await.unwrap();
}
