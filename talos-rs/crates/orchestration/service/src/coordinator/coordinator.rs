use std::sync::Arc;

use agent_protocol::{
    AgentAdmission, AgentContext, AgentHarness, AgentInputParams, AgentInterruptParams,
    AgentRunExecution, AgentRunParams, AgentSessionContext,
};
use async_trait::async_trait;
use talos_agent_api::AgentInterruptOutcome;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_router::Router;
use talos_store::node::NodeStore;
use talos_store::session::SessionStore;

use talos_types::{NodeMode, NodeStatus, LOCAL_COMPUTER_ID};

use super::{
    AgentCoordinator, AgentRouter, AgentSelectionParams, HarnessRegistry, LocalAgentAvailability,
    LocalExecution,
};

/// Default Coordinator that routes stable Agent bindings to the local Harness.
pub struct Coordinator {
    registry: HarnessRegistry,
    agent_router: AgentRouter,
    session_store: Arc<dyn SessionStore>,
    node_store: Arc<dyn NodeStore>,
}

impl Coordinator {
    /// Create a Coordinator without local execution dependencies.
    /// Execution-dependent requests fail explicitly with [`ErrorCode::ServiceUnavailable`].
    pub fn new(
        router: Arc<dyn Router>,
        session_store: Arc<dyn SessionStore>,
        node_store: Arc<dyn NodeStore>,
    ) -> Self {
        let registry = HarnessRegistry::unavailable();
        let agent_router = AgentRouter::new(router, registry.clone());
        Self {
            registry,
            agent_router,
            session_store,
            node_store,
        }
    }

    /// Create a Coordinator wired to local execution dependencies supplied at assembly time.
    pub fn with_local_execution(
        router: Arc<dyn Router>,
        session_store: Arc<dyn SessionStore>,
        node_store: Arc<dyn NodeStore>,
        local: LocalExecution,
    ) -> TalosResult<Self> {
        let registry = HarnessRegistry::with_local(local)?;
        let agent_router = AgentRouter::new(router, registry.clone());
        Ok(Self {
            registry,
            agent_router,
            session_store,
            node_store,
        })
    }

    async fn validate_session_binding(
        &self,
        agent_id: &str,
        session_id: &str,
        user_id: Option<&str>,
    ) -> TalosResult<()> {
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
        Ok(())
    }

    async fn harness(
        &self,
        agent_id: &str,
        session_id: &str,
        user_id: Option<&str>,
    ) -> TalosResult<Arc<dyn AgentHarness>> {
        self.validate_session_binding(agent_id, session_id, user_id)
            .await?;
        self.registry.harness(agent_id)
    }

    async fn session_environment(
        &self,
        context: &AgentSessionContext,
    ) -> TalosResult<Arc<dyn agent_protocol::NodeEnvironment>> {
        self.validate_session_binding(
            &context.agent_id,
            &context.session_id,
            Some(&context.workspace.user_id),
        )
        .await?;
        self.registry.environment(LOCAL_COMPUTER_ID)
    }

