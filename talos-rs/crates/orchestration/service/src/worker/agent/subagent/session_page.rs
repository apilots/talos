//! Keep Session page reads on the active index and terminal facts.
use crate::worker::ingress::WorkerExecution;
use agent_protocol::{AgentSessionContext, ChildPage, ChildSession, NodeAuth};
use talos_agent_api::{ActiveTurnState, AgentEventPayload};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::WorkerExecutionStore;
use talos_types::{
    SessionSubagent, SessionSubagentStatus as Status, SessionSubagentsRequest,
    SessionSubagentsResponse, SubagentRef,
};

impl WorkerExecution {
    pub(crate) async fn import_subagents(
        &self,
        auth: &NodeAuth,
        root: AgentSessionContext,
        children: Vec<ChildSession>,
        register_child: bool,
    ) -> TalosResult<()> {
        self.harness(&root.agent_id)?;
        let (store, account) = self.subagent_store(auth, &root, &children)?;
        store
            .import_subagents(&root, account.as_deref(), children, register_child)
            .await
    }
    pub(crate) async fn discard_subagent(
        &self,
        auth: &NodeAuth,
        root: AgentSessionContext,
        child: SubagentRef,
    ) -> TalosResult<()> {
        self.harness(&root.agent_id)?;
        let (store, account) = self.subagent_store(auth, &root, &[])?;
        store.check_tree_owner(&root, account.as_deref()).await?;
        store.discard_subagent(&root, &child).await
    }
    pub(crate) async fn session_subagents(
        &self,
        auth: &NodeAuth,
        root: AgentSessionContext,
        request: SessionSubagentsRequest,
    ) -> TalosResult<ChildPage> {
        let (store, account) = self.subagent_store(auth, &root, &[])?;
        store.check_tree_owner(&root, account.as_deref()).await?;
        session_page(&store, &root, request).await
    }
}
pub(super) async fn session_page(
    store: &WorkerExecutionStore,
    root: &AgentSessionContext,
    request: SessionSubagentsRequest,
) -> TalosResult<ChildPage> {
    if request.session_id != root.session_id {
        return Err(TalosError::authorization_denied());
    }
    let limit = request.limit.unwrap_or(32).clamp(1, 100);
    let mut records = store
        .child_sessions(root, &root.session_id, None, None)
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
        data.push(SessionSubagent {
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
