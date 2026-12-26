use crate::{Actor, ServiceResult, TalosService};
use chrono::{DateTime, Utc};
use std::sync::Arc;
use talos_config::ProfileUsageRetentionConfig;
use talos_error::TalosResult;
use talos_store::node::NodeStore;
use talos_types::LOCAL_COMPUTER_ID;

/// Runs bounded retention on the local Computer's Store.
#[derive(Clone)]
pub struct ProfileUsageRetention {
    nodes: Arc<dyn NodeStore>,
    service: Arc<crate::TalosService>,
    config: ProfileUsageRetentionConfig,
}

impl ProfileUsageRetention {
    pub fn new(
        nodes: Arc<dyn NodeStore>,
        service: Arc<crate::TalosService>,
        config: ProfileUsageRetentionConfig,
    ) -> Self {
        Self {
            nodes,
            service,
            config,
        }
    }

    pub async fn run(&self) -> TalosResult<u64> {
        self.run_at(Utc::now()).await
    }

    async fn run_at(&self, now: DateTime<Utc>) -> TalosResult<u64> {
        let retention_ms = i64::from(self.config.retention_days) * 24 * 60 * 60 * 1_000;
        let request = agent_protocol::ProfileRetentionRequest {
            completed_before_ms: now.timestamp_millis().saturating_sub(retention_ms),
            batch_size: u32::try_from(self.config.batch_size).map_err(|_| {
                talos_error::TalosError::internal(
                    "Profile retention batch size exceeds supported range.",
                )
            })?,
            max_batches: u32::try_from(self.config.max_batches).map_err(|_| {
                talos_error::TalosError::internal(
                    "Profile retention batch limit exceeds supported range.",
                )
            })?,
        };
        let Some(node) = self.nodes.get(LOCAL_COMPUTER_ID).await? else {
            return Ok(0);
        };
        Ok(self
            .service
            .retain_local_profile(&node, request)
            .await?
            .unwrap_or(0))
    }
}

impl TalosService {
    /// Reads the authenticated user's Profile usage view.
    pub async fn read_profile(
        &self,
        actor: &Actor,
    ) -> ServiceResult<talos_types::ProfileReadResponse> {
        self.read_computer_profile(actor, talos_types::ProfileReadRequest::default())
            .await
    }

    pub async fn read_computer_profile(
        &self,
        actor: &Actor,
        request: talos_types::ProfileReadRequest,
    ) -> ServiceResult<talos_types::ProfileReadResponse> {
        let node = self
            .connect_selected_computer(
                actor,
                request
                    .node_id
                    .as_deref()
                    .unwrap_or(talos_types::LOCAL_COMPUTER_ID),
            )
            .await?;
        let environment = self.access.local_environment(actor, &node).await?;
        environment
            .read_profile(
                agent_protocol::EnvironmentContext {
                    user_id: actor.user_id.clone(),
                    username: actor.username.clone(),
                    workspace_id: None,
                },
                agent_protocol::ProfileRequest {},
            )
            .await
    }

    /// Run bounded retention on an already running Computer without waking it.
    pub(crate) async fn retain_local_profile(
        &self,
        target: &talos_store::node::NodeRecord,
        request: agent_protocol::ProfileRetentionRequest,
    ) -> ServiceResult<Option<u64>> {
        let node = target.node_id.as_str();
        if node != talos_types::LOCAL_COMPUTER_ID
            || target.mode() != talos_types::NodeMode::Local
            || target.status != talos_types::NodeStatus::Enabled
        {
            return Ok(None);
        }
        let actor = target
            .owner_user_id
            .as_deref()
            .map(Actor::regular)
            .unwrap_or_else(Actor::auth_disabled);
        let environment = self.access.local_environment(&actor, node).await?;
        let result = environment
            .retain_profile(crate::access::environment_context(&actor), request)
            .await?;
        Ok(Some(result.deleted))
    }
}
