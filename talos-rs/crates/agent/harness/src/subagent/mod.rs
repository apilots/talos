use std::time::Duration;

use agent_protocol::{AgentSessionContext, ChildSession};
use std::sync::Arc;
use talos_agent_api::ActiveTurnState;
use talos_error::{TalosError, TalosResult};
use talos_store::SqliteExecutionStore;
use talos_tools::{AgentControl, AgentControlFuture};
use talos_types::SessionTreeIdentity;
use talos_types::{
    AgentCaller, AgentPath, AgentTarget, AgentTreeNode, AgentTreeSnapshot, FollowUpSubagentRequest,
    InterruptSubagentRequest, ListSubagentsRequest, SendMessageResult, SendSubagentMessageRequest,
    SubagentOutcome, SubagentSnapshot, WaitSubagentRequest,
};
use talos_types::{SpawnSubagentRequest, SubagentSpawnResult};
use tokio::sync::broadcast;
use tokio::time::Instant;
mod admission;
mod control;
mod projection;
mod session_page;
pub use session_page::{filtered_page, session_page};
const MAX_AGENT_TREE_NODES: usize = 128;
const MAX_WAIT_DURATION: Duration = Duration::from_secs(60);
const MAX_AGENT_TREE_RESPONSE_BYTES: usize = 32 * 1024;

/// Resolve the live execution and its scoped child resources on each call.
pub trait ChildExecution: Send + Sync {
    fn active(
        &self,
        parent: &AgentSessionContext,
    ) -> TalosResult<(crate::Execution, crate::LocalResourceBinder)>;
}

#[derive(Clone)]
pub struct SubagentService {
    pub store: Arc<SqliteExecutionStore>,
    pub session: AgentSessionContext,
    pub execution: Option<Arc<dyn ChildExecution>>,
}

impl AgentControl for SubagentService {
    fn spawn(&self, request: SpawnSubagentRequest) -> AgentControlFuture<'_, SubagentSpawnResult> {
        Box::pin(self.spawn(request))
    }
    fn send_message(
        &self,
        request: SendSubagentMessageRequest,
    ) -> AgentControlFuture<'_, SendMessageResult> {
        Box::pin(self.send_message(request))
    }
    fn interrupt(
        &self,
        request: InterruptSubagentRequest,
    ) -> AgentControlFuture<'_, SubagentSnapshot> {
        Box::pin(self.interrupt(request))
    }
    fn follow_up(
        &self,
        request: FollowUpSubagentRequest,
    ) -> AgentControlFuture<'_, SubagentSnapshot> {
        Box::pin(self.follow_up(request))
    }
    fn list(&self, request: ListSubagentsRequest) -> AgentControlFuture<'_, AgentTreeSnapshot> {
        Box::pin(self.list(request))
    }
    fn wait(&self, request: WaitSubagentRequest) -> AgentControlFuture<'_, SubagentSnapshot> {
        Box::pin(self.wait(request))
    }
}
/// Authorized location of the caller inside one Session Agent tree.
pub(super) struct AuthorizedCaller {
    pub(super) tree_root_session_id: String,
    pub(super) path: AgentPath,
    parent: Option<talos_types::AgentTurnRef>,
}

impl SubagentService {
    pub(crate) async fn wait(&self, request: WaitSubagentRequest) -> TalosResult<SubagentSnapshot> {
        Self::validate_wait_request(&request)?;
        let caller = self.authorize_caller(&request.caller).await?;
        let child = self.resolve_target(&caller, &request.target).await?;

        let reports = if let Some(attachment) = &self.execution {
            let (execution, _) = attachment.active(&self.session)?;
            let harness = execution
                .core
                .harness(&crate::session_instance_key(&self.session))?;
            harness.pending_reports(&request.caller.turn_ref())
        } else {
            None
        };
        let live_events = self.store.subscribe_terminal_turns();
        let snapshot = self.snapshot(&child).await?;
        let turn_id = Self::outcome_turn_id(&snapshot.outcome).to_string();
        if Self::is_terminal(&snapshot.outcome) || request.timeout_ms == 0 {
            return Ok(snapshot);
        }

        let deadline =
            Instant::now() + Duration::from_millis(request.timeout_ms).min(MAX_WAIT_DURATION);
        let wait = self.wait_for_turn(&child, &turn_id, deadline, live_events);
        let Some(mut pending) = reports else {
            return wait.await;
        };
        // Every waiter sees unread reports. A version change also covers a report
        // accepted by the Provider while this waiter was taking its snapshot.
        if *pending.borrow() > 0 {
            return self.snapshot_exact(&child, &turn_id).await;
        }
        tokio::select! {
            result = wait => result,
            Ok(()) = pending.changed() => self.snapshot_exact(&child, &turn_id).await,
        }
    }

