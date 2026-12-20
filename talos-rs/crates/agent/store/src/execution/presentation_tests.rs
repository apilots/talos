use super::WorkerExecutionStore;
use agent_protocol::{AgentPresentation, AgentPresentationRequest};
use talos_error::ErrorCode;

fn presentation(color: &str, revision: u64) -> AgentPresentation {
    AgentPresentation {
        shape: "orbit".into(),
        color: color.into(),
        file_id: String::new(),
        model_selection: None,
        revision,
        created_at: 1,
        updated_at: 1,
    }
}

fn request(
    legacy: Option<AgentPresentation>,
    change: Option<AgentPresentation>,
) -> AgentPresentationRequest {
    AgentPresentationRequest {
        agent_id: "reviewer".into(),
        legacy,
        change,
    }
}

#[tokio::test]
async fn presentation_survives_reopen_and_legacy_import_cannot_overwrite_it() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("worker.sqlite");
    let store = WorkerExecutionStore::open(&path).await.unwrap();
    let legacy = presentation("ink", 7);
    let imported = store
        .agent_presentation("alice", request(Some(legacy.clone()), None))
        .await
        .unwrap()
        .value
        .unwrap();
    assert_eq!(imported.revision, 7);
    let changed = store
        .agent_presentation("alice", request(None, Some(presentation("blue", 7))))
        .await
        .unwrap()
        .value
        .unwrap();
    assert_eq!(changed.revision, 8);
    store.pool.close().await;

    let reopened = WorkerExecutionStore::open(&path).await.unwrap();
    let replayed = reopened
        .agent_presentation("alice", request(Some(legacy), None))
        .await
        .unwrap()
        .value
        .unwrap();
    assert_eq!(replayed.color, "blue");
    assert_eq!(replayed.revision, 8);
}

#[tokio::test]
async fn concurrent_edits_commit_only_one_expected_revision() {
    let directory = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
        .await
        .unwrap();
    store
        .agent_presentation("alice", request(None, Some(presentation("ink", 0))))
        .await
        .unwrap();
    let (left, right) = tokio::join!(
        store.agent_presentation("alice", request(None, Some(presentation("blue", 1)))),
        store.agent_presentation("alice", request(None, Some(presentation("coral", 1)))),
    );
    assert!(
        matches!((left, right), (Ok(_), Err(error)) | (Err(error), Ok(_)) if error.is_code(ErrorCode::Conflict))
    );
}

#[tokio::test]
async fn presentation_does_not_cross_accounts() {
    let directory = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
        .await
        .unwrap();
    store
        .agent_presentation("alice", request(None, Some(presentation("ink", 0))))
        .await
        .unwrap();
    assert!(store
        .agent_presentation("bob", request(None, None))
        .await
        .unwrap()
        .value
        .is_none());
}

#[tokio::test]
async fn model_selection_survives_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("worker.sqlite");
    let store = WorkerExecutionStore::open(&path).await.unwrap();
    let selection: talos_types::ModelSelection = serde_json::from_value(serde_json::json!({
        "modelRef": { "provider": "controlled", "id": "alternate" },
        "reasoningEffort": null
    }))
    .unwrap();
    let mut value = presentation("ink", 0);
    value.model_selection = Some(agent_protocol::harness_pb::encode_model_selection(
        selection.clone(),
    ));
    store
        .agent_presentation("alice", request(None, Some(value)))
        .await
        .unwrap();
    store.pool.close().await;
    let reopened = WorkerExecutionStore::open(&path).await.unwrap();
    let saved = reopened
        .agent_presentation("alice", request(None, None))
        .await
        .unwrap()
        .value
        .unwrap();
    assert_eq!(
        agent_protocol::harness_pb::decode_model_selection(saved.model_selection).unwrap(),
        selection
    );
}
