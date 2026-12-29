//! Keep Session page reads on the active index and terminal facts.
use crate::{session_instance_key, Execution};
use agent_protocol::{AgentSessionContext, ChildPage, ChildSession};
use talos_agent_api::{ActiveTurnState, AgentEventPayload};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::{ChildFilter, SqliteExecutionStore};
use talos_types::{
    SessionSubagent, SessionSubagentStatus as Status, SessionSubagentsRequest,
    SessionSubagentsResponse, SubagentRef,
};

impl Execution {
    pub(crate) async fn import_subagents(
        &self,
        root: AgentSessionContext,
        children: Vec<ChildSession>,
        register_child: bool,
    ) -> TalosResult<()> {
        self.core.harness(&session_instance_key(&root))?;
        let store = self.core.subagent_store(&root, &children)?;
        store
            .import_subagents(&root, None, children, register_child)
            .await
    }
    pub(crate) async fn discard_subagent(
        &self,
        root: AgentSessionContext,
        child: SubagentRef,
    ) -> TalosResult<()> {
        self.core.harness(&session_instance_key(&root))?;
        let store = self.core.subagent_store(&root, &[])?;
        store.check_tree_owner(&root, None).await?;
        store.discard_subagent(&root, &child).await
    }
    #[cfg(any(test, feature = "test-support"))]
    pub async fn session_subagents(
        &self,
        root: AgentSessionContext,
        request: SessionSubagentsRequest,
    ) -> TalosResult<ChildPage> {
        let store = self.core.subagent_store(&root, &[])?;
        store.check_tree_owner(&root, None).await?;
        session_page(&store, &root, request).await
    }
}
pub async fn session_page(
    store: &SqliteExecutionStore,
    root: &AgentSessionContext,
    request: SessionSubagentsRequest,
) -> TalosResult<ChildPage> {
    filtered_page(store, root, request, ChildFilter::Delegated).await
}

pub async fn filtered_page(
    store: &SqliteExecutionStore,
    root: &AgentSessionContext,
    request: SessionSubagentsRequest,
    filter: ChildFilter,
) -> TalosResult<ChildPage> {
    if request.session_id != root.session_id {
        return Err(TalosError::authorization_denied());
    }
    let limit = request.limit.unwrap_or(32).clamp(1, 100);
    let mut records = store
        .filtered_children(root, &root.session_id, None, None, filter)
        .await?;
    // Preserve the store's newest-first order within each section.
    records.sort_by_key(|(_, active)| !active);
    let offset = match request.cursor {
        None => 0,
        Some(cursor) => {
            records
                .iter()
                .position(|(record, _)| record.subagent.session_id == cursor)
                .ok_or_else(|| {
                    TalosError::new(ErrorCode::InvalidRequest, "Invalid subagent cursor.")
                })?
                + 1
        }
    };
    let next_cursor = (records.len() > offset + limit)
        .then(|| records[offset + limit - 1].0.subagent.session_id.clone());
    let mut data = Vec::new();
    let mut children = Vec::new();
    for (record, active) in records.into_iter().skip(offset).take(limit) {
        let id = &record.subagent.session_id;
        let turn = if active {
            store.active_turn_state(id).await?
        } else {
            None
        };
        let (status, at) = if let Some((turn, state)) = turn {
            let status = match state {
                ActiveTurnState::Cancelling => Status::Cancelling,
                ActiveTurnState::WaitingForInput => Status::WaitingUserAction,
                ActiveTurnState::Running => Status::Running,
            };
            (status, store.turn_started_at(&turn).await?)
        } else if let Some((_, terminal)) = store.terminal_events(id, None, 1).await?.pop() {
            let status = match terminal.payload {
                AgentEventPayload::TurnCompleted(_) => Status::Completed,
                AgentEventPayload::TurnFailed(failure)
                    if failure.error.code == ErrorCode::Cancelled =>
                {
                    Status::Interrupted
                }
                AgentEventPayload::TurnFailed(_) => Status::Failed,
                _ => continue,
            };
            (status, terminal.occurred_at)
        } else {
            // A new session may exist briefly before initial turn admission.
            continue;
        };
        let side = if matches!(filter, ChildFilter::CurrentSideChats) {
            let context = store.side_context(id, &root.session_id).await?;
            Some(talos_types::SideChatInfo {
                title: context
                    .tree_identity
                    .side()
                    .ok_or_else(TalosError::authorization_denied)?
                    .title
                    .clone(),
                effective_mode: context
                    .permission_mode
                    .ok_or_else(TalosError::authorization_denied)?,
            })
        } else {
            None
        };
        data.push(SessionSubagent {
            side,
            subagent: record.subagent.clone(),
            model_selection: record
                .model_selection
                .clone()
                .ok_or_else(|| TalosError::internal("Missing child model selection."))?,
            status,
            status_at: at,
        });
        children.push(record);
    }
    Ok(ChildPage {
        page: SessionSubagentsResponse { data, next_cursor },
        children,
    })
}
