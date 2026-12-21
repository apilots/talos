use chrono::{DateTime, Utc};
use std::sync::Arc;
use talos_config::ProfileUsageRetentionConfig;
use talos_error::TalosResult;
use talos_store::node::{AgentNodeStore, ListNodesParams, NodeListScope};

/// Routes maintenance to each running Computer; execution and deletion stay local.
#[derive(Clone)]
pub struct ProfileUsageRetention {
    nodes: Arc<dyn AgentNodeStore>,
    service: Arc<crate::TalosService>,
    config: ProfileUsageRetentionConfig,
}

impl ProfileUsageRetention {
    pub fn new(
        nodes: Arc<dyn AgentNodeStore>,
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
        let request = agent_protocol::WorkerProfileRetentionRequest {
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
        let mut deleted = 0;
        let mut failure = None;
        let mut cursor = None;
        loop {
            let page = self
                .nodes
                .list(ListNodesParams {
                    exclude_node_id: None,
                    include_managed_workers: true,
                    scope: NodeListScope::All,
                    query: None,
                    cursor,
                    limit: 100,
                })
                .await?;
            for node in page.data {
                match self
                    .service
                    .retain_worker_profile(
                        node.owner_user_id.as_deref(),
                        &node.node_id,
                        request.clone(),
                    )
                    .await
                {
                    Ok(Some(count)) => deleted += count,
                    Ok(None) => {}
                    Err(error) => {
                        tracing::warn!(node_id=%node.node_id, %error, "Worker Profile retention failed");
                        failure.get_or_insert(error);
                    }
                }
            }
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        failure.map_or(Ok(deleted), Err)
    }
}
