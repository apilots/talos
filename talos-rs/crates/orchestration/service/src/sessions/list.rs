use super::SessionService;
use talos_error::{TalosError, TalosResult};
use talos_store::session::SessionQuery;
use talos_types::{SessionConfigOverridePolicy, SessionInfo};

impl SessionService {
    pub(crate) fn parse_session_cursor(
        raw: &str,
    ) -> TalosResult<talos_store::session::SessionPageCursor> {
        let invalid = || {
            TalosError::new(
                talos_error::ErrorCode::InvalidCursor,
                "Invalid Session list cursor.",
            )
        };
        let (timestamp, id) = raw
            .split_once(':')
            .filter(|(_, id)| !id.is_empty())
            .ok_or_else(invalid)?;
        Ok(talos_store::session::SessionPageCursor {
            timestamp: timestamp.parse().map_err(|_| invalid())?,
            session_id: id.to_owned(),
        })
    }

    pub(crate) async fn list_sessions(
        &self,
        query: SessionQuery,
    ) -> TalosResult<Vec<talos_types::SessionListEntry>> {
        let rows = self.session_store.list_hydrated_sessions(&query).await?;
        let mut sessions = Vec::with_capacity(rows.len());
        for (record, has_active_turn) in rows {
            SessionConfigOverridePolicy::validate_conf(&record.conf)?;
            let mut info = self.session_info(&record).await?;
            if info.session_kind == talos_types::SessionKind::Work {
                info.current_directory = None;
                info.model_selection.agent_options = None;
            }
            sessions.push(talos_types::SessionListEntry {
                session: info,
                has_active_turn,
            });
        }
        Ok(sessions)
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
        if request.after.is_some() && request.offset.is_some()
            || request.without_project == Some(true) && request.project_id.is_some()
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Choose either after or offset, and either projectId or withoutProject.",
            ));
        }
        let limit = request.limit.unwrap_or(usize::MAX);
        request.limit = request.limit.map(|size| size.saturating_add(1));
        let mut sessions = self.access.list_sessions(actor, request).await?;
        let more = sessions.len() > limit;
        sessions.truncate(limit);
        let next_cursor = sessions
            .last()
            .filter(|_| more)
            .map(|entry| format!("{}:{}", entry.session.last_activity, entry.session.id));
        let mut entries = Vec::with_capacity(sessions.len());
        for mut entry in sessions {
            entry.session = self.session_for_client(actor, entry.session).await?;
            entries.push(entry);
        }
        Ok(talos_types::SessionListResponse {
            sessions: entries,
            next_cursor,
        })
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
        if session.session_kind == talos_types::SessionKind::Primary
            && params.action == talos_types::SessionActivityAction::NativeHistory
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::PermissionDenied,
                "Native history is unavailable for Primary Sessions.",
            ));
        }
        use talos_types::SessionActivityAction as Action;
        if let Action::Exchange { request_id } = &params.action {
            if session.session_kind != talos_types::SessionKind::Primary {
                return Err(TalosError::authorization_denied());
            }
            return Ok(talos_types::SessionActivityResponse::Exchange {
                items: self.turns.agent_exchange(&session.id, request_id).await?,
            });
        }
        self.ensure_session_execution_ready(&session).await?;
        match &params.action {
            Action::Delegations | Action::CancelDelegation { .. }
                if session.session_kind != talos_types::SessionKind::Primary =>
            {
                return Err(TalosError::authorization_denied())
            }
            Action::Delegations => return self.delegation_activity(actor, &session.id, None).await,
            Action::CancelDelegation { id } => {
                return self.delegation_activity(actor, &session.id, Some(id)).await
            }
            _ => {}
        }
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
                        session_kind: session.session_kind,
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
