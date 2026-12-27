use super::*;

impl SessionAutomationService {
    async fn authorize_session(
        &self,
        context: &mut AgentContext,
        owner: &str,
    ) -> TalosResult<(String, bool)> {
        let authority = self.turns.authorize_automation(context)?;
        let id = &context.session.session_id;
        if context.session.session_kind == SessionKind::Work
            || owner.is_empty()
            || !matches!(context.tree_identity, SessionTreeIdentity::Primary)
        {
            return Err(TalosError::authorization_denied());
        }
        if self.execution.is_retired(id).await? {
            return Err(TalosError::new(
                ErrorCode::SessionNotFound,
                "Session retired.",
            ));
        }
        if let Some((saved, previous, _)) = self.store.binding(id).await? {
            if saved != owner
                || previous.session.provider_kind != context.session.provider_kind
                || previous.session.bound_agent_id != context.session.bound_agent_id
                || previous.session.workspace.user_id != context.session.workspace.user_id
                || previous.session.workspace.workspace_id != context.session.workspace.workspace_id
            {
                return Err(TalosError::authorization_denied());
            }
        }
        Ok(authority)
    }

    pub(super) async fn authorized_snapshot(
        &self,
        mut context: AgentContext,
        owner: &str,
    ) -> TalosResult<SessionAutomationSnapshot> {
        self.authorize_session(&mut context, owner).await?;
        self.snapshot(&context.session.session_id).await
    }

    pub(super) async fn authorized_list(
        &self,
        mut context: AgentContext,
        owner: &str,
        request: &AutomationListRequest,
    ) -> TalosResult<AutomationListResponse> {
        self.authorize_session(&mut context, owner).await?;
        if request
            .session_id
            .as_ref()
            .is_some_and(|key| key != &context.session.session_id)
        {
            return Err(TalosError::authorization_denied());
        }
        self.store.list(owner, request).await
    }

    pub(super) async fn execute_action(
        &self,
        mut context: AgentContext,
        owner: &str,
        action: AutomationAction,
    ) -> TalosResult<AutomationControlResult> {
        // Serialize changes with clear and idle binding refresh.
        let _mutation = self.mutations.read().await;
        let (peer, management_only) = self.authorize_session(&mut context, owner).await?;
        let read_only = matches!(
            &action,
            AutomationAction::Goal {
                action: GoalAction::Read {}
            } | AutomationAction::Loop {
                action: LoopAction::List {}
            }
        );
        if management_only
            && !read_only
            && !matches!(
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
            )
        {
            return Err(TalosError::authorization_denied());
        }
        if read_only || management_only {
            return self.execute(&context, action, AutomationCaller::User).await;
        }
        let (binding, bind) = self.turns.bind_automation_command(context, &peer).await?;
        self.store
            .register_session(owner, binding.context(), &binding.peer)
            .await?;
        let result = self.execute_user(&binding, &bind, action).await?;
        self.turns
            .automation_changed(&binding.context().session.session_id);
        Ok(result)
    }
}
