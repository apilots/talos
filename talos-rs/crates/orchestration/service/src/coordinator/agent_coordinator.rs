use std::sync::Arc;

use agent_protocol::{
    AgentAdmission, AgentContext, AgentHarness, AgentInputParams, AgentInterruptParams,
    AgentRunExecution, AgentRunParams, AgentSessionContext, NodeMode, NodeStatus,
};
use async_trait::async_trait;
use talos_agent_api::AgentInterruptOutcome;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_router::Router;
use talos_store::node::AgentNodeStore;
use talos_store::session::SessionStore;

use super::registry::EMBEDDED_NODE_ID;
use super::{
    AgentCoordinator, AgentRouter, AgentSelectionParams, WorkerHarnessFactory, WorkerRegistry,
};

/// Default Coordinator that routes stable Agent bindings to the embedded Harness.
pub struct CoordinatorImpl {
    registry: WorkerRegistry,
    agent_router: AgentRouter,
    session_store: Arc<dyn SessionStore>,
    node_store: Arc<dyn AgentNodeStore>,
}

impl CoordinatorImpl {
    /// Create an empty Coordinator using the configured new-Session router.
    pub fn new(
        router: Arc<dyn Router>,
        session_store: Arc<dyn SessionStore>,
        node_store: Arc<dyn AgentNodeStore>,
    ) -> Self {
        let registry = WorkerRegistry::new();
        let agent_router = AgentRouter::new(router, registry.clone());
        Self {
            registry,
            agent_router,
            session_store,
            node_store,
        }
    }

    /// Register the embedded Worker endpoint and its lightweight Agent deployment hints.
    pub async fn register_worker(
        &self,
        node_id: String,
        harness_factory: WorkerHarnessFactory,
        environment: Arc<dyn agent_protocol::WorkerEnvironment>,
        deployments: Vec<agent_protocol::Deployment>,
    ) -> TalosResult<()> {
        if node_id != EMBEDDED_NODE_ID {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Only the embedded Worker can be registered",
            ));
        }
        self.registry
            .register_worker(node_id, harness_factory, Some(environment), deployments)
            .await
    }

    async fn session_node(
        &self,
        agent_id: &str,
        session_id: &str,
        user_id: Option<&str>,
    ) -> TalosResult<String> {
        if agent_id.trim().is_empty() {
            return Err(TalosError::internal("Agent binding cannot be empty"));
        }
        let record = self
            .session_store
            .get_session_record(session_id)
            .await?
            .ok_or_else(|| {
                TalosError::new(ErrorCode::SessionNotFound, "Agent Session is not found")
            })?;
        let namespace = self
            .session_store
            .get_workspace_user_id(session_id)
            .await?
            .unwrap_or_else(|| record.user_id.clone());
        if record.agent_id != agent_id || user_id.is_some_and(|user_id| user_id != namespace) {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Agent Session binding does not match request",
            ));
        }
        if record.execution_node_id != EMBEDDED_NODE_ID {
            return Err(node_unavailable());
        }
        Ok(record.execution_node_id)
    }

    async fn harness(
        &self,
        agent_id: &str,
        session_id: &str,
        user_id: Option<&str>,
    ) -> TalosResult<Arc<dyn AgentHarness>> {
        let node_id = self.session_node(agent_id, session_id, user_id).await?;
        self.registry.get(&node_id, agent_id).await
    }

    async fn session_environment(
        &self,
        context: &AgentSessionContext,
    ) -> TalosResult<Arc<dyn agent_protocol::WorkerEnvironment>> {
        let node_id = self
            .session_node(
                &context.agent_id,
                &context.session_id,
                Some(&context.workspace.user_id),
            )
            .await?;
        self.registry.environment(&node_id).await
    }

    async fn validate_environment_node(&self, node_id: &str) -> TalosResult<()> {
        if node_id.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Node ID cannot be empty",
            ));
        }
        if node_id != EMBEDDED_NODE_ID {
            return Err(TalosError::new(
                ErrorCode::ResourceNotFound,
                "Worker node was not found",
            ));
        }
        let node = self
            .node_store
            .get(EMBEDDED_NODE_ID)
            .await?
            .ok_or_else(|| {
                TalosError::new(ErrorCode::ResourceNotFound, "Worker node was not found")
            })?;
        if node.mode != NodeMode::Embedded || node.status != NodeStatus::Enabled {
            return Err(node_unavailable());
        }
        Ok(())
    }

    async fn context_harness(&self, context: &AgentContext) -> TalosResult<Arc<dyn AgentHarness>> {
        self.harness(
            &context.session.agent_id,
            &context.session.session_id,
            Some(&context.session.workspace.user_id),
        )
        .await
    }
}

fn node_unavailable() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "Bound Agent execution node is unavailable",
    )
}

