use super::*;
use crate::turns::QueueResourceBinder;
use agent_protocol::{AutomationCommand, AutomationCommandAction as Action, AutomationReply};
impl AgentExecutionDriver {
    pub(crate) async fn automation_command(
        &self,
        mut context: AgentContext,
        command: AutomationCommand,
    ) -> TalosResult<AutomationReply> {
        let peer = self.require_peer_id()?;
        Self::validate_coordinator_id(&peer)?;
        context.session = self.validate_local_session(context.session, false)?;
        let binder = self.default_binder();
        let bind: QueueResourceBinder = Arc::new(move |session, _| binder(session));
        self.automation(context, &peer, bind, command).await
    }

    pub(crate) async fn automation(
        &self,
        context: AgentContext,
        peer: &str,
        bind: QueueResourceBinder,
        command: AutomationCommand,
    ) -> TalosResult<AutomationReply> {
        let AutomationCommand { owner, action } = command;
        // Sleep takes the exclusive guard while collecting a wake deadline.
        // Watches and snapshots cannot delay it.
        let _mutation = if matches!(action, Action::Execute(_)) {
            Some(self.automation_mutations.read().await)
        } else {
            None
        };
        let id = &context.session.session_id;
        self.authorize_queue(&context.session)?;
        if owner.is_empty() || !matches!(context.tree_identity, SessionTreeIdentity::Primary) {
            return Err(TalosError::authorization_denied());
        }
        let remote = false;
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
                || previous.session.provider_kind != context.session.provider_kind
                || previous.session.bound_agent_id != context.session.bound_agent_id
                || previous.session.workspace.user_id != context.session.workspace.user_id
                || previous.session.workspace.workspace_id != context.session.workspace.workspace_id
            {
                return Err(TalosError::authorization_denied());
            }
        }
        let mut result = None;
        let mut list = None;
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
                self.authorize_queue(&context.session)?;
            }
            Action::List(request) => {
                if request.session_id.as_ref().is_some_and(|key| key != id) {
                    return Err(TalosError::authorization_denied());
                }
                list = Some(policy.store.list(&owner, remote, &request).await?);
            }
            Action::Execute(action) if self.management_targets.is_some() => {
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
                        .execute(self, &context, action, AutomationCaller::User)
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
                    self.automation_binding(context.clone(), peer)?
                } else {
                    self.bind_session(context.clone(), peer)?
                };
                policy
                    .store
                    .register_session(&owner, binding.context(), remote, &binding.peer)
                    .await?;
                policy.select(id);
                result = Some(self.execute_user(&binding, &bind, action).await?);
                self.notify_queue(id);
            }
            Action::Select => policy.select(id),
        }
        let snapshot = policy.snapshot(id).await?;
        let revision = snapshot_revision(&snapshot)?;
        Ok(AutomationReply {
            snapshot,
            result,
            list,
            revision,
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

#[cfg(test)]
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
