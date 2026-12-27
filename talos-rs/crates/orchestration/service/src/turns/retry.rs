use super::{
    retry_idempotency_key, turn_submission_hash, validate_retry_request, validate_user_input,
    TurnRetryParams, TurnService, TurnSubmission,
};
use crate::{Actor, ServiceResult, TalosService};
use agent_protocol::AgentRunIntent;
use talos_error::TalosResult;
use talos_store::session::SessionRecord;
use talos_types::{RetryTurnRequest as SharedRetryTurnRequest, StartTurnResponse};

impl TalosService {
    async fn submit_retry(
        &self,
        actor: &Actor,
        session_id: &str,
        request: TurnRetryParams,
    ) -> ServiceResult<StartTurnResponse> {
        let session = self.access.load_session(actor, session_id).await?;
        if let Some(agent_id) = session.bound_agent_id.as_deref() {
            self.ensure_active_agent_conversation(
                actor,
                agent_id,
                session_id,
                session.provider_kind,
            )
            .await?;
        }
        let (input, before_commit) = self
            .prepare_automation_turn_hook(&session, request.input)
            .await?;
        self.turns
            .submit_retry_with_hook(
                actor,
                session,
                TurnRetryParams { input, ..request },
                before_commit,
            )
            .await
    }

    pub async fn retry_turn(
        &self,
        actor: &Actor,
        request: SharedRetryTurnRequest,
    ) -> ServiceResult<StartTurnResponse> {
        let session_id = request.session_id.clone();
        self.submit_retry(
            actor,
            &session_id,
            TurnRetryParams {
                input: request.input,
                client_message_id: request.client_message_id,
                retry_of_message_id: request.retry_of_message_id,
            },
        )
        .await
    }
}

impl TurnService {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) async fn submit_retry(
        &self,
        actor: &Actor,
        session: SessionRecord,
        request: TurnRetryParams,
    ) -> TalosResult<StartTurnResponse> {
        self.submit_retry_with_hook(actor, session, request, None)
            .await
    }

    pub(crate) async fn submit_retry_with_hook(
        &self,
        _actor: &Actor,
        session: SessionRecord,
        request: TurnRetryParams,
        before_commit: Option<super::TurnBeforeCommit>,
    ) -> TalosResult<StartTurnResponse> {
        validate_retry_request(&request)?;
        validate_user_input(&request.input)?;
        let idempotency_key = retry_idempotency_key(&request);
        let hash = turn_submission_hash(&session.id, &request.input)?;
        let sessions = &self.sessions;
        sessions.ensure_execution_supported(&session.id).await?;
        let prepared = Self::prepare_submission(Some((&idempotency_key, hash)));
        if let Some(response) = self
            .replay_start_turn(&session.binding(), &prepared)
            .await?
        {
            return Ok(response);
        }
        self.submit_turn_with_hook(
            session,
            TurnSubmission {
                input: request.input,
                intent: AgentRunIntent::Retry {
                    retry_of_message_id: request.retry_of_message_id,
                },
                git_placement: None,
                start_patch: None,
            },
            prepared,
            before_commit,
        )
        .await
    }
}
