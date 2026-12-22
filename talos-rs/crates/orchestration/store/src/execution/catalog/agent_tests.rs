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

fn request(change: Option<AgentPresentation>) -> AgentPresentationRequest {
    AgentPresentationRequest {
        agent_id: "reviewer".into(),
        change,
    }
}

#[tokio::test]
async fn presentation_survives_reopen_and_stale_creation_cannot_overwrite_it() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("worker.sqlite");
    let store = WorkerExecutionStore::open(&path).await.unwrap();
    let initial = presentation("ink", 0);
    let created = store
        .agent_presentation("alice", request(Some(initial.clone())))
        .await
        .unwrap()
        .value
        .unwrap();
    assert_eq!(created.revision, 1);
    let changed = store
        .agent_presentation("alice", request(Some(presentation("blue", 1))))
        .await
        .unwrap()
        .value
        .unwrap();
    assert_eq!(changed.revision, 2);
    store.pool.close().await;

    let reopened = WorkerExecutionStore::open(&path).await.unwrap();
    assert!(reopened
        .agent_presentation("alice", request(Some(initial)))
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    let replayed = reopened
        .agent_presentation("alice", request(None))
        .await
        .unwrap()
        .value
        .unwrap();
    assert_eq!(replayed.color, "blue");
    assert_eq!(replayed.revision, 2);
    let row_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM agents WHERE node_id='embedded' AND agent_id='reviewer' AND pending=0",
    )
    .fetch_one(&reopened.pool)
    .await
    .unwrap();
    assert_eq!(row_count, 1);
}

#[tokio::test]
async fn concurrent_edits_commit_only_one_expected_revision() {
    let directory = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
        .await
        .unwrap();
    store
        .agent_presentation("alice", request(Some(presentation("ink", 0))))
        .await
        .unwrap();
    let (left, right) = tokio::join!(
        store.agent_presentation("alice", request(Some(presentation("blue", 1)))),
        store.agent_presentation("alice", request(Some(presentation("coral", 1)))),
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
        .agent_presentation("alice", request(Some(presentation("ink", 0))))
        .await
        .unwrap();
    assert!(store
        .agent_presentation("bob", request(None))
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
    value.model_selection = Some(selection.clone());
    store
        .agent_presentation("alice", request(Some(value)))
        .await
        .unwrap();
    store.pool.close().await;
    let reopened = WorkerExecutionStore::open(&path).await.unwrap();
    let saved = reopened
        .agent_presentation("alice", request(None))
        .await
        .unwrap()
        .value
        .unwrap();
    assert_eq!(saved.model_selection, Some(selection));
}
