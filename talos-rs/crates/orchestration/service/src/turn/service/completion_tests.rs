use super::*;
use crate::test_support::recording_provider::{
    RecordingAgentCoordinator, RecordingAgentExecution, RecordingProvider,
};
use crate::test_support::{run_test_migrations, test_session_record};
use crate::{SessionMessageQueueService, TimelineEventService};
use agent_protocol::{AgentExecutionPurpose, AgentExecutionSettlement, AgentSessionEventCursor};
use talos_agent_api::{AgentEvent, AgentTurnCompleted};
use talos_storage::SqliteStorage;
use talos_store::profile::{DatabaseProfileStore, ProfileStore};
use talos_store::project::StorageProjectStore;
use talos_store::session::{
    AgentEventRecord, DatabaseSessionStore, SessionStore, WorkerSettlementRecord,
};
use talos_types::{ModelRef, TalosConfig, TokenUsage};

fn compaction_fact(execution_model: Option<ModelRef>) -> WorkerSettlementRecord {
    WorkerSettlementRecord {
        execution_purpose: AgentExecutionPurpose::Compaction,
        cursor: AgentSessionEventCursor {
            session_id: "s1".to_string(),
            generation: 0,
            offset: 1,
        },
        record: AgentEventRecord {
            event_seq: 1,
            persisted_at: 10,
            event: AgentEvent {
                identity: AgentTurnRef::new("s1", "turn-compact"),
                sequence: 1,
                occurred_at: 10,
                payload: CanonicalAgentEventPayload::TurnCompleted(AgentTurnCompleted {
                    stop_reason: AgentStopReason::EndTurn,
                }),
            },
        },
        settlement: AgentExecutionSettlement::Finished {
            metrics: AgentRunMetrics {
                usage: TokenUsage {
                    input_tokens: 4,
                    output_tokens: 2,
                    total_tokens: 6,
                    ..Default::default()
                },
                ..Default::default()
            },
            memory_usage: Vec::new(),
        },
        command: None,
        execution_model,
    }
}

async fn test_turn_service(
    storage: Arc<SqliteStorage>,
) -> (TurnService, Arc<DatabaseSessionStore>) {
    run_test_migrations(storage.pool()).await;
    let profile_store: Arc<dyn ProfileStore> = Arc::new(DatabaseProfileStore::new(&storage));
    let store = Arc::new(DatabaseSessionStore::new(storage.clone()).await.unwrap());
    let event_service = Arc::new(TimelineEventService::new(store.clone()));
    let config = TalosConfig::default();
    let sessions = Arc::new(
        crate::test_support::session_service(
            store.clone(),
            Arc::new(StorageProjectStore::new(storage).await.unwrap()),
            config.clone(),
        )
        .await,
    );
    let message_queue = SessionMessageQueueService::new(10).unwrap();
    let execution = Arc::new(RecordingAgentExecution::default());
    let (coordinator, _) = crate::test_worker::durable_with_provider_and_fault(
        Arc::new(RecordingAgentCoordinator),
        RecordingProvider::new(execution.clone()),
        execution.admission_fault.clone(),
    )
    .await;
    (
        TurnService::new(
            AgentExecutionDriver::new(coordinator, store.clone(), event_service, sessions),
            profile_store,
            message_queue,
            config,
            Arc::new(agent_protocol::NodeAdmissionGates::default()),
        ),
        store,
    )
}

#[tokio::test]
async fn record_worker_compaction_usage_skips_profile_attribution_when_model_is_none() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let (service, store) = test_turn_service(storage.clone()).await;
    let session = test_session_record("s1");
    store.insert_session_record(&session).await.unwrap();

    service
        .record_worker_compaction_usage(&session, &compaction_fact(None))
        .await
        .expect("compaction without execution_model should succeed");

    assert!(service
        .profile_store
        .model_usage(&session.user_id, 10)
        .await
        .unwrap()
        .is_empty());

    service
        .record_worker_compaction_usage(
            &session,
            &compaction_fact(Some(ModelRef {
                provider: "acp".to_string(),
                id: "sonnet".to_string(),
            })),
        )
        .await
        .expect("compaction with execution_model should record profile usage");

    let model_usage = service
        .profile_store
        .model_usage(&session.user_id, 10)
        .await
        .unwrap();
    assert_eq!(model_usage.len(), 1);
    assert_eq!(model_usage[0].model_ref.id, "sonnet");
}
