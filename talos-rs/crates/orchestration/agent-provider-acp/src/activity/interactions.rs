use super::*;

pub(super) enum PendingInteraction {
    Remote {
        interaction: Box<crate::interaction::Interaction>,
        _finished: tokio::sync::oneshot::Sender<()>,
    },
    Host(tokio::sync::oneshot::Sender<AgentResult<talos_types::UserActionResponse>>),
}

impl Activity {
    pub(crate) async fn complete_elicitation(&self, id: &str) -> AgentResult<()> {
        let mut state = self.state.lock().await;
        for action in &mut state.snapshot.pending_actions {
            if matches!(&action.params, talos_types::UserActionParams::ExternalUrl(params) if params.elicitation_id == id)
                && matches!(
                    action.state,
                    talos_types::UserActionState::Pending
                        | talos_types::UserActionState::ResponseAccepted
                )
            {
                action.state = talos_types::UserActionState::Resolved;
            }
        }
        self.sink.record(state.snapshot.clone()).await.map(|_| ())
    }

    pub(crate) async fn interact(
        self: &std::sync::Arc<Self>,
        interaction: crate::interaction::Interaction,
    ) -> AgentResult<()> {
        let action_id = uuid::Uuid::new_v4().to_string();
        let action = match interaction.pending(action_id.clone()) {
            Ok(action) => action,
            Err(_) => return interaction.reject(),
        };
        let cancellation = interaction.cancellation();
        let (finished, resolved) = tokio::sync::oneshot::channel();
        let mut state = self.state.lock().await;
        let scope = match &action.params {
            talos_types::UserActionParams::ExternalPermission(params) => &params.scope,
            talos_types::UserActionParams::ExternalForm(params) => &params.scope,
            talos_types::UserActionParams::ExternalUrl(params) => &params.scope,
            _ => unreachable!("ACP external interaction"),
        };
        if let talos_types::ExternalInteractionScope::Session { session_id, .. } = scope {
            if self.root.get().is_some_and(|root| root != session_id)
                && !state
                    .snapshot
                    .children
                    .iter()
                    .any(|child| child.session_id == *session_id)
            {
                return interaction.reject();
            }
        }
        if let talos_types::UserActionParams::ExternalUrl(params) = &action.params {
            if state.snapshot.pending_actions.iter().any(|action| matches!(&action.params, talos_types::UserActionParams::ExternalUrl(existing) if existing.elicitation_id == params.elicitation_id) && matches!(action.state, talos_types::UserActionState::Pending | talos_types::UserActionState::ResponseAccepted)) { return interaction.reject(); }
        }
        state.snapshot.pending_actions.push(action);
        self.sink.record(state.snapshot.clone()).await?;
        state.interactions.insert(
            action_id.clone(),
            PendingInteraction::Remote {
                interaction: Box::new(interaction),
                _finished: finished,
            },
        );
        drop(state);
        let activity = self.clone();
        self.control.tasks().spawn(move |lifetime| async move {
            tokio::select! {
                _ = resolved => return talos_run_control::RunTaskCompletion::Confirmed(Ok::<(), talos_error::TalosError>(())),
                _ = cancellation.cancelled() => {},
                _ = lifetime.requested() => return talos_run_control::RunTaskCompletion::Confirmed(Ok(())),
            }
            if let Err(error) = activity.dismiss(&action_id).await { talos_logging::report_error(&error); }
            talos_run_control::RunTaskCompletion::Confirmed(Ok(()))
        }).map_err(|error| talos_error::TalosError::internal("Could not register external interaction cancellation").context(format!("{error:?}")))?;
        Ok(())
    }

