use super::*;
use agent_protocol::{AgentRunIntent, AgentRunParams};
use talos_agent_api::{AgentTurnRef, AgentUserContent, AgentUserInput};
use talos_store::session::SessionRecord;
use talos_types::swarm::{SwarmListResponse, SwarmStartRequest};
use talos_types::{SessionKind, LOCAL_COMPUTER_ID};

impl crate::TalosService {
    async fn swarm_selection(&self, source: &SessionRecord) -> TalosResult<AgentUserContent> {
        if source.tree_root_session_id.is_some()
            || source.bound_agent_id.is_some()
            || source.session_kind != SessionKind::Standard
            || !self.turns.supports_swarm_input(source.provider_kind)
        {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Swarm is unavailable in this Session.",
            ));
        }
        let context = self
            .sessions
            .build_agent_session_context(&source.binding())
            .await?;
        let env = self
            .sessions
            .local_environment(LOCAL_COMPUTER_ID, &source.user_id)
            .await?;
        let selector =
            crate::workspace::select_system_skill(env.as_ref(), &context, "swarm").await?;
        let path = selector
            .path
            .and_then(|p| p.into_os_string().into_string().ok())
            .filter(|p| !p.is_empty())
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Swarm Skill path unavailable.",
                )
            })?;
        Ok(AgentUserContent::SkillSelection {
            name: "swarm".into(),
            path,
        })
    }

    pub async fn list_swarms(
        &self,
        actor: &crate::Actor,
        session_id: &str,
    ) -> TalosResult<SwarmListResponse> {
        let source = self.access.load_session(actor, session_id).await?;
        let unavailable = || SwarmListResponse {
            tasks: vec![],
            enabled: false,
        };
        if actor.auth_disabled || source.bound_agent_id.is_some() || source.user_id != actor.user_id
        {
            return Ok(unavailable());
        }
        let owner = self.swarm_owner(actor, session_id).await?;
        let Some(store) = &self.sessions.execution_store else {
            return Ok(unavailable());
        };
        // Source access was checked above. An accessible Session may still
        // lack an eligible root or provider; preserve native slash handling.
        let tasks = match store.swarm_tasks(&owner).await {
            Ok(tasks) => tasks,
            Err(error) if error.is_code(ErrorCode::PermissionDenied) => return Ok(unavailable()),
            Err(error) => return Err(error),
        };
        let enabled = self.swarm_selection(&source).await.is_ok();
        Ok(SwarmListResponse { tasks, enabled })
    }

    pub async fn start_swarm(
        &self,
        actor: &crate::Actor,
        request: SwarmStartRequest,
    ) -> TalosResult<TaskSnapshot> {
        let owner = self.swarm_owner(actor, &request.session_id).await?;
        let source = self.access.load_session(actor, &request.session_id).await?;
        let objective = request.objective.trim();
        let plan = talos_swarm::preview(objective)?;
        self.swarm_selection(&source).await?;
        self.sessions.ensure_execution_supported(&source.id).await?;
        self.swarm_store()?
            .start_swarm(&owner, &request.client_request_id, objective, &plan)
            .await
    }

    /// Call after MCP activation and Gateway attachment, then on the host's
    /// reconciliation tick. A wake can launch the shared ACP process.
    pub async fn recover_swarms(&self) -> TalosResult<()> {
        if !self.turns.accepts_swarm_dispatch() {
            return Ok(());
        }
        if let Some(store) = &self.sessions.execution_store {
            for (owner, task) in store.active_swarm_tasks().await? {
                self.wake_swarm(owner, task);
            }
        }
        Ok(())
    }

    pub(super) fn wake_swarm(&self, owner: SwarmOwner, task: String) {
        if !self.turns.accepts_swarm_dispatch() {
            return;
        }
        let key = format!("swarm:{task}");
        let Ok(guard) = self.execution_gate.for_key(&key).try_write_owned() else {
            return;
        };
        let service = self.clone();
        self.turns.delivery.spawn(async move {
            let _guard = guard;
            if let Err(error) = service.dispatch_swarm(&owner, &task).await {
                talos_logging::report_error(&error);
            }
        });
    }

    async fn dispatch_swarm(&self, owner: &SwarmOwner, task: &str) -> TalosResult<()> {
        let store = self.swarm_store()?;
        while let Some(next) = store.next_swarm_dispatch(owner, task).await? {
            // Leave pending reservations for a live host during shutdown.
            if !self.turns.accepts_swarm_dispatch() {
                return Ok(());
            }
            if let Err(error) = self.dispatch_one(store, owner, &next).await {
                // Another process can own the very same admitted reservation.
                if self.turns.accepts_swarm_dispatch()
                    && !crate::turns::admission_conflict(&error)
                    && !error.is_code(ErrorCode::SessionHeld)
                {
                    if let Err(cleanup) = store
                        .fail_swarm_reservation(owner, task, &next.reservation)
                        .await
                    {
                        // A committed admission supersedes the pending reservation.
                        // Preserve the original Turn/cleanup error for the host.
                        if !cleanup.is_code(ErrorCode::Conflict) {
                            talos_logging::report_error(&cleanup);
                        }
                    }
                }
                return Err(error);
            }
        }
        Ok(())
    }

    async fn dispatch_one(
        &self,
        store: &SqliteExecutionStore,
        owner: &SwarmOwner,
        dispatch: &SwarmDispatch,
    ) -> TalosResult<()> {
        let snapshot = &dispatch.task;
        let next = &dispatch.reservation;
        let member = snapshot
            .plan
            .members
            .iter()
            .find(|m| m.member_id == next.member_id)
            .ok_or_else(TalosError::authorization_denied)?;
        let binding = self
            .sessions
            .load_binding(&owner.session_id)
            .await?
            .filter(|s| s.user_id == owner.account_id)
            .ok_or_else(TalosError::authorization_denied)?;
        let source = self.sessions.resolve_settings(binding).await?;
        let skill = self.swarm_selection(&source).await?;
        let source_turn = AgentTurnRef::new(&source.id, &next.assignment_id);
        let mut context = self
            .sessions
            .build_agent_context(&source, source_turn)
            .await?;
        context.working_directory = self.sessions.resolve_working_directory(&source).await?;
        let text = talos_swarm::member_brief(snapshot, member, &dispatch.evidence);
        let input = agent_protocol::completed_agent_user_input(
            &next.assignment_id,
            &format!("swarm-{}", next.assignment_id),
            AgentUserInput {
                content: vec![AgentUserContent::Text { text }, skill],
            },
            chrono::Utc::now().timestamp(),
        )?;
        context.session.session_id = store
            .provision_swarm_member(
                owner,
                &snapshot.task_id,
                &snapshot.revision,
                next,
                source.provider_kind,
            )
            .await?;
        context.history_cursor = Some(Default::default());
        self.turns
            .run_swarm_member(AgentRunParams {
                child_start: None,
                context,
                input,
                session_input: None,
                agent_origin: None,
                subagent_limit: None,
                command: None,
                automation_origin: None,
                intent: AgentRunIntent::Start,
            })
            .await
    }
}
