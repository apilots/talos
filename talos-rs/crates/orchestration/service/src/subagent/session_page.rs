//! Product reads use the canonical active index and terminal event only.
//! Rendering a list must not replay the entire transcript of each descendant.
use talos_agent_api::{ActiveTurnState, AgentEventPayload};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::session::{SessionRecord, SessionTreeIdentity};
use talos_types::{
    SessionSubagent, SessionSubagentStatus as Status, SessionSubagentsRequest,
    SessionSubagentsResponse, SubagentRef,
};

use super::SubagentService;

impl SubagentService {
    pub(crate) async fn session_page(
        &self,
        root: &SessionRecord,
        request: SessionSubagentsRequest,
    ) -> TalosResult<SessionSubagentsResponse> {
        let limit = request.limit.unwrap_or(32).clamp(1, 100);
        let mut records = self
            .sessions
            .list_subagent_tree_records(root.id.clone(), None)
            .await?;
        let ids = records
            .iter()
            .map(|record| record.id.clone())
            .collect::<Vec<_>>();
        let active = self.sessions.active_session_ids(&ids).await?;
        // Preserve the store's newest-first order within each section.
        records.sort_by_key(|record| !active.contains(&record.id));
        let offset = match request.cursor {
            None => 0,
            Some(cursor) => {
                records
                    .iter()
                    .position(|record| record.id == cursor)
                    .ok_or_else(|| {
                        TalosError::new(ErrorCode::InvalidRequest, "Invalid subagent cursor.")
                    })?
                    + 1
            }
        };
        let next_cursor =
            (records.len() > offset + limit).then(|| records[offset + limit - 1].id.clone());
        let mut data = Vec::new();
        for record in records.into_iter().skip(offset).take(limit) {
            if record.user_id != root.user_id
                || record.execution_node_id != root.execution_node_id
                || record.workspace_id != root.workspace_id
            {
                return Err(TalosError::authorization_denied());
            }
            let SessionTreeIdentity::Subagent { path, parent, .. } = record.tree_identity else {
                return Err(TalosError::internal("Expected a child session."));
            };
            let turn = if active.contains(&record.id) {
                self.timeline.get_active_turn(&record.id).await?
            } else {
                None
            };
            let (status, at) = if let Some(turn) = turn {
                let status = match turn.state {
                    _ if turn.cancellation_requested => Status::Cancelling,
                    ActiveTurnState::Cancelling => Status::Cancelling,
                    ActiveTurnState::WaitingForInput => Status::WaitingUserAction,
                    ActiveTurnState::Running => Status::Running,
                };
                let started = self.timeline.turn_started_at(&turn.identity).await?;
                (status, started.unwrap_or(turn.updated_at))
            } else if let Some(event) = self.timeline.get_latest_terminal_event(&record.id).await? {
                let Some(event) = event.event.agent_event() else {
                    continue;
                };
                let status = match &event.payload {
                    AgentEventPayload::TurnCompleted(_) => Status::Completed,
                    AgentEventPayload::TurnFailed(failure)
                        if failure.error.code == ErrorCode::Cancelled =>
                    {
                        Status::Interrupted
                    }
                    AgentEventPayload::TurnFailed(_) => Status::Failed,
                    _ => continue,
                };
                (status, event.occurred_at)
            } else {
                // A new session may exist briefly before initial turn admission.
                continue;
            };
            data.push(SessionSubagent {
                subagent: SubagentRef {
                    path,
                    parent,
                    session_id: record.id,
                },
                model_selection: record
                    .conf
                    .model_selection
                    .ok_or_else(|| TalosError::internal("Missing child model selection."))?,
                status,
                status_at: at,
            });
        }
        Ok(SessionSubagentsResponse { data, next_cursor })
    }
}
