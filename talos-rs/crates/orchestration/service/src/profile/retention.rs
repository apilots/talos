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

    pub(super) async fn run_at(&self, now: DateTime<Utc>) -> TalosResult<u64> {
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
            .retain_worker_profile(&node, request)
            .await?
            .unwrap_or(0))
    }
}