#[async_trait]
impl AgentCoordinator for CoordinatorImpl {
    async fn read_execution_payload(
        &self,
        params: agent_protocol::AgentExecutionPayloadParams,
    ) -> TalosResult<agent_protocol::AgentExecutionPayloadResult> {
        self.session_environment(&params.session)
            .await?
            .read_execution_payload(params)
            .await
    }
    async fn read_session_events(
        &self,
        params: agent_protocol::AgentSessionEventsParams,
    ) -> TalosResult<agent_protocol::AgentSessionEventsResult> {
        self.session_environment(&params.session)
            .await?
            .read_session_events(params)
            .await
    }
    async fn read_session_execution_state(
        &self,
        session: AgentSessionContext,
    ) -> TalosResult<Option<agent_protocol::SessionExecutionState>> {
        self.session_environment(&session)
            .await?
            .read_session_execution_state(session)
            .await
    }

    async fn worker_environment(
        &self,
        node_id: &str,
        _user_id: &str,
    ) -> TalosResult<Arc<dyn agent_protocol::WorkerEnvironment>> {
        self.validate_environment_node(node_id).await?;
        self.registry.environment(node_id).await
    }

    async fn refresh_worker_inventory(
        &self,
        node_id: &str,
        context: agent_protocol::WorkerEnvironmentContext,
    ) -> TalosResult<Vec<agent_protocol::AgentDefinitionObservation>> {
        if node_id != EMBEDDED_NODE_ID {
            return Err(node_unavailable());
        }
        let environment = self.registry.environment(node_id).await?;
        let inventory = environment.list_agent_definitions(context).await?.data;
        self.registry
            .update_deployments(
                node_id,
                inventory
                    .iter()
                    .map(|definition| agent_protocol::Deployment {
                        agent_id: definition.agent_id.clone(),
                    })
                    .collect(),
            )
            .await?;
        Ok(inventory)
    }

    async fn session_harness(
        &self,
        context: &AgentSessionContext,
    ) -> TalosResult<Arc<dyn AgentHarness>> {
        self.harness(
            &context.agent_id,
            &context.session_id,
            Some(&context.workspace.user_id),
        )
        .await
    }

    async fn resolve_agent(&self, params: AgentSelectionParams) -> TalosResult<String> {
        self.agent_router.resolve_agent(params).await
    }

    async fn select_execution_node(
        &self,
        agent_id: &str,
        _user_id: &str,
        preferred_node_id: Option<&str>,
    ) -> TalosResult<String> {
        if let Some(node_id) = preferred_node_id {
            self.validate_environment_node(node_id).await?;
            return Ok(node_id.to_owned());
        }
        let embedded_registered = self
            .registry
            .nodes_for_agent(agent_id)
            .await
            .into_iter()
            .any(|node_id| node_id == EMBEDDED_NODE_ID);
        if embedded_registered {
            if let Some(node) = self.node_store.get(EMBEDDED_NODE_ID).await? {
                if node.mode == NodeMode::Embedded
                    && node.owner_user_id.is_none()
                    && node.status == NodeStatus::Enabled
                {
                    return Ok(EMBEDDED_NODE_ID.to_owned());
                }
            }
        }
        Err(TalosError::new(
            ErrorCode::ResourceNotFound,
            "No eligible Agent execution node is registered",
        ))
    }

    async fn start(&self, params: AgentRunParams) -> TalosResult<AgentRunExecution> {
        let harness = self.context_harness(&params.context).await?;
        harness.start(params).await
    }

    async fn submit_input(&self, params: AgentInputParams) -> TalosResult<AgentAdmission> {
        let harness = self
            .harness(&params.agent_id, &params.identity.session_id, None)
            .await?;
        harness.submit_input(params).await
    }

    async fn interrupt(&self, params: AgentInterruptParams) -> TalosResult<AgentInterruptOutcome> {
        let harness = self
            .harness(&params.agent_id, &params.identity.session_id, None)
            .await?;
        harness.interrupt(params).await
    }

    async fn compact_session(&self, context: AgentContext) -> TalosResult<AgentRunExecution> {
        let harness = self.context_harness(&context).await?;
        harness.compact_session(context).await
    }

    async fn clear_session(
        &self,
        params: AgentSessionContext,
        expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        let harness = self
            .harness(
                &params.agent_id,
                &params.session_id,
                Some(&params.workspace.user_id),
            )
            .await?;
        harness.clear_session(params, expected_history_cursor).await
    }

    async fn retire_session(
        &self,
        params: AgentSessionContext,
        expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        let harness = self
            .harness(
                &params.agent_id,
                &params.session_id,
                Some(&params.workspace.user_id),
            )
            .await?;
        harness
            .retire_session(params, expected_history_cursor)
            .await
    }

    async fn close_session(
        &self,
        params: AgentSessionContext,
        expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        let harness = self
            .harness(
                &params.agent_id,
                &params.session_id,
                Some(&params.workspace.user_id),
            )
            .await?;
        harness.close_session(params, expected_history_cursor).await
    }
}

#[cfg(test)]
mod affinity_tests {
    use std::path::Path;

    use talos_storage::SqliteStorage;
    use talos_store::node::DatabaseAgentNodeStore;
    use talos_store::session::DatabaseSessionStore;

    use super::super::test_support::{harness_factory, TestHarness};
    use super::*;

