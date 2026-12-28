use super::*;
use std::sync::{Arc, RwLock};
use talos_config::{AgentWorkspaceScope, WorkspaceDefinition};
use talos_error::TalosError;
use talos_llm_provider::{
    ChatRequest, ChatResponse, ChatStream, LlmProvider, LlmProviderRouter, Usage,
};
use talos_memory::{
    DreamMemoryDayRevision, DreamMemoryDaySnapshot, DreamMemoryWriteRequest,
    UserWorkspaceMemoryEntry, UserWorkspaceMemorySection, WorkspaceMemoryOrigin,
};
use talos_store::{memory::MemoryStore, test_fixtures, SqliteExecutionStore};
use talos_types::{AgentProviderKind, TalosConfig};

struct Model;

#[async_trait::async_trait]
impl LlmProvider for Model {
    fn name(&self) -> &str {
        "test"
    }

    fn default_model(&self) -> String {
        "inner".into()
    }

    async fn chat(&self, request: ChatRequest) -> TalosResult<ChatResponse> {
        assert_eq!(request.model, "inner");
        Ok(ChatResponse {
            content: r#"[{"group":0,"action":"covered"}]"#.into(),
            reasoning: Default::default(),
            model: request.model,
            usage: Usage {
                prompt_tokens: 2,
                completion_tokens: 1,
                total_tokens: 3,
                ..Default::default()
            },
            finish_reason: Some("stop".into()),
            tool_calls: None,
        })
    }

    async fn stream(&self, _: ChatRequest) -> TalosResult<ChatStream> {
        unreachable!("consolidation uses chat")
    }
}

struct Router;

impl LlmProviderRouter for Router {
    fn provider_for(&self, _: &talos_types::ModelRef) -> TalosResult<Arc<dyn LlmProvider>> {
        Ok(Arc::new(Model))
    }
}

async fn admit_idle(history: &SqliteExecutionStore, session: &agent_protocol::AgentSessionContext) {
    use agent_protocol::{AgentExecutionCommand, AgentExecutionSettlement};
    use talos_agent_api::{AgentEventPayload, AgentTurnFailed, AgentTurnRef, AgentTurnStarted};

    let identity = AgentTurnRef::new(&session.session_id, "turn");
    let AgentExecutionCommand::Input { mut params } = test_fixtures::command() else {
        unreachable!()
    };
    params.identity = identity.clone();
    params.bound_agent_id = session.bound_agent_id.clone();
    let mut started = test_fixtures::event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    started.identity = identity.clone();
    history
        .admit(
            session,
            &AgentExecutionCommand::Input { params },
            vec![started],
            &test_fixtures::checkpoint(1),
        )
        .await
        .unwrap();
    let mut terminal = test_fixtures::event(
        2,
        AgentEventPayload::TurnFailed(AgentTurnFailed {
            error: TalosError::new(talos_error::ErrorCode::Cancelled, "Cancelled.").to_api_error(),
            retryable: false,
        }),
    );
    terminal.identity = identity;
    history
        .append(
            session,
            vec![terminal],
            &test_fixtures::checkpoint(2),
            Some(AgentExecutionSettlement::Finished {
                missing_registration: None,
                memory_usage: vec![],
                metrics: Default::default(),
            }),
        )
        .await
        .unwrap();
}

async fn seed_scope(
    service: &MemoryService,
    store: &MemoryStore,
    scope: &MemoryScope,
) -> Vec<PathBuf> {
    let timezone = talos_config::parse_timezone("UTC").unwrap();
    let mut paths = Vec::new();
    for (days_ago, body) in [
        (2, "release channel is blue"),
        (1, "release channel is blue today"),
    ] {
        let time = Utc::now() - chrono::Duration::days(days_ago);
        let date = DreamMemoryDate::parse(&time.format("%Y-%m-%d").to_string()).unwrap();
        let batch = MemoryWriteBatch {
            session_id: format!("source-{days_ago}"),
            project_id: Some("project".into()),
            occurred_at: time.timestamp(),
            source_from_seq: 1,
            source_until_seq: 3,
            candidates: vec![MemoryCandidate {
                kind: MemoryKind::Fact,
                title: "Release channel".into(),
                body: body.into(),
                importance: talos_types::MemoryImportance::Normal,
                ttl_seconds: std::num::NonZeroU64::new(30 * 86_400),
            }],
        };
        let request = DreamMemoryWriteRequest::from_snapshot(
            &DreamMemoryDaySnapshot::new(date, DreamMemoryDayRevision::from_content(None), vec![]),
            MemoryProducer::Provider(AgentProviderKind::Kernel),
            batch,
        );
        store
            .write_batch(scope, "memory", timezone, &request)
            .await
            .unwrap();
        paths.push(
            scope
                .workspace_root
                .join("memory")
                .join(format!("{date}.md")),
        );
    }
    let done = UserWorkspaceMemoryEntry::builder()
        .key("done")
        .section(UserWorkspaceMemorySection::ActiveContext)
        .title("Completed work")
        .kind(MemoryKind::Task)
        .summary("Finished the release")
        .status("completed")
        .build()
        .unwrap()
        .managed_by(WorkspaceMemoryOrigin::Tool);
    service
        .workspace_memory()
        .create_entry(scope, done)
        .await
        .unwrap();
    paths.push(scope.workspace_root.join("MEMORY.md"));
    paths
}