    async fn wait_for_turn(
        &self,
        child: &ChildSession,
        turn_id: &str,
        deadline: Instant,
        mut live_events: broadcast::Receiver<talos_types::AgentTurnRef>,
    ) -> TalosResult<SubagentSnapshot> {
        loop {
            let received = tokio::time::timeout_at(deadline, live_events.recv()).await;
            match received {
                Err(_) => return self.snapshot_exact(child, turn_id).await,
                Ok(Ok(event))
                    if event.session_id == child.subagent.session_id
                        && event.turn_id == turn_id =>
                {
                    let snapshot = self.snapshot_exact(child, turn_id).await?;
                    if Self::is_terminal(&snapshot.outcome) {
                        return Ok(snapshot);
                    }
                }
                Ok(Ok(_)) => {}
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => {
                    let snapshot = self.snapshot_exact(child, turn_id).await?;
                    if Self::is_terminal(&snapshot.outcome) {
                        return Ok(snapshot);
                    }
                    return Err(TalosError::new(
                        talos_error::ErrorCode::Conflict,
                        "subagent event stream lagged; retry wait from durable state".to_string(),
                    ));
                }
                Ok(Err(broadcast::error::RecvError::Closed)) => {
                    return Err(TalosError::internal("subagent event stream closed"));
                }
            }
        }
    }

    pub(crate) async fn list(
        &self,
        request: ListSubagentsRequest,
    ) -> TalosResult<AgentTreeSnapshot> {
        let caller = self.authorize_caller(&request.caller).await?;
        self.list_tree(caller.tree_root_session_id, caller.path)
            .await
    }

