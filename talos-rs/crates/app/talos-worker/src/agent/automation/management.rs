use super::*;
use crate::ingress::QueueResourceBinder;
use agent_protocol::{
    WorkerAutomationAction as Action, WorkerAutomationCommand, WorkerAutomationReply,
};
impl WorkerExecution {
    pub(crate) async fn automation(
        &self,
        auth: &NodeAuth,
        context: AgentContext,
        peer: &str,
        bind: QueueResourceBinder,
        command: WorkerAutomationCommand,
    ) -> TalosResult<WorkerAutomationReply> {
        let WorkerAutomationCommand { owner, action } = command;
        // Sleep takes the exclusive guard while collecting a wake deadline.
        // Watches and snapshots cannot delay it.
        let _mutation = if matches!(
            action,
            Action::Execute(_) | Action::Import(_) | Action::Notice(_)
        ) {
            Some(self.automation_mutations.read().await)
        } else {
            None
        };
        let id = &context.session.session_id;
        self.authorize_queue(auth, &context.session)?;
        let account = self.file_owner(auth)?;
        if owner.is_empty()
            || account.as_ref().is_some_and(|user| user != &owner)
            || !matches!(context.tree_identity, SessionTreeIdentity::Primary)
        {
            return Err(TalosError::authorization_denied());
        }
        let remote = account.is_some();
        let policy = self.automation_service()?;
        if policy.execution.is_retired(id).await? {
            return Err(TalosError::new(
                ErrorCode::SessionNotFound,
                "Session retired.",
            ));
        }
        if let Some((saved, previous, registered, _)) = policy.store.binding(id).await? {
            if saved != owner
                || registered != remote
                || previous.session.agent_id != context.session.agent_id
                || previous.session.workspace.user_id != context.session.workspace.user_id
                || previous.session.workspace.workspace_id != context.session.workspace.workspace_id
            {
                return Err(TalosError::authorization_denied());
            }
        }
        let mut result = None;
        let mut list = None;
        let mut notice = None;
        match action {
            Action::Snapshot => {}
            Action::Watch(seen) => {
                // Subscribe before reading. A disconnected subscriber retains no Session state.
                let mut changes = policy.subscribe_changed();
                if snapshot_revision(&policy.snapshot(id).await?)? == seen {
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                        while let Ok(change) = changes.recv().await {
                            if change.session_id == *id {
                                break;
                            }
                        }
                    })
                    .await;
                }
                self.authorize_queue(auth, &context.session)?;
            }
            Action::Notice(turn) => {
                if turn.session_id != *id {
                    return Err(TalosError::authorization_denied());
                }
                policy.settle_pending(&context).await?;
                notice = policy.store.notice(&turn).await?;
            }
            Action::List(request) => {
                if request.session_id.as_ref().is_some_and(|key| key != id) {
                    return Err(TalosError::authorization_denied());
                }
                list = Some(policy.store.list(&owner, remote, &request).await?);
            }
            Action::Import(data) => {
                let _guard = policy.lock(id).await;
                policy
                    .store
                    .import_session(&owner, &context, &data, remote, peer)
                    .await?;
            }
            Action::Execute(action) if self.management_agents.is_some() => {
                if !matches!(
                    &action,
                    AutomationAction::Goal {
                        action: GoalAction::Read {}
                            | GoalAction::Edit { .. }
                            | GoalAction::Pause { .. }
                            | GoalAction::Clear { .. }
                    } | AutomationAction::Loop {
                        action: LoopAction::List {}
                            | LoopAction::Edit { .. }
                            | LoopAction::Stop { .. }
                            | LoopAction::Clear { .. }
                    }
                ) {
                    return Err(TalosError::authorization_denied());
                }
                result = Some(
                    policy
                        .execute(self, auth, &context, action, AutomationCaller::User)
                        .await?,
                );
            }
            Action::Execute(action) => {
                // An in-flight Turn keeps its admitted authority. Once idle,
                // prefer the authenticated settings over an older queue handle.
                let binding = if self
                    .durable_state(&context.session)
                    .await?
                    .active_turn
                    .is_some()
                {
                    self.automation_binding(auth, context.clone(), peer)?
                } else {
                    self.bind_session(auth, context.clone(), peer)?
                };
                policy
                    .store
                    .register_session(&owner, binding.context(), remote, &binding.peer)
                    .await?;
                policy.select(id);
                result = Some(self.execute_user(auth, &binding, &bind, action).await?);
                self.notify_queue(id);
            }
            Action::Select => policy.select(id),
        }
        let snapshot = policy.snapshot(id).await?;
        let revision = snapshot_revision(&snapshot)?;
        Ok(WorkerAutomationReply {
            snapshot,
            result,
            list,
            revision,
            notice,
        })
    }
}

// Opaque comparison token for the current Session only. It is never an
// admission fence: durable definition revisions are checked on commit.
fn snapshot_revision(snapshot: &SessionAutomationSnapshot) -> TalosResult<u64> {
    use std::hash::{DefaultHasher, Hasher};
    let mut hash = DefaultHasher::new();
    hash.write(
        &serde_json::to_vec(snapshot)
            .map_err(|_| TalosError::internal("Invalid automation snapshot."))?,
    );
    Ok(hash.finish())
}

pub(crate) fn next_due_at(snapshot: &SessionAutomationSnapshot) -> Option<i64> {
    let goal = snapshot
        .goal
        .as_ref()
        .filter(|g| g.status == GoalStatus::Active)
        .map(|g| {
            if g.latest_turn_id.is_none() {
                g.created_at
                    .saturating_add(AUTOMATION_INITIAL_DELAY_SECONDS)
            } else {
                chrono::Utc::now().timestamp()
            }
        });
    snapshot
        .loops
        .iter()
        .filter(|task| task.status == LoopStatus::Active)
        .filter_map(|l| l.next_due_at)
        .chain(goal)
        .min()
}
