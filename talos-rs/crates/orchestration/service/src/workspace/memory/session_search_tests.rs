use super::*;
use std::sync::{Mutex, RwLock};
use talos_llm_provider::{
    ChatRequest, ChatResponse, ChatStream, LlmProvider, LlmProviderRouter, Usage,
};
use talos_memory::MemoryReader;
use talos_types::MemorySearchRequest;

#[derive(Default)]
struct RewriteModel(Mutex<Vec<String>>);

#[async_trait::async_trait]
impl LlmProvider for RewriteModel {
    fn name(&self) -> &str {
        "test"
    }
    fn default_model(&self) -> String {
        "inner".into()
    }
    async fn chat(&self, request: ChatRequest) -> talos_error::TalosResult<ChatResponse> {
        assert_eq!(request.model, "inner");
        let query = request.messages.last().unwrap().content.clone();
        self.0.lock().unwrap().push(query.clone());
        let content = match query.as_str() {
            "slow" => std::future::pending().await,
            "invalid" => "not\na phrase",
            "failure" => return Err(talos_error::TalosError::internal("model unavailable")),
            _ => "cinnamon",
        };
        Ok(ChatResponse {
            content: content.into(),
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
    async fn stream(&self, _: ChatRequest) -> talos_error::TalosResult<ChatStream> {
        unreachable!("rewrite uses chat")
    }
}

struct Router(Arc<RewriteModel>);
impl LlmProviderRouter for Router {
    fn provider_for(
        &self,
        _: &talos_types::ModelRef,
    ) -> talos_error::TalosResult<Arc<dyn LlmProvider>> {
        Ok(self.0.clone())
    }
}

fn request(text: &str) -> MemorySearchRequest {
    MemorySearchRequest {
        node_id: None,
        query: text.into(),
        limit: Some(1),
        kinds: None,
        since_at: None,
        until_at: None,
    }
}

#[tokio::test]
async fn session_search_rewrites_only_opted_in_misses_and_records_model_usage() {
    let root = tempfile::tempdir().unwrap();
    let history = Arc::new(
        talos_store::SqliteExecutionStore::open(&root.path().join("execution.sqlite"))
            .await
            .unwrap(),
    );
    let session = talos_store::test_fixtures::start(&history, "s1", Some("active"), 1).await;
    let scope = MemoryScope {
        workspace_id: session.workspace.workspace_id.clone(),
        user_id: session.workspace.user_id.clone(),
        workspace_root: root.path().join("alice"),
    };
    let mut config = TalosConfig::default().with_workspace_definition(
        talos_config::WorkspaceDefinition::new("workspace", root.path().to_path_buf()),
    );
    config.agent.inner_model = Some(talos_types::ModelRef {
        provider: "test".into(),
        id: "inner".into(),
    });
    config.llm = serde_json::from_value(serde_json::json!({
        "provider":"test", "model":"ordinary", "custom_providers":{
            "test":{"name":"Test", "protocol":"chat", "base_url":"http://127.0.0.1:9",
            "models":[{"id":"ordinary"},{"id":"inner"}]}
        }
    }))
    .unwrap();
    let live = Arc::new(RwLock::new(config.clone()));
    let model = Arc::new(RewriteModel::default());
    let store = Arc::new(talos_store::memory::MemoryStore::in_memory().await.unwrap());
    let service = MemoryService::new(config, store.clone())
        .unwrap()
        .with_live_config(live.clone())
        .with_session_search(history.clone(), Arc::new(Router(model.clone())));
    let content = dream_memory(
        "2026-07-17",
        &[
            ("mem_11111111111111111111111111111111", "Cinnamon", "Global"),
            ("mem_22222222222222222222222222222222", "Cinnamon", "Active"),
        ],
    )
    .replace(
        "false\n\nActive",
        "false\n- **Project ID:** active\n\nActive",
    );
    std::fs::create_dir_all(scope.workspace_root.join("memory")).unwrap();
    std::fs::write(scope.workspace_root.join("memory/2026-07-17.md"), content).unwrap();
    store
        .rebuild_scope(
            &scope,
            "memory",
            talos_config::parse_timezone("UTC").unwrap(),
        )
        .await
        .unwrap();
    let search = |text: &str| service.search_in_session(&scope, "s1", request(text));
    assert!(search("spice").await.unwrap().data.is_empty());
    live.write().unwrap().memory.query_rewrite_enabled = true;
    let raw = search("cinnamon").await.unwrap();
    assert_eq!(raw.data[0].source.project_id.as_deref(), Some("active"));
    assert!(MemoryReader::search(&service, &scope, request("spice"))
        .await
        .unwrap()
        .data
        .is_empty());
    let mut unauthorized = scope.clone();
    unauthorized.user_id = "bob".into();
    assert!(service
        .search_in_session(&unauthorized, "s1", request("spice"))
        .await
        .is_err());
    talos_store::test_fixtures::start(&history, "unassigned", None, 2).await;
    let no_project = service
        .search_in_session(&scope, "unassigned", request("cinnamon"))
        .await
        .unwrap();
    assert_eq!(
        no_project,
        MemoryReader::search(&service, &scope, request("cinnamon"))
            .await
            .unwrap()
    );
    assert_eq!(no_project.data[0].source.project_id, None);
    assert!(model.0.lock().unwrap().is_empty());
    // Hold the profile writer past the rewrite deadline. Accounting must finish
    // after the lock is released without blocking or dropping the successful result.
    let mut writer = talos_store::test_fixtures::pool(&history)
        .begin()
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET generation = generation WHERE session_key='s1'")
        .execute(&mut *writer)
        .await
        .unwrap();
    let runtime = service.session_search.as_ref().unwrap();
    tokio::time::pause();
    let before = tokio::time::Instant::now();
    assert_eq!(
        runtime
            .rewrite(&live, &session, "spice")
            .await
            .unwrap()
            .as_deref(),
        Some("cinnamon")
    );
    assert!(before.elapsed() < std::time::Duration::from_millis(1500));
    tokio::time::advance(std::time::Duration::from_secs(2)).await;
    tokio::time::resume();
    writer.rollback().await.unwrap();
    wait_for_usage(&history, 3).await;
    assert_eq!(search("spice").await.unwrap(), raw);
    let mut filtered = request("spice");
    filtered.kinds = Some(vec![MemoryKind::Decision]);
    assert!(service
        .search_in_session(&scope, "s1", filtered)
        .await
        .unwrap()
        .data
        .is_empty());
    assert!(search("invalid").await.unwrap().data.is_empty());
    assert!(search("failure").await.unwrap().data.is_empty());
    assert_eq!(
        *model.0.lock().unwrap(),
        ["spice", "spice", "spice", "invalid", "failure"]
    );
    wait_for_usage(&history, 12).await;
    tokio::time::pause();
    let before = tokio::time::Instant::now();
    assert!(runtime
        .rewrite(&live, &session, "slow")
        .await
        .unwrap()
        .is_none());
    // Tokio rounds a deadline up to the next timer-wheel millisecond.
    assert!((1500..=1501).contains(&before.elapsed().as_millis()));
    assert_eq!(
        model
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|query| *query == "slow")
            .count(),
        1
    );
}

async fn wait_for_usage(history: &talos_store::SqliteExecutionStore, tokens: u32) {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let recorded = history
                .read_profile("alice")
                .await
                .unwrap()
                .usage
                .total_tokens;
            if recorded >= tokens {
                assert_eq!(recorded, tokens);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}