    async fn list_tree(
        &self,
        tree_root_session_id: String,
        visible_root: AgentPath,
    ) -> TalosResult<AgentTreeSnapshot> {
        let records = self
            .store
            .child_sessions(
                &self.session,
                &tree_root_session_id,
                None,
                Some(MAX_AGENT_TREE_NODES + 1),
            )
            .await?;
        let mut data = Vec::with_capacity(records.len());
        for (child, _) in records {
            if visible_root.is_ancestor_of(&child.subagent.path) {
                data.push(self.snapshot(&child).await?);
            }
        }
        if data.len() > MAX_AGENT_TREE_NODES {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                format!("agent tree exceeds the {MAX_AGENT_TREE_NODES} node read limit"),
            ));
        }
        let tree = Self::build_agent_tree(data, &visible_root)?;
        let encoded = serde_json::to_vec(&tree).map_err(|error| {
            TalosError::internal_with_source(
                "failed to serialize agent tree snapshot; technical details were withheld.",
                error,
            )
        })?;
        if encoded.len() > MAX_AGENT_TREE_RESPONSE_BYTES {
            return Err(TalosError::new(talos_error::ErrorCode::InvalidRequest, format!(
                "agent tree snapshot exceeds the {MAX_AGENT_TREE_RESPONSE_BYTES} byte response limit"
            )));
        }
        Ok(tree)
    }

    pub(super) async fn authorize_caller(
        &self,
        caller: &AgentCaller,
    ) -> TalosResult<AuthorizedCaller> {
        self.authorize_operation(caller, false).await
    }

    async fn authorize_operation(
        &self,
        caller: &AgentCaller,
        reports_to_parent: bool,
    ) -> TalosResult<AuthorizedCaller> {
        if caller.session_id.trim().is_empty()
            || caller.turn_id.trim().is_empty()
            || caller
                .bound_agent_id
                .as_deref()
                .is_some_and(|id| id.trim().is_empty())
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "a trusted caller session and turn are required".to_string(),
            ));
        }
        if caller.session_id != self.session.session_id
            || caller.provider_kind != self.session.provider_kind
            || caller.bound_agent_id != self.session.bound_agent_id
        {
            return Err(TalosError::authorization_denied());
        }
        let active = self.store.active_turn_state(&caller.session_id).await?;
        if !matches!(active, Some((identity, ActiveTurnState::Running)) if identity.turn_id == caller.turn_id)
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                format!(
                    "turn '{}' is not the active running turn for caller session '{}'",
                    caller.turn_id, caller.session_id
                ),
            ));
        }
        match self.store.tree_identity(&caller.session_id).await? {
            SessionTreeIdentity::Side {
                tree_root_session_id,
                parent,
                generation,
                path,
                ..
            } => {
                if !reports_to_parent
                    || parent.session_id != tree_root_session_id
                    || path.depth() != 1
                {
                    return Err(TalosError::authorization_denied());
                }
                let root = self
                    .store
                    .session_scope(&tree_root_session_id)
                    .await?
                    .ok_or_else(TalosError::authorization_denied)?;
                if self.store.history_generation(&root).await? != Some(generation) {
                    return Err(TalosError::authorization_denied());
                }
                Ok(AuthorizedCaller {
                    tree_root_session_id,
                    path,
                    parent: Some(parent),
                })
            }
            SessionTreeIdentity::Primary => Ok(AuthorizedCaller {
                tree_root_session_id: caller.session_id.clone(),
                path: AgentPath::root(),
                parent: None,
            }),
            SessionTreeIdentity::Subagent {
                tree_root_session_id,
                path,
                parent,
            } => Ok(AuthorizedCaller {
                tree_root_session_id,
                path,
                parent: Some(parent),
            }),
        }
    }

    async fn resolve_target(
        &self,
        caller: &AuthorizedCaller,
        target: &AgentTarget,
    ) -> TalosResult<ChildSession> {
        let path = target.resolve_descendant(&caller.path)?.ok_or_else(|| {
            TalosError::new(
                talos_error::ErrorCode::ResourceNotFound,
                format!("subagent {}", target.as_str()),
            )
        })?;
        let (record, _) = self
            .store
            .child_sessions(
                &self.session,
                &caller.tree_root_session_id,
                Some(&path),
                Some(1),
            )
            .await?
            .pop()
            .ok_or_else(|| {
                TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    format!("subagent {}", target.as_str()),
                )
            })?;
        Ok(record)
    }

    fn validate_wait_request(request: &WaitSubagentRequest) -> TalosResult<()> {
        if Duration::from_millis(request.timeout_ms) > MAX_WAIT_DURATION {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "wait timeout exceeds 60000 milliseconds".to_string(),
            ));
        }
        Ok(())
    }

    fn build_agent_tree(
        mut snapshots: Vec<SubagentSnapshot>,
        visible_root: &AgentPath,
    ) -> TalosResult<AgentTreeSnapshot> {
        snapshots.sort_by(|left, right| {
            left.subagent
                .path
                .depth()
                .cmp(&right.subagent.path.depth())
                .then_with(|| left.subagent.path.cmp(&right.subagent.path))
        });
        let mut pending_children =
            std::collections::BTreeMap::<AgentPath, Vec<AgentTreeNode>>::new();
        let mut root_children = Vec::new();
        for snapshot in snapshots.into_iter().rev() {
            let path = snapshot.subagent.path.clone();
            let mut node = AgentTreeNode {
                snapshot,
                children: pending_children.remove(&path).unwrap_or_default(),
            };
            Self::sort_agent_tree_nodes(&mut node.children);
            match path.parent() {
                Some(parent) if parent == *visible_root => root_children.push(node),
                Some(parent) => pending_children.entry(parent).or_default().push(node),
                None => {
                    return Err(TalosError::internal(
                        "subagent tree unexpectedly contains the root path",
                    ));
                }
            }
        }
        if let Some((missing_parent, _)) = pending_children.into_iter().next() {
            return Err(
                TalosError::internal("Subagent tree is missing parent path.").context(format!(
                    "subagent tree is missing parent path '{missing_parent}'"
                )),
            );
        }
        Self::sort_agent_tree_nodes(&mut root_children);
        Ok(AgentTreeSnapshot {
            children: root_children,
        })
    }

    fn sort_agent_tree_nodes(nodes: &mut [AgentTreeNode]) {
        nodes.sort_by(|left, right| {
            left.snapshot
                .subagent
                .path
                .cmp(&right.snapshot.subagent.path)
        });
        for node in nodes {
            Self::sort_agent_tree_nodes(&mut node.children);
        }
    }

    fn is_terminal(outcome: &SubagentOutcome) -> bool {
        matches!(
            outcome,
            SubagentOutcome::Completed { .. }
                | SubagentOutcome::Failed { .. }
                | SubagentOutcome::Interrupted { .. }
        )
    }

    fn outcome_turn_id(outcome: &SubagentOutcome) -> &str {
        match outcome {
            SubagentOutcome::Running { turn_id }
            | SubagentOutcome::WaitingUserAction { turn_id }
            | SubagentOutcome::Cancelling { turn_id }
            | SubagentOutcome::Completed { turn_id, .. }
            | SubagentOutcome::Failed { turn_id, .. }
            | SubagentOutcome::Interrupted { turn_id } => turn_id,
        }
    }
}

#[cfg(test)]
pub mod tests;