#[tokio::test]
async fn consolidation_follows_relocated_workspace_without_changing_admitted_binding() {
    // Ordinary Sessions, legacy shared Agents, and dedicated Agents use different binding layouts.
    for agent_scope in [
        None,
        Some(AgentWorkspaceScope::User),
        Some(AgentWorkspaceScope::Agent),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let old_prefix = dir.path().join("old");
        let new_prefix = dir.path().join("new");
        let history = Arc::new(
            SqliteExecutionStore::open(&dir.path().join("execution.sqlite"))
                .await
                .unwrap(),
        );
        let store = Arc::new(MemoryStore::in_memory().await.unwrap());
        let mut config = TalosConfig::default()
            .with_workspace_definition(WorkspaceDefinition::new("workspace", &old_prefix));
        config.agent.kernel.timezone = "UTC".into();
        config.timezone = "UTC".into();
        config.agent.inner_model = Some(talos_types::ModelRef {
            provider: "test".into(),
            id: "inner".into(),
        });
        config.llm = serde_json::from_value(json!({
            "provider":"test", "model":"inner", "custom_providers":{
                "test":{"name":"Test", "protocol":"chat", "base_url":"http://127.0.0.1:9",
                "models":[{"id":"inner"}]}
            }
        }))
        .unwrap();
        let mut session = test_fixtures::session();
        let layout = |prefix: &std::path::Path| {
            let user = prefix.join("alice");
            if agent_scope == Some(AgentWorkspaceScope::Agent) {
                user.join("agents/reviewer")
            } else {
                user
            }
        };
        session.workspace.root = layout(&old_prefix);
        if let Some(workspace_scope) = agent_scope {
            session.bound_agent_id = Some("reviewer".into());
            config.agent.agents = vec![talos_config::AgentDefinitionConfig {
                id: "reviewer".into(),
                workspace_scope,
                ..Default::default()
            }];
        }
        admit_idle(&history, &session).await;
        let mut sibling = session.clone();
        sibling.session_id = "sibling".into();
        admit_idle(&history, &sibling).await;
        let live = Arc::new(RwLock::new(config.clone()));
        let service = MemoryService::new(config, store.clone())
            .unwrap()
            .with_live_config(live.clone())
            .with_session_search(history.clone(), Arc::new(Router));
        let old = MemoryScope {
            workspace_id: session.workspace.workspace_id.clone(),
            user_id: session.workspace.user_id.clone(),
            workspace_root: layout(&old_prefix),
        };
        let old_files = seed_scope(&service, &store, &old).await;
        let old_content: Vec<_> = old_files
            .iter()
            .map(|path| std::fs::read(path).unwrap())
            .collect();
        live.write().unwrap().workspaces.definitions[0].root_prefix = new_prefix.clone();
        let current = MemoryScope {
            workspace_root: layout(&new_prefix),
            ..old.clone()
        };
        seed_scope(&service, &store, &current).await;
        let mut request = session.clone();
        request.workspace.root.clear();
        // The scheduler carries trusted logical IDs, not the former or current filesystem path.
        let mut visited = HashSet::new();
        service.consolidate(&request, &mut visited).await.unwrap();
        assert_eq!(visited, HashSet::from([current.workspace_root.clone()]));
        let batch = store
            .maintenance_batch(
                &current,
                "memory",
                talos_config::parse_timezone("UTC").unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(batch.entries().len(), 1);
        assert_eq!(batch.entries()[0].1.body(), "release channel is blue today");
        assert!(service
            .workspace_memory()
            .get_entry(&current, "done")
            .await
            .unwrap()
            .is_none());
        sibling.workspace.root.clear();
        service.consolidate(&sibling, &mut visited).await.unwrap();
        assert_eq!(visited.len(), 1);
        assert_eq!(
            history
                .read_profile("alice")
                .await
                .unwrap()
                .usage
                .total_tokens,
            3
        );
        assert_eq!(
            history.saved_session(&request).await.unwrap(),
            Some(session)
        );
        for (path, content) in old_files.iter().zip(old_content) {
            assert_eq!(std::fs::read(path).unwrap(), content);
        }
        let mut forbidden = request.clone();
        forbidden.workspace.user_id = "bob".into();
        assert!(service
            .consolidate(&forbidden, &mut HashSet::new())
            .await
            .unwrap_err()
            .is_code(talos_error::ErrorCode::PermissionDenied));
        if agent_scope.is_some() {
            live.write().unwrap().agent.agents.clear();
            assert!(service
                .consolidate(&request, &mut HashSet::new())
                .await
                .unwrap_err()
                .is_code(talos_error::ErrorCode::PermissionDenied));
        }
    }
}