    async fn validate_environment_node(&self, node_id: &str) -> TalosResult<()> {
        if node_id.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Node ID cannot be empty",
            ));
        }
        if node_id != LOCAL_COMPUTER_ID {
            return Err(TalosError::new(
                ErrorCode::ResourceNotFound,
                "Computer node was not found",
            ));
        }
        self.validate_local_computer().await
    }

    async fn validate_local_computer(&self) -> TalosResult<()> {
        let node = self
            .node_store
            .get(LOCAL_COMPUTER_ID)
            .await?
            .ok_or_else(|| {
                TalosError::new(ErrorCode::ResourceNotFound, "Computer node was not found")
            })?;
        if node.mode() != NodeMode::Local
            || node.owner_user_id.is_some()
            || node.status != NodeStatus::Enabled
        {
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
impl AgentCoordinator for Coordinator {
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

    async fn node_environment(
        &self,
        node_id: &str,
        _user_id: &str,
    ) -> TalosResult<Arc<dyn agent_protocol::NodeEnvironment>> {
        self.validate_environment_node(node_id).await?;
        self.registry.environment(node_id)
    }

    async fn ensure_node_environment_available(
        &self,
        node_id: &str,
        _user_id: &str,
    ) -> TalosResult<()> {
        self.validate_environment_node(node_id).await?;
        self.registry.ensure_environment_available(node_id)
    }

    async fn refresh_node_inventory(
        &self,
        node_id: &str,
        context: agent_protocol::EnvironmentContext,
    ) -> TalosResult<Vec<agent_protocol::AgentDefinitionObservation>> {
        if node_id != LOCAL_COMPUTER_ID {
            return Err(node_unavailable());
        }
        let environment = self.registry.environment(node_id)?;
        let inventory = environment.list_agent_definitions(context).await?.data;
        self.registry
            .refresh_agent_inventory(inventory.iter().map(LocalAgentAvailability::from).collect())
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

    async fn ensure_new_session_eligible(
        &self,
        agent_id: &str,
        _user_id: &str,
        target_node_id: Option<&str>,
    ) -> TalosResult<()> {
        if let Some(node_id) = target_node_id {
            self.validate_environment_node(node_id).await?;
        } else {
            self.validate_local_computer().await?;
        }
        self.registry.ensure_new_session_eligible(agent_id).await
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
    use talos_store::node::SqliteNodeStore;
    use talos_store::session::SqliteSessionStore;

    use super::super::test_support::{harness_factory, TestHarness};
    use super::*;

    fn session_record(id: &str) -> talos_store::session::SessionRecord {
        talos_store::session::SessionRecord {
            session_kind: talos_types::SessionKind::Standard,
            id: id.into(),
            agent_id: "default".into(),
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

    async fn test_stores() -> (Arc<SqliteSessionStore>, Arc<SqliteNodeStore>, i64) {
        let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
        talos_store::migration::run_migrations(
            storage.pool(),
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite"),
        )
        .await
        .unwrap();
        let node_store = Arc::new(SqliteNodeStore::new(&storage));
        let now = chrono::Utc::now().timestamp();
        node_store
            .upsert_local(NodeStatus::Enabled, now)
            .await
            .unwrap();
        let store = Arc::new(SqliteSessionStore::new(storage).await.unwrap());
        store
            .insert_session_record(&session_record("session-local"))
            .await
            .unwrap();
        (store, node_store, now)
    }

    #[tokio::test]
    async fn unavailable_local_execution_fails_explicitly() {
        let (store, node_store, _) = test_stores().await;
        let coordinator =
            Coordinator::new(Arc::new(talos_router::RouterImpl::new()), store, node_store);

        assert!(coordinator
            .ensure_new_session_eligible("default", "user-1", None)
            .await
            .unwrap_err()
            .is_code(ErrorCode::ServiceUnavailable));
        assert!(coordinator
            .node_environment(LOCAL_COMPUTER_ID, "user-1")
            .await
            .err()
            .unwrap()
            .is_code(ErrorCode::ServiceUnavailable));
        assert!(coordinator
            .ensure_node_environment_available(LOCAL_COMPUTER_ID, "user-1")
            .await
            .unwrap_err()
            .is_code(ErrorCode::ServiceUnavailable));
        assert!(coordinator
            .harness("default", "session-local", Some("user-1"))
            .await
            .err()
            .unwrap()
            .is_code(ErrorCode::ServiceUnavailable));
    }

    #[tokio::test]
    async fn local_eligibility_validates_agent_computer_and_session_bindings() {
        let (store, node_store, now) = test_stores().await;
        let local: Arc<dyn AgentHarness> = Arc::new(TestHarness);
        let environment = Arc::new(crate::manager::Manager::new(
            Arc::new(std::sync::RwLock::new(talos_config::Config::default())),
            None,
        ));
        let coordinator = Coordinator::with_local_execution(
            Arc::new(talos_router::RouterImpl::new()),
            store,
            node_store.clone(),
            LocalExecution {
                harness_factory: harness_factory(local.clone()),
                environment: Some(environment),
                agent_inventory: vec![
                    LocalAgentAvailability::eligible("default"),
                    LocalAgentAvailability {
                        agent_id: "disabled".into(),
                        enabled: false,
                        provider_available: true,
                    },
                    LocalAgentAvailability {
                        agent_id: "no-provider".into(),
                        enabled: true,
                        provider_available: false,
                    },
                ],
            },
        )
        .unwrap();

        coordinator
            .ensure_new_session_eligible("default", "user-1", None)
            .await
            .unwrap();
        coordinator
            .ensure_new_session_eligible("default", "user-1", Some(LOCAL_COMPUTER_ID))
            .await
            .unwrap();
        assert!(coordinator
            .ensure_new_session_eligible("disabled", "user-1", Some(LOCAL_COMPUTER_ID))
            .await
            .unwrap_err()
            .is_code(ErrorCode::Conflict));
        assert!(coordinator
            .ensure_new_session_eligible("no-provider", "user-1", None)
            .await
            .unwrap_err()
            .is_code(ErrorCode::ProviderUnavailable));
        assert!(coordinator
            .ensure_new_session_eligible("only-local", "user-1", Some(LOCAL_COMPUTER_ID))
            .await
            .unwrap_err()
            .is_code(ErrorCode::ResourceNotFound));
        assert!(coordinator
            .ensure_new_session_eligible("only-local", "user-1", None)
            .await
            .unwrap_err()
            .is_code(ErrorCode::ResourceNotFound));
        assert!(coordinator
            .ensure_new_session_eligible("default", "user-1", Some("z-laptop"))
            .await
            .unwrap_err()
            .is_code(ErrorCode::ResourceNotFound));
        assert!(coordinator
            .ensure_new_session_eligible("default", "user-1", Some(" "))
            .await
            .unwrap_err()
            .is_code(ErrorCode::InvalidRequest));
        assert!(coordinator
            .node_environment(LOCAL_COMPUTER_ID, "user-1")
            .await
            .is_ok());
        assert!(coordinator
            .node_environment("z-laptop", "user-1")
            .await
            .err()
            .unwrap()
            .is_code(ErrorCode::ResourceNotFound));

        assert!(Arc::ptr_eq(
            &coordinator
                .harness("default", "session-local", Some("user-1"))
                .await
                .unwrap(),
            &local
        ));
        assert!(coordinator
            .harness("other-agent", "session-local", Some("user-1"))
            .await
            .err()
            .unwrap()
            .is_code(ErrorCode::PermissionDenied));
        assert!(coordinator
            .harness("default", "session-local", Some("user-2"))
            .await
            .err()
            .unwrap()
            .is_code(ErrorCode::PermissionDenied));

        node_store
            .upsert_local(NodeStatus::Disabled, now + 1)
            .await
            .unwrap();
        assert!(coordinator
            .ensure_new_session_eligible("default", "user-1", None)
            .await
            .unwrap_err()
            .is_code(ErrorCode::ServiceUnavailable));
        assert!(coordinator
            .ensure_new_session_eligible("default", "user-1", Some(LOCAL_COMPUTER_ID))
            .await
            .unwrap_err()
            .is_code(ErrorCode::ServiceUnavailable));
        assert!(coordinator
            .node_environment(LOCAL_COMPUTER_ID, "user-1")
            .await
            .err()
            .unwrap()
            .is_code(ErrorCode::ServiceUnavailable));
    }
}