    pub(crate) async fn host_interaction(
        self: std::sync::Arc<Self>,
        scope: talos_types::ExternalInteractionScope,
        mut action: talos_types::PendingUserAction,
    ) -> AgentResult<talos_types::UserActionResponse> {
        let action_id = action.action_id.clone();
        action.external_scope = Some(Box::new(scope));
        let (sender, receiver) = tokio::sync::oneshot::channel();
        {
            let mut state = self.state.lock().await;
            if state.interactions.contains_key(&action_id) {
                return Err(talos_error::TalosError::new(
                    talos_error::ErrorCode::Conflict,
                    "External tool action identity is already pending",
                ));
            }
            state.snapshot.pending_actions.push(action);
            self.sink.record(state.snapshot.clone()).await?;
            state
                .interactions
                .insert(action_id.clone(), PendingInteraction::Host(sender));
        }
        let mut guard = HostInteractionGuard {
            activity: self.clone(),
            action_id: Some(action_id),
        };
        let result = receiver.await.map_err(|_| {
            talos_error::TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "External tool interaction connection is unavailable",
            )
        })?;
        guard.action_id.take();
        result
    }

    pub(crate) async fn permission(
        self: &std::sync::Arc<Self>,
        mut permission: crate::permission::Permission,
    ) -> AgentResult<()> {
        permission.prepare(self).await?;
        self.interact(crate::interaction::Interaction::Permission(permission))
            .await
    }

    async fn dismiss(&self, action_id: &str) -> AgentResult<()> {
        let mut state = self.state.lock().await;
        let Some(pending) = state.interactions.remove(action_id) else {
            return Ok(());
        };
        match pending {
            PendingInteraction::Remote { interaction, .. } => (*interaction).cancel()?,
            PendingInteraction::Host(sender) => {
                let _ = sender.send(Err(crate::cancelled()));
            }
        }
        if let Some(action) = state
            .snapshot
            .pending_actions
            .iter_mut()
            .find(|action| action.action_id == action_id)
        {
            action.state = talos_types::UserActionState::Cancelled;
        }
        self.sink.record(state.snapshot.clone()).await.map(|_| ())
    }

    pub(crate) async fn disconnected(&self) -> AgentResult<()> {
        let mut state = self.state.lock().await;
        state.interactions.clear();
        state.snapshot.connection = AgentSessionConnectionState::Disconnected;
        for action in &mut state.snapshot.pending_actions {
            if matches!(
                action.state,
                talos_types::UserActionState::Pending
                    | talos_types::UserActionState::ResponseAccepted
            ) {
                action.state = talos_types::UserActionState::ExecutionUnknown;
            }
        }
        // Last reported foreground/background facts remain unchanged after transport loss.
        self.sink.record(state.snapshot.clone()).await.map(|_| ())
    }

    pub(crate) async fn respond(
        &self,
        action_id: String,
        response: talos_types::UserActionResponse,
    ) -> AgentResult<()> {
        let mut state = self.state.lock().await;
        let action = state
            .snapshot
            .pending_actions
            .iter()
            .find(|action| {
                action.action_id == action_id
                    && action.state == talos_types::UserActionState::Pending
            })
            .ok_or_else(|| {
                talos_error::TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "The external Agent interaction is no longer pending",
                )
            })?;
        action.params.validate_response(&response)?;
        let pending = state.interactions.remove(&action_id).ok_or_else(|| {
            talos_error::TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "The external Agent interaction connection is unavailable",
            )
        })?;
        let result = match pending {
            PendingInteraction::Remote { interaction, .. } => (*interaction).respond(&response),
            PendingInteraction::Host(sender) => sender
                .send(Ok(response))
                .map(|_| talos_types::UserActionState::Resolved)
                .map_err(|_| {
                    talos_error::TalosError::new(
                        talos_error::ErrorCode::ServiceUnavailable,
                        "The external tool interaction was withdrawn",
                    )
                }),
        };
        let next = match result {
            Ok(next) => next,
            Err(error) => {
                state
                    .snapshot
                    .pending_actions
                    .iter_mut()
                    .find(|action| action.action_id == action_id)
                    .expect("validated pending interaction")
                    .state = talos_types::UserActionState::ExecutionUnknown;
                self.sink.record(state.snapshot.clone()).await?;
                return Err(error);
            }
        };
        state
            .snapshot
            .pending_actions
            .iter_mut()
            .find(|action| action.action_id == action_id)
            .expect("validated pending interaction")
            .state = next;
        self.sink.record(state.snapshot.clone()).await.map(|_| ())
    }
}

struct HostInteractionGuard {
    activity: std::sync::Arc<Activity>,
    action_id: Option<String>,
}
impl Drop for HostInteractionGuard {
    fn drop(&mut self) {
        let Some(action_id) = self.action_id.take() else {
            return;
        };
        let activity = self.activity.clone();
        match self.activity.control.tasks().spawn(move |_| async move {
            if let Err(error) = activity.dismiss(&action_id).await {
                talos_logging::report_error(&error);
            }
            talos_run_control::RunTaskCompletion::Confirmed(())
        }) {
            Ok(task) => drop(task),
            Err(error) => talos_logging::report_error(
                &talos_error::TalosError::internal(
                    "Could not register external tool interaction withdrawal",
                )
                .context(format!("{error:?}")),
            ),
        }
    }
}
