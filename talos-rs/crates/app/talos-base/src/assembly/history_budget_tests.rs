use std::sync::Arc;

use crate::assembly::runtime_tests::{admit_turn, completed_message_events, scope};
use agent_protocol::AgentExecutionSettlement;
use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentStopReason, AgentTurnCompleted, AgentTurnRef,
};
use talos_agent_kernel::{compact_session_memory, MemoryCompactionPolicy, MemoryFormationParams};
use talos_llm_provider::{ChatRequest, ChatResponse, ChatStream, LlmProvider};
use talos_memory::{
    DreamMemoryDate, DreamMemoryDayRevision, DreamMemoryDaySnapshot, DreamMemoryFormationStore,
    DreamMemoryWriteRequest, MemoryScope,
};
use talos_service::turns::{ExecutionHistory, MAX_LOCAL_HISTORY_BYTES};
use talos_store::SqliteExecutionStore;

struct NoopDreamStore;
impl DreamMemoryFormationStore for NoopDreamStore {
    fn read_day<'a>(
        &'a self,
        _scope: &'a MemoryScope,
        date: DreamMemoryDate,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = talos_error::TalosResult<DreamMemoryDaySnapshot>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            Ok(DreamMemoryDaySnapshot::new(
                date,
                DreamMemoryDayRevision::Missing,
                Vec::new(),
            ))
        })
    }
    fn write<'a>(
        &'a self,
        _scope: &'a MemoryScope,
        _request: DreamMemoryWriteRequest,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = talos_error::TalosResult<()>> + Send + 'a>,
    > {
        Box::pin(async { Ok(()) })
    }
}

#[derive(Default)]
struct CompactionModel(std::sync::Mutex<Vec<ChatRequest>>);
#[async_trait::async_trait]
impl LlmProvider for CompactionModel {
    fn name(&self) -> &str {
        "bounded-compaction"
    }
    fn default_model(&self) -> String {
        "bounded-compaction".into()
    }
    async fn chat(&self, request: ChatRequest) -> talos_error::TalosResult<ChatResponse> {
        let model = request.model.clone();
        self.0.lock().unwrap().push(request);
        Ok(ChatResponse {
            content: r#"{"mode":"compaction","title":"Bounded history","memory_candidates":[]}"#
                .into(),
            reasoning: Default::default(),
            model,
            usage: Default::default(),
            finish_reason: Some("stop".into()),
            tool_calls: None,
        })
    }
    async fn stream(&self, _request: ChatRequest) -> talos_error::TalosResult<ChatStream> {
        unreachable!("compaction uses chat")
    }
}

#[tokio::test]
async fn compaction_budget_reloads_the_real_source_before_future_tool_outputs() {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(
        SqliteExecutionStore::open(&directory.path().join("budget.sqlite"))
            .await
            .unwrap(),
    );
    let session = scope();
    admit_turn(&store, &session, 0, 600, false).await;
    let identity = AgentTurnRef::new(&session.session_id, "turn-0");
    let mut checkpoint = store.checkpoint(&identity).await.unwrap().unwrap();
    let mut extra = checkpoint.messages[1].clone();
    extra.message_id = "future-tool-result".into();
    extra.blocks[0].block_id = "future-result".into();
    checkpoint.messages.push(extra.clone());
    let mut events = completed_message_events(&identity, &extra, checkpoint.last_sequence);
    checkpoint.last_sequence = events.last().unwrap().sequence + 1;
    events.push(AgentEvent {
        identity: identity.clone(),
        sequence: checkpoint.last_sequence,
        occurred_at: 1,
        payload: AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    });
    store
        .append(
            &session,
            events,
            &checkpoint,
            Some(AgentExecutionSettlement::Finished {
                missing_registration: None,
                memory_usage: vec![],
                metrics: checkpoint.metrics.clone(),
            }),
        )
        .await
        .unwrap();
    let positions = store
        .history_messages(&identity, Some(0), 3, MAX_LOCAL_HISTORY_BYTES)
        .await
        .unwrap()
        .message_event_sequences;
    let terminal_offset = store
        .terminal_events(&session.session_id, None, 1)
        .await
        .unwrap()[0]
        .0 as u64;
    let history = crate::assembly::factory::KernelExecutionHistory(ExecutionHistory(store.clone()));
    let artifacts = Arc::new(talos_agent_provider_kernel::FileKernelSessionArtifactStore);
    let source = talos_agent_provider_kernel::KernelSessionPromptContextSource::new(
        Arc::new(history.clone()),
        artifacts.clone(),
        directory.path().to_owned(),
        session.session_id.clone(),
    );
    let mut config = talos_config::AgentKernelConfig {
        workspace_dir: directory.path().to_string_lossy().into(),
        ..Default::default()
    };
    // Keep both existing protected outputs: the read window must move, rather
    // than disabling an enabled class or discarding an unchanged source cursor.
    config.compaction.tool_output_keep_last = 2;
    let memory_scope = MemoryScope {
        workspace_id: "default".into(),
        user_id: "alice".into(),
        workspace_root: directory.path().to_owned(),
    };
    let model = Arc::new(CompactionModel::default());
    let mut covered = Vec::new();
    for _ in 0..3 {
        let result = compact_session_memory(
            MemoryFormationParams {
                session_id: &session.session_id,
                producer: talos_memory::MemoryProducer::Provider(session.provider_kind),
                dream_memory_store: &NoopDreamStore,
                memory_scope: &memory_scope,
                session_artifact_store: artifacts.as_ref(),
                session_prompt_context_source: &source,
                memory_progress_store: &history,
                kernel_config: &config,
            },
            "bounded-compaction",
            model.clone(),
            MemoryCompactionPolicy::for_compaction().with_compaction_input_budget_tokens(Some(256)),
        )
        .await
        .unwrap();
        covered.push(result.covers_until_seq);
    }
    assert_eq!(
        covered,
        vec![
            Some(positions[0].1 as u64),
            Some(positions[1].1 as u64),
            Some(terminal_offset)
        ],
    );
    assert_eq!(
        store.memory_progress(&session.session_id).await.unwrap(),
        terminal_offset
    );
    let requests = model.0.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(!requests[0].messages[1]
        .content
        .contains("Tool read_file result"));
    assert!(requests[1].messages[1]
        .content
        .contains("Tool read_file result"));
}
