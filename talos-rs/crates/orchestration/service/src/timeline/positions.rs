//! Read committed journal positions for an authorized Session.
use super::TimelineEventService;
use agent_protocol::AgentSessionContext;
use std::sync::Arc;
use talos_error::TalosResult;
use talos_store::{
    session::agent_execution::TimelinePosition,
    timeline::{PositionPage, PositionQuery},
    SqliteExecutionStore,
};

impl TimelineEventService {
    pub(super) async fn journal(&self) -> TalosResult<Arc<SqliteExecutionStore>> {
        if let Some(store) = &self.execution_store {
            return Ok(store.clone());
        }
        #[cfg(test)]
        if let Some(store) = &self.test_session_store {
            return Ok(store.test_journal().await.execution.clone());
        }
        Err(talos_error::TalosError::new(
            talos_error::ErrorCode::ServiceUnavailable,
            "Execution history is unavailable.",
        ))
    }

    pub(super) async fn timeline_scope(
        &self,
        id: &str,
    ) -> TalosResult<(Arc<SqliteExecutionStore>, AgentSessionContext, u64)> {
        let scope = self.history_source(id).await?;
        let store = self.journal().await?;
        let generation =
            crate::service::while_running(&self.stopped, store.history_generation(&scope))
                .await?
                .unwrap_or_default();
        #[cfg(test)]
        if self.execution_store.is_none() {
            talos_store::test_fixtures::seed_events(&store, id, generation, &[]).await?;
        }
        Ok((store, scope, generation))
    }
    pub(crate) async fn timeline(
        &self,
        id: &str,
        query: PositionQuery,
    ) -> TalosResult<PositionPage> {
        let (store, scope, generation) = self.timeline_scope(id).await?;
        let page = crate::service::while_running(
            &self.stopped,
            store.timeline_positions(&scope, generation, &query),
        )
        .await?;
        #[cfg(test)]
        if self.execution_store.is_none() {
            self.probe.after_query(Some(&query.filter)).await;
        }
        Ok(page)
    }
    pub(crate) async fn positions(
        &self,
        id: &str,
        query: PositionQuery,
    ) -> TalosResult<Vec<TimelinePosition>> {
        Ok(self.timeline(id, query).await?.positions)
    }
}
