//! Resolve product commands against original execution admissions.
use super::{database_error, decode, encode, SqliteExecutionStore};
use talos_error::{ErrorCode, TalosError, TalosResult};

pub(super) async fn ensure_current(
    conn: &mut sqlx::SqliteConnection,
    id: &str,
    key: &str,
) -> TalosResult<()> {
    let cleared: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM cleared_session_inputs WHERE input_id=json_array(?,?))",
    )
    .bind(id)
    .bind(key)
    .fetch_one(conn)
    .await
    .map_err(database_error)?;
    if cleared {
        return Err(TalosError::new(
            ErrorCode::IdempotencyConflict,
            "The command belongs to cleared history.",
        ));
    }
    Ok(())
}

#[derive(Debug)]
pub(super) struct DuplicateAdmission;

impl std::fmt::Display for DuplicateAdmission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Execution input already admitted")
    }
}

impl std::error::Error for DuplicateAdmission {}

impl SqliteExecutionStore {
    pub fn is_duplicate_admission(error: &TalosError) -> bool {
        std::error::Error::source(error).is_some_and(|cause| cause.is::<DuplicateAdmission>())
    }

    /// Resolve a product command against the original admission in the current generation.
    pub async fn command_replay(
        &self,
        user: &str,
        request: agent_protocol::CommandReplayRequest,
    ) -> TalosResult<agent_protocol::CommandReplay> {
        use agent_protocol::AgentExecutionCommand;
        use talos_types::IdempotentCommand;

        if user.is_empty() || request.session_id.is_empty() {
            return Err(TalosError::authorization_denied());
        }
        if request.key.is_empty() || request.request_hash.is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Missing command identity.",
            ));
        }
        let _reader = self.session_gate(&request.session_id)?.read_owned().await;
        let command = if request.turn_input {
            IdempotentCommand::TurnInput
        } else {
            IdempotentCommand::TurnSubmission
        };
        let key = encode(&super::ExecutionCommandKey::Product {
            command,
            key: &request.key,
        })?;
        let (authorized, original): (bool, Option<String>) = sqlx::query_as(
            "SELECT CASE WHEN s.binding_json IS NOT NULL THEN
                s.retired=0 AND json_extract(s.binding_json,'$.workspace.user_id')=?2
                AND json_extract(s.binding_json,'$.provider_kind')=?3
                AND COALESCE(json_extract(s.binding_json,'$.bound_agent_id'),'')=COALESCE(?4,'')
             WHEN s.session_key IS NOT NULL THEN
                s.retired=0 AND COALESCE(s.workspace_user_id,s.user_id)=?2 AND s.provider_kind=?3
             ELSE 1 END, a.request_json
             FROM (SELECT ?1 AS session_key) b LEFT JOIN sessions s USING(session_key)
             LEFT JOIN turn_admissions a ON a.session_id=s.session_key
                AND a.generation=s.generation AND a.input_id=?5",
        )
        .bind(&request.session_id)
        .bind(user)
        .bind(request.provider_kind.as_str())
        .bind(request.bound_agent_id.as_deref())
        .bind(&key)
        .fetch_one(&self.pool)
        .await
        .map_err(database_error)?;
        if !authorized {
            return Err(TalosError::authorization_denied());
        }
        let Some(original) = original else {
            let mut conn = self.pool.acquire().await.map_err(database_error)?;
            ensure_current(&mut conn, &request.session_id, &key).await?;
            return Ok(Default::default());
        };
        let original = decode::<AgentExecutionCommand>(&original)?;
        let (identity, input) = match &original {
            AgentExecutionCommand::Run { params } => (&params.command, &params.input),
            AgentExecutionCommand::Input { params } => (&params.command, &params.input),
            AgentExecutionCommand::Compaction { .. } => unreachable!("product command key"),
        };
        let identity = identity
            .as_ref()
            .filter(|identity| {
                identity.command == command
                    && identity.idempotency_key == request.key
                    && identity.request_hash == request.request_hash
            })
            .ok_or_else(|| {
                TalosError::new(
            ErrorCode::IdempotencyConflict,
            "Execution command identity was already admitted with different or unverifiable input.",
        )
            })?;
        Ok(agent_protocol::CommandReplay {
            request_id: identity.request_id.clone(),
            turn_id: input.turn_id.clone(),
            message_id: input.message_id.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::test_fixtures::{checkpoint, command, event, session};
    use agent_protocol::AgentExecutionCommand;
    use talos_agent_api::{AgentEventPayload, AgentTurnStarted};
    #[tokio::test]
    async fn product_replay_resolves_only_the_original_authorized_command() {
        use agent_protocol::{AgentCommandIdentity, CommandReplay, CommandReplayRequest};
        use talos_types::IdempotentCommand;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("execution.sqlite");
        let store = SqliteExecutionStore::open(&path).await.unwrap();
        let mut original = command();
        let AgentExecutionCommand::Input { params } = &mut original else {
            unreachable!();
        };
        params.command = Some(AgentCommandIdentity {
            command: IdempotentCommand::TurnInput,
            idempotency_key: "key".into(),
            request_id: "request".into(),
            request_hash: "hash".into(),
        });
        let request = CommandReplayRequest {
            session_id: "session".into(),
            provider_kind: session().provider_kind,
            bound_agent_id: session().bound_agent_id,
            key: "key".into(),
            request_hash: "hash".into(),
            turn_input: true,
        };
        assert_eq!(
            store
                .command_replay("alice", request.clone())
                .await
                .unwrap(),
            CommandReplay::default()
        );
        store
            .admit(
                &session(),
                &original,
                vec![event(
                    1,
                    AgentEventPayload::TurnStarted(AgentTurnStarted {}),
                )],
                &checkpoint(1),
            )
            .await
            .unwrap();
        store.pool.close().await;
        let store = SqliteExecutionStore::open(&path).await.unwrap();
        assert_eq!(
            store
                .command_replay("alice", request.clone())
                .await
                .unwrap(),
            CommandReplay {
                request_id: "request".into(),
                turn_id: "turn".into(),
                message_id: "message".into(),
            }
        );
        assert!(store
            .command_replay("bob", request.clone())
            .await
            .unwrap_err()
            .is_code(ErrorCode::PermissionDenied));
        let mut different = request.clone();
        different.bound_agent_id = Some("another".into());
        assert!(store
            .command_replay("alice", different)
            .await
            .unwrap_err()
            .is_code(ErrorCode::PermissionDenied));
        let mut different = request.clone();
        different.request_hash = "changed".into();
        assert!(store
            .command_replay("alice", different)
            .await
            .unwrap_err()
            .is_code(ErrorCode::IdempotencyConflict));
        let mut different = request.clone();
        different.turn_input = false;
        assert_eq!(
            store.command_replay("alice", different).await.unwrap(),
            CommandReplay::default()
        );
        sqlx::query("UPDATE turn_admissions SET request_json=json_remove(request_json,'$.params.command.request_hash')")
        .execute(&store.pool).await.unwrap();
        assert!(store
            .command_replay("alice", request)
            .await
            .unwrap_err()
            .is_code(ErrorCode::IdempotencyConflict));
    }
}