    fn session_record(id: &str, execution_node_id: &str) -> talos_store::session::SessionRecord {
        talos_store::session::SessionRecord {
            session_kind: talos_types::SessionKind::Standard,
            id: id.into(),
            agent_id: "default".into(),
            execution_node_id: execution_node_id.into(),
            tree_root_session_id: None,
            title: talos_types::DEFAULT_SESSION_TITLE.into(),
            user_id: "user-1".into(),
            source_type: talos_types::talos::SessionSourceType::System,
            source_provider: talos_types::talos::SessionSourceProvider::System,
            environment: None,
            created_at: 0,
            last_activity: 0,
            message_count: 0,
            latest_turn_seq: 0,
            usage: Default::default(),
            conf: Default::default(),
            workspace_id: "default".into(),
            project_id: None,
            current_directory: None,
            pinned: false,
        }
    }

    #[tokio::test]
    async fn embedded_routing_selects_enabled_embedded_worker_and_rejects_remote_nodes() {
        let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
        talos_store::migration::run_migrations(
            storage.pool(),
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite"),
        )
        .await
        .unwrap();
        let node_store = Arc::new(DatabaseAgentNodeStore::new(&storage));
        let now = chrono::Utc::now().timestamp();
        node_store
            .upsert_embedded(NodeStatus::Enabled, now)
            .await
            .unwrap();
        let store = Arc::new(DatabaseSessionStore::new(storage).await.unwrap());
        store
            .insert_session_record(&session_record("session-embedded", "embedded"))
            .await
            .unwrap();
        store
            .insert_session_record(&session_record("session-remote", "z-laptop"))
            .await
            .unwrap();

        let coordinator = CoordinatorImpl::new(
            Arc::new(talos_router::RouterImpl::new()),
            store,
            node_store.clone(),
        );
        let embedded: Arc<dyn AgentHarness> = Arc::new(TestHarness);
        let environment = Arc::new(crate::manager::Manager::new(
            Arc::new(std::sync::RwLock::new(talos_config::Config::default())),
            None,
        ));
        assert!(coordinator
            .register_worker(
                "z-laptop".into(),
                harness_factory(embedded.clone()),
                environment.clone(),
                vec![],
            )
            .await
            .unwrap_err()
            .is_code(ErrorCode::InvalidRequest));
        coordinator
            .register_worker(
                "embedded".into(),
                harness_factory(embedded.clone()),
                environment,
                vec![agent_protocol::Deployment {
                    agent_id: "default".into(),
                }],
            )
            .await
            .unwrap();

        assert_eq!(
            coordinator
                .select_execution_node("default", "user-1", None)
                .await
                .unwrap(),
            "embedded"
        );
        assert_eq!(
            coordinator
                .select_execution_node("only-embedded", "user-1", Some("embedded"))
                .await
                .unwrap(),
            "embedded"
        );
        assert!(coordinator
            .select_execution_node("only-embedded", "user-1", None)
            .await
            .unwrap_err()
            .is_code(ErrorCode::ResourceNotFound));
        assert!(coordinator
            .select_execution_node("default", "user-1", Some("z-laptop"))
            .await
            .unwrap_err()
            .is_code(ErrorCode::ResourceNotFound));
        assert!(coordinator
            .select_execution_node("default", "user-1", Some(" "))
            .await
            .unwrap_err()
            .is_code(ErrorCode::InvalidRequest));
        assert!(coordinator
            .worker_environment("embedded", "user-1")
            .await
            .is_ok());
        assert!(coordinator
            .worker_environment("z-laptop", "user-1")
            .await
            .err()
            .unwrap()
            .is_code(ErrorCode::ResourceNotFound));

        assert!(Arc::ptr_eq(
            &coordinator
                .harness("default", "session-embedded", Some("user-1"))
                .await
                .unwrap(),
            &embedded
        ));
        assert!(coordinator
            .harness("default", "session-remote", Some("user-1"))
            .await
            .err()
            .unwrap()
            .is_code(ErrorCode::ServiceUnavailable));
        assert!(coordinator
            .harness("other-agent", "session-embedded", Some("user-1"))
            .await
            .err()
            .unwrap()
            .is_code(ErrorCode::PermissionDenied));
        assert!(coordinator
            .harness("default", "session-embedded", Some("user-2"))
            .await
            .err()
            .unwrap()
            .is_code(ErrorCode::PermissionDenied));

        node_store
            .upsert_embedded(NodeStatus::Disabled, now + 1)
            .await
            .unwrap();
        assert!(coordinator
            .select_execution_node("default", "user-1", None)
            .await
            .unwrap_err()
            .is_code(ErrorCode::ResourceNotFound));
        assert!(coordinator
            .select_execution_node("default", "user-1", Some("embedded"))
            .await
            .unwrap_err()
            .is_code(ErrorCode::ServiceUnavailable));
        assert!(coordinator
            .worker_environment("embedded", "user-1")
            .await
            .err()
            .unwrap()
            .is_code(ErrorCode::ServiceUnavailable));
    }
}
