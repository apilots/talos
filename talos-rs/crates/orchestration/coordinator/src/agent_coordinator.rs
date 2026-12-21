use std::sync::Arc;

use agent_protocol::{
    AgentAdmission, AgentContext, AgentHarness, AgentInputParams, AgentInterruptParams,
    AgentRunExecution, AgentRunParams, AgentSessionContext,
};
use agent_protocol::{NodeHealth, NodeMode, NodeStatus};
use async_trait::async_trait;
use talos_agent_api::AgentInterruptOutcome;
use talos_error::{TalosError, TalosResult};
use talos_router::Router;
use talos_store::node::AgentNodeStore;
use talos_store::session::SessionStore;

use crate::registry::EMBEDDED_NODE_ID;
use crate::{
    AgentCoordinator, AgentRouter, AgentSelectionParams, WorkerHarnessFactory, WorkerRegistry,
};

#[cfg(test)]
const HEARTBEAT_TIMEOUT_SECONDS: i64 = 30;

/// Default Coordinator that routes stable Agent bindings to registered Harnesses.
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

    /// Register one Worker endpoint and its lightweight Agent deployment hints.
    pub async fn register_worker(
        &self,
        node_id: String,
        harness_factory: WorkerHarnessFactory,
        environment: Arc<dyn agent_protocol::WorkerEnvironment>,
        deployments: Vec<agent_protocol::Deployment>,
    ) -> TalosResult<()> {
        self.registry
            .register_worker(node_id, harness_factory, Some(environment), deployments)
            .await
    }

    pub async fn unregister_remote_node(&self, node_id: &str) {
        if node_id != "embedded" {
            self.registry.unregister_node(node_id).await;
        }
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
                TalosError::new(
                    talos_error::ErrorCode::SessionNotFound,
                    "Agent Session is not found",
                )
            })?;
        let namespace = self
            .session_store
            .get_workspace_user_id(session_id)
            .await?
            .unwrap_or_else(|| record.user_id.clone());
        if record.agent_id != agent_id || user_id.is_some_and(|user_id| user_id != namespace) {
            return Err(TalosError::new(
                talos_error::ErrorCode::PermissionDenied,
                "Agent Session binding does not match request",
            ));
        }
        if record.execution_node_id != EMBEDDED_NODE_ID {
            let now = chrono::Utc::now().timestamp();
            let node = self
                .node_store
                .get(&record.execution_node_id)
                .await?
                .ok_or_else(remote_unavailable)?;
            if node.mode != NodeMode::Remote
                || node.status != NodeStatus::Enabled
                || node.owner_user_id.as_deref() != Some(record.user_id.as_str())
                || (node.credential_hash.is_some()
                    && (node.lease_expires_at.is_none_or(|expiry| expiry <= now)
                        || !node_has_recent_heartbeat(&node, now)))
            {
                return Err(remote_unavailable());
            }
        }
        if self.session_store.has_pending_handoffs() {
            let worker = self.registry.environment(&record.execution_node_id).await?;
            self.session_store
                .deliver_handoffs(&record.user_id, &record.execution_node_id, worker.as_ref())
                .await?;
            self.session_store
                .ensure_handoff_available(session_id)
                .await?;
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
        match self.registry.get(&node_id, agent_id).await {
            Ok(harness) => Ok(harness),
            Err(error)
                if node_id != EMBEDDED_NODE_ID
                    && error.is_code(talos_error::ErrorCode::ResourceNotFound) =>
            {
                Err(remote_unavailable())
            }
            Err(error) => Err(error),
        }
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

    async fn validate_environment_node(&self, node_id: &str, user_id: &str) -> TalosResult<()> {
        if node_id.trim().is_empty() {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Node ID cannot be empty",
            ));
        }
        let node = self.node_store.get(node_id).await?.ok_or_else(|| {
            TalosError::new(
                talos_error::ErrorCode::ResourceNotFound,
                "Worker node was not found",
            )
        })?;
        if node_id != EMBEDDED_NODE_ID && node.owner_user_id.as_deref() != Some(user_id) {
            return Err(TalosError::authorization_denied());
        }
        let now = chrono::Utc::now().timestamp();
        if node.status != NodeStatus::Enabled
            || (node_id != EMBEDDED_NODE_ID
                && node.credential_hash.is_some()
                && (node.lease_expires_at.is_none_or(|expiry| expiry <= now)
                    || !node_has_recent_heartbeat(&node, now)))
        {
            return Err(remote_unavailable());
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

fn remote_unavailable() -> TalosError {
    TalosError::new(
        talos_error::ErrorCode::ServiceUnavailable,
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
        user_id: &str,
    ) -> TalosResult<Arc<dyn agent_protocol::WorkerEnvironment>> {
        self.validate_environment_node(node_id, user_id).await?;
        let worker = self.registry.environment(node_id).await?;
        self.session_store
            .deliver_handoffs(user_id, node_id, worker.as_ref())
            .await?;
        Ok(worker)
    }

    async fn refresh_worker_inventory(
        &self,
        node_id: &str,
        context: agent_protocol::WorkerEnvironmentContext,
    ) -> TalosResult<Vec<agent_protocol::AgentDefinitionObservation>> {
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
        user_id: &str,
        preferred_node_id: Option<&str>,
    ) -> TalosResult<String> {
        if let Some(node_id) = preferred_node_id {
            self.validate_environment_node(node_id, user_id).await?;
            return Ok(node_id.to_owned());
        }
        let mut nodes = self.registry.nodes_for_agent(agent_id).await;
        nodes.sort_by_key(|node_id| node_id == EMBEDDED_NODE_ID);
        let now = chrono::Utc::now().timestamp();
        for node_id in nodes {
            let Some(node) = self.node_store.get(&node_id).await? else {
                continue;
            };
            let eligible = match node.mode {
                NodeMode::Embedded => {
                    node.node_id == EMBEDDED_NODE_ID && node.owner_user_id.is_none()
                }
                NodeMode::Remote => {
                    node.owner_user_id.as_deref() == Some(user_id)
                        && (node.credential_hash.is_none()
                            || (node.lease_expires_at.is_some_and(|expires| expires > now)
                                && node_has_recent_heartbeat(&node, now)))
                }
            };
            if eligible && node.status == NodeStatus::Enabled {
                return Ok(node_id);
            }
        }
        Err(TalosError::new(
            talos_error::ErrorCode::ResourceNotFound,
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

fn node_has_recent_heartbeat(node: &talos_store::node::NodeRecord, now: i64) -> bool {
    node.health == NodeHealth::Healthy
        && agent_protocol::heartbeat_is_recent(node.last_heartbeat_at, now)
}

#[cfg(test)]
mod affinity_tests {
    use std::path::Path;

    use talos_storage::SqliteStorage;
    use talos_store::node::{
        CreateNodeParams, DatabaseAgentNodeStore, HeartbeatNodeParams, LeaseCheck,
        RegisterNodeParams,
    };
    use talos_store::session::DatabaseSessionStore;

    use super::*;
    use crate::test_support::{harness_factory, TestHarness};

    #[tokio::test]
    async fn pinned_session_does_not_fall_back_when_its_remote_node_disappears() {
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
        node_store
            .create(CreateNodeParams {
                node_id: "z-laptop".into(),
                owner_user_id: Some("user-1".into()),
                display_name: "Laptop".into(),
                mode: NodeMode::Remote,
                endpoint: Some("https://127.0.0.1:18801".into()),
                credential_hash: Some([1; 32]),
                credential_expires_at: Some(now + 3600),
                now_at: now,
            })
            .await
            .unwrap();
        node_store
            .register(RegisterNodeParams {
                node_type: talos_types::NodeType::Managed,
                system_info: None,
                node_id: "z-laptop".into(),
                expected_credential_hash: [1; 32],
                lease_token_hash: [2; 32],
                lease_expires_at: now + 90,
                now_at: now,
            })
            .await
            .unwrap();
        node_store
            .heartbeat(HeartbeatNodeParams {
                lease: LeaseCheck {
                    node_id: "z-laptop".into(),
                    token_hash: [2; 32],
                    now_at: now,
                },
                health: NodeHealth::Healthy,
            })
            .await
            .unwrap();
        let store = Arc::new(DatabaseSessionStore::new(storage).await.unwrap());
        let record = talos_store::session::SessionRecord {
            session_kind: talos_types::SessionKind::Standard,
            id: "session-1".into(),
            agent_id: "default".into(),
            execution_node_id: "z-laptop".into(),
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
        };
        store.insert_session_record(&record).await.unwrap();

        let coordinator = CoordinatorImpl::new(
            Arc::new(talos_router::RouterImpl::new()),
            store,
            node_store.clone(),
        );
        let embedded: Arc<dyn AgentHarness> = Arc::new(TestHarness);
        let remote: Arc<dyn AgentHarness> = Arc::new(TestHarness);
        coordinator
            .registry
            .register_worker(
                "embedded".into(),
                harness_factory(embedded.clone()),
                None,
                vec![agent_protocol::Deployment {
                    agent_id: "default".into(),
                }],
            )
            .await
            .unwrap();
        coordinator
            .registry
            .register_worker(
                "z-laptop".into(),
                harness_factory(remote.clone()),
                None,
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
            "z-laptop"
        );
        assert_eq!(
            coordinator
                .select_execution_node("default", "user-2", None)
                .await
                .unwrap(),
            "embedded"
        );
        assert!(coordinator
            .select_execution_node("default", "user-2", Some("z-laptop"))
            .await
            .is_err());
        coordinator
            .registry
            .update_deployments(
                "embedded",
                vec![
                    agent_protocol::Deployment {
                        agent_id: "default".into(),
                    },
                    agent_protocol::Deployment {
                        agent_id: "only-embedded".into(),
                    },
                ],
            )
            .await
            .unwrap();
        assert_eq!(
            coordinator
                .select_execution_node("only-embedded", "user-1", Some("z-laptop"))
                .await
                .unwrap(),
            "z-laptop"
        );
        assert!(Arc::ptr_eq(
            &coordinator
                .harness("default", "session-1", Some("user-1"))
                .await
                .unwrap(),
            &remote
        ));
        coordinator
            .registry
            .update_deployments("z-laptop", Vec::new())
            .await
            .unwrap();
        assert_eq!(
            coordinator
                .select_execution_node("default", "user-1", Some("z-laptop"))
                .await
                .unwrap(),
            "z-laptop"
        );
        assert!(Arc::ptr_eq(
            &coordinator
                .harness("default", "session-1", Some("user-1"))
                .await
                .unwrap(),
            &remote
        ));
        node_store
            .heartbeat(HeartbeatNodeParams {
                lease: LeaseCheck {
                    node_id: "z-laptop".into(),
                    token_hash: [2; 32],
                    now_at: now - HEARTBEAT_TIMEOUT_SECONDS - 1,
                },
                health: NodeHealth::Healthy,
            })
            .await
            .unwrap();
        assert_eq!(
            coordinator
                .select_execution_node("default", "user-1", None)
                .await
                .unwrap(),
            "embedded"
        );
        assert!(coordinator
            .harness("default", "session-1", Some("user-1"))
            .await
            .err()
            .unwrap()
            .is_code(talos_error::ErrorCode::ServiceUnavailable));
        node_store
            .heartbeat(HeartbeatNodeParams {
                lease: LeaseCheck {
                    node_id: "z-laptop".into(),
                    token_hash: [2; 32],
                    now_at: chrono::Utc::now().timestamp(),
                },
                health: NodeHealth::Healthy,
            })
            .await
            .unwrap();
        coordinator.unregister_remote_node("z-laptop").await;
        let error = coordinator
            .harness("default", "session-1", Some("user-1"))
            .await
            .err()
            .unwrap();
        assert!(error.is_code(talos_error::ErrorCode::ServiceUnavailable));
    }
}
