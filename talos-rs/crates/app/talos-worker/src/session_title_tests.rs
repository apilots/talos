use super::*;
use agent_protocol::{AgentHarness, AgentSessionTitleMode};
use std::sync::{Arc, Mutex, RwLock};
use talos_llm_provider::{ChatRequest, ChatResponse, ChatStream, LlmProvider, LlmProviderRouter};

#[derive(Default)]
struct AuxiliaryModel(Mutex<Vec<ChatRequest>>);
#[async_trait::async_trait]
impl LlmProvider for AuxiliaryModel {
    fn name(&self) -> &str {
        "worker-test"
    }
    fn default_model(&self) -> String {
        "worker-inner-model".into()
    }
    async fn chat(&self, request: ChatRequest) -> TalosResult<ChatResponse> {
        let model = request.model.clone();
        self.0.lock().unwrap().push(request);
        Ok(ChatResponse {
            content: "External session title".into(),
            reasoning: Default::default(),
            model,
            usage: talos_llm_provider::Usage {
                prompt_tokens: 7,
                completion_tokens: 3,
                total_tokens: 10,
                ..Default::default()
            },
            finish_reason: Some("stop".into()),
            tool_calls: None,
        })
    }
    async fn stream(&self, _: ChatRequest) -> TalosResult<ChatStream> {
        unreachable!("Auxiliary title generation uses chat")
    }
}
struct AuxiliaryRouter(Arc<AuxiliaryModel>);
impl LlmProviderRouter for AuxiliaryRouter {
    fn provider_for(&self, model: &talos_types::ModelRef) -> TalosResult<Arc<dyn LlmProvider>> {
        assert_eq!(model.provider, "worker-test");
        assert_eq!(model.id, "worker-inner-model");
        Ok(self.0.clone())
    }
}
async fn external_fixture() -> (
    tempfile::TempDir,
    WorkerHarness,
    AgentSessionTitleParams,
    Arc<AuxiliaryModel>,
) {
    let directory = tempfile::tempdir().unwrap();
    let history = Arc::new(
        talos_store::execution::WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
            .await
            .unwrap(),
    );
    let mut session = crate::execution_history::tests::scope();
    session.agent_id = "external-agent".into();
    session.workspace.root = directory.path().join("workspace");
    crate::execution_history::tests::admit_turn(&history, &session, 0, 32, true).await;
    let mut config = talos_config::Config::default();
    config.agent.inner_model = Some(talos_types::ModelRef {
        provider: "worker-test".into(),
        id: "worker-inner-model".into(),
    });
    config.llm = serde_json::from_value(serde_json::json!({
        "provider": "worker-test",
        "model": "worker-inner-model",
        "custom_providers": {
            "worker-test": {
                "name": "Worker Test",
                "protocol": "chat",
                "base_url": "http://127.0.0.1:9",
                "models": [{"id": "worker-inner-model"}]
            }
        }
    }))
    .unwrap();
    let model = Arc::new(AuxiliaryModel::default());
    // The real ACP Harness stays lazy; auxiliary calls never launch the vendor process.
    let execution = talos_agent::create_agent_harness(
        session.agent_id.clone(),
        talos_agent_provider_codex::CodexAgentProvider::new(directory.path().join("acp")),
        history.clone(),
    );
    let harness = WorkerHarness {
        kernel: None,
        execution,
        config: Arc::new(RwLock::new(config)),
        execution_gate: Arc::default(),
        model_router: Arc::new(AuxiliaryRouter(model.clone())),
        worktrees: Arc::new(talos_service::WorkerWorktreeService::new(
            history.clone(),
            directory.path().join(".talos"),
        )),
        history,
        title_requests: Default::default(),
        workspace_memory: Arc::new(talos_service::UserWorkspaceMemoryService::new()),
        browser: talos_browser::BrowserRuntime::new(
            directory.path().into(),
            talos_types::BrowserHostKind::Native,
            Arc::new(|| Ok(false)),
        )
        .unwrap(),
    };
    let params = AgentSessionTitleParams {
        identity: talos_agent_api::AgentTurnRef::new(&session.session_id, "turn-0"),
        session,
        mode: AgentSessionTitleMode::Generate,
    };
    (directory, harness, params, model)
}

#[tokio::test]
async fn external_provider_titles_use_retained_canonical_history_and_worker_auxiliary_usage() {
    let (_directory, harness, mut params, model) = external_fixture().await;
    params.mode = AgentSessionTitleMode::ReadRetained;
    assert!(harness
        .generate_session_title(params.clone())
        .await
        .unwrap()
        .is_none());
    assert!(model.0.lock().unwrap().is_empty());
    params.mode = AgentSessionTitleMode::Generate;
    let generated = harness
        .generate_session_title(params.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        generated.outcome,
        AgentSessionTitleOutcome::Generated {
            title: "External session title".into()
        }
    );
    let usage = generated.model_usage.as_ref().unwrap();
    assert_eq!(usage.model_ref.id, "worker-inner-model");
    assert_eq!(usage.usage.total_tokens, 10);
    params.mode = AgentSessionTitleMode::ReadRetained;
    assert_eq!(
        harness.generate_session_title(params).await.unwrap(),
        Some(generated)
    );
    let requests = model.0.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].messages[1]
        .content
        .contains("inspect local results"));
}

#[tokio::test]
async fn external_provider_dream_memory_rejects_missing_kernel_projection_without_a_model_call() {
    let (_directory, harness, params, model) = external_fixture().await;
    let error = harness
        .form_dream_memory(agent_protocol::DreamMemoryParams {
            session: params.session,
            after_cursor: None,
        })
        .await
        .unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
    assert!(model.0.lock().unwrap().is_empty());
}

#[path = "native_session_tests.rs"]
mod native_session_tests;
