use super::*;
use agent_protocol::{AutomationCommand, AutomationCommandAction as Action, AutomationReply};

impl SessionAutomationService {
    pub(crate) async fn automation_command(
        &self,
        mut context: AgentContext,
        command: AutomationCommand,
    ) -> TalosResult<AutomationReply> {
        let (peer, management_only) = self.turns.authorize_automation(&mut context)?;
        let AutomationCommand { owner, action } = command;
        // Clear and idle binding refresh take the exclusive guard. Snapshot and
        // watch requests cannot delay those operations.
        let _mutation = if matches!(action, Action::Execute(_)) {
            Some(self.mutations.read().await)
        } else {
            None
        };
        let session_id = context.session.session_id.clone();
        let id = &session_id;
        if owner.is_empty() || !matches!(context.tree_identity, SessionTreeIdentity::Primary) {
            return Err(TalosError::authorization_denied());
        }
        let remote = false;
        if self.execution.is_retired(id).await? {
            return Err(TalosError::new(
                ErrorCode::SessionNotFound,
                "Session retired.",
            ));
        }
        if let Some((saved, previous, registered, _)) = self.store.binding(id).await? {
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
                let mut changes = self.subscribe_changed();
                if snapshot_revision(&self.snapshot(id).await?)? == seen {
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                        while let Ok(change) = changes.recv().await {
                            if change.session_id == *id {
                                break;
                            }
                        }
                    })
                    .await;
                }
                self.turns.authorize_automation(&mut context)?;
            }
            Action::List(request) => {
                if request.session_id.as_ref().is_some_and(|key| key != id) {
                    return Err(TalosError::authorization_denied());
                }
                list = Some(self.store.list(&owner, remote, &request).await?);
            }
            Action::Execute(
                action @ (AutomationAction::Goal {
                    action: GoalAction::Read {},
                }
                | AutomationAction::Loop {
                    action: LoopAction::List {},
                }),
            ) => {
                result = Some(
                    self.execute(&context, action, AutomationCaller::User)
                        .await?,
                );
            }
            Action::Execute(action) if management_only => {
                if !matches!(
                    &action,
                    AutomationAction::Goal {
                        action: GoalAction::Edit { .. }
                            | GoalAction::Pause { .. }
                            | GoalAction::Clear { .. }
                    } | AutomationAction::Loop {
                        action: LoopAction::Edit { .. }
                            | LoopAction::Stop { .. }
                            | LoopAction::Clear { .. }
                    }
                ) {
                    return Err(TalosError::authorization_denied());
                }
                result = Some(
                    self.execute(&context, action, AutomationCaller::User)
                        .await?,
                );
            }
            Action::Execute(action) => {
                let (binding, bind) = self.turns.bind_automation_command(context, &peer).await?;
                self.store
                    .register_session(&owner, binding.context(), remote, &binding.peer)
                    .await?;
                result = Some(self.execute_user(&binding, &bind, action).await?);
                self.turns.automation_changed(id);
            }
        }
        let snapshot = self.snapshot(id).await?;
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
