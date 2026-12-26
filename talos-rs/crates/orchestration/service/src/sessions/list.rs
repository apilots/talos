use super::SessionService;
use talos_error::TalosResult;
use talos_store::session::SessionQuery;
use talos_types::{SessionConfigOverridePolicy, SessionInfo};

impl SessionService {
    pub(crate) async fn list_sessions(
        &self,
        mut query: SessionQuery,
    ) -> TalosResult<Vec<talos_types::SessionListEntry>> {
        let limit = query.limit.take().unwrap_or(usize::MAX);
        let offset = query.offset.take().unwrap_or_default();
        let after = query.after.take();
        let mut rows = self.session_store.list_hydrated_sessions(&query).await?;
        if let Some(after) = &after {
            rows.retain(|(record, _)| {
                record.last_activity < after.timestamp
                    || (record.last_activity == after.timestamp && record.id > after.session_id)
            });
        }
        rows.sort_unstable_by(|(a, _), (b, _)| {
            b.last_activity
                .cmp(&a.last_activity)
                .then_with(|| a.id.cmp(&b.id))
        });
        let mut sessions = Vec::new();
        for (record, has_active_turn) in rows.into_iter().take(limit.saturating_add(offset)) {
            SessionConfigOverridePolicy::validate_conf(&record.conf)?;
            let info = self.session_info(&record).await?;
            sessions.push(talos_types::SessionListEntry {
                session: info,
                has_active_turn,
            });
        }
        Ok(sessions.into_iter().skip(offset).take(limit).collect())
    }
}

impl crate::TalosService {
    pub async fn local_session_count(&self, actor: &crate::Actor) -> crate::ServiceResult<usize> {
        self.sessions.local_session_count(&actor.user_id).await
    }

    pub async fn count_sessions(
        &self,
        actor: &crate::Actor,
        _request: talos_types::SessionCountRequest,
    ) -> crate::ServiceResult<talos_types::SessionCountResponse> {
        Ok(talos_types::SessionCountResponse {
            count: self.local_session_count(actor).await?,
        })
    }

    pub async fn list_sessions(
        &self,
        actor: &crate::Actor,
        mut request: talos_types::SessionListRequest,
    ) -> crate::ServiceResult<talos_types::SessionListResponse> {
        if let Some(node) = request.node_id.take() {
            request.node_id = Some(self.resolve_computer_metadata_node(actor, &node).await?);
        }
        let mut sessions = Vec::new();
        for mut entry in self.access.list_sessions(actor, request).await? {
            entry.session = self.session_for_client(actor, entry.session).await?;
            sessions.push(entry);
        }
        Ok(talos_types::SessionListResponse { sessions })
    }

    pub async fn get_session(
        &self,
        actor: &crate::Actor,
        session_id: &str,
    ) -> crate::ServiceResult<SessionInfo> {
        self.get_session_with_options(
            actor,
            talos_types::SessionGetRequest {
                passive: false,
                session_id: session_id.to_owned(),
            },
        )
        .await
    }

    pub async fn get_session_with_options(
        &self,
        actor: &crate::Actor,
        request: talos_types::SessionGetRequest,
    ) -> crate::ServiceResult<SessionInfo> {
        let record = self.access.load_session(actor, &request.session_id).await?;
        let info = self.sessions.session_info(&record).await?;
        self.session_for_client(actor, info).await
    }

    pub async fn session_activity(
        &self,
        actor: &crate::Actor,
        params: talos_types::SessionActivityParams,
    ) -> crate::ServiceResult<talos_types::SessionActivityResponse> {
        let session = self
            .access
            .load_session_binding(actor, &params.session_id)
            .await?;
        self.ensure_session_execution_ready(&session).await?;
        let workspace_user_id = self.sessions.workspace_user_id(&session).await?;
        let run = || async {
            let environment = self
                .access
                .local_environment(actor, talos_types::LOCAL_COMPUTER_ID)
                .await?;
            environment
                .session_activity(
                    agent_protocol::EnvironmentContext {
                        user_id: workspace_user_id,
                        username: actor.username.clone(),
                        workspace_id: Some(session.workspace_id.clone()),
                    },
                    talos_types::SessionActivityRequest {
                        session_id: session.id.clone(),
                        provider_kind: session.provider_kind,
                        bound_agent_id: session.bound_agent_id.clone(),
                        action: params.action.clone(),
                    },
                )
                .await
        };
        if params.action == talos_types::SessionActivityAction::NativeHistory {
            let _ownership = self.turns.pin_session(&session.id)?;
            self.turns.run_session_maintenance(&session.id, run).await
        } else {
            run().await
        }
    }

    pub async fn get_session_subagents(
        &self,
        actor: &crate::Actor,
        request: talos_types::SessionSubagentsRequest,
    ) -> crate::ServiceResult<talos_types::SessionSubagentsResponse> {
        let root = self.access.load_session(actor, &request.session_id).await?;
        self.sessions.session_subagents(&root, request).await
    }

    pub async fn get_session_history(
        &self,
        actor: &crate::Actor,
        request: talos_types::SessionHistoryRequest,
    ) -> crate::ServiceResult<talos_agent_api::SessionHistoryResponse> {
        let events = self.history_reader(actor, &request.session_id).await?;
        super::history::SessionHistoryService::new(events.event_service().clone())
            .read_sorted(
                &request.session_id,
                request.cursor.as_deref(),
                request.limit,
                request.sort.unwrap_or_default(),
            )
            .await
    }
}
