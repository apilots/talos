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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandReplay {
    pub request_id: String,
    pub turn_id: String,
    pub message_id: String,
}
impl SqliteExecutionStore {
    pub fn is_duplicate_admission(error: &TalosError) -> bool {
        std::error::Error::source(error).is_some_and(|cause| cause.is::<DuplicateAdmission>())
    }

    /// Resolve a product command against the original admission in the current generation.
    pub async fn command_replay(
        &self,
        scope: &agent_protocol::AgentSessionContext,
        request: &agent_protocol::AgentCommandIdentity,
    ) -> TalosResult<Option<CommandReplay>> {
        use agent_protocol::AgentExecutionCommand;
        if !super::complete_identity(scope) {
            return Err(TalosError::authorization_denied());
        }
        if request.idempotency_key.is_empty() || request.request_hash.is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Missing command identity.",
            ));
        }
        let _reader = self.session_gate(&scope.session_id)?.read_owned().await;
        let command = request.command;
        let key = encode(&super::ExecutionCommandKey::Product {
            command,
            key: &request.idempotency_key,
        })?;
        let (authorized, original): (bool, Option<String>) = sqlx::query_as(
            "SELECT CASE WHEN s.binding_json IS NOT NULL THEN
                s.retired=0 AND s.kind=?7
                AND json_extract(s.binding_json,'$.session_kind')=?7
                AND json_extract(s.binding_json,'$.workspace.user_id')=?2
                AND json_extract(s.binding_json,'$.provider_kind')=?3
                AND json_extract(s.binding_json,'$.workspace.workspace_id')=?6
                AND json_extract(s.binding_json,'$.bound_agent_id') IS ?4
             WHEN s.session_key IS NOT NULL THEN
                s.retired=0 AND s.kind=?7 AND COALESCE(s.workspace_user_id,s.user_id)=?2 AND s.provider_kind=?3 AND s.workspace_id=?6
                AND (SELECT agent_id FROM agent_session_roots WHERE kind=s.kind
                     AND session_id=COALESCE(s.tree_root_session_id,s.session_key)) IS ?4
             ELSE 1 END, a.request_json
             FROM (SELECT ?1 AS session_key) b LEFT JOIN sessions s USING(session_key)
             LEFT JOIN turn_admissions a ON a.session_id=s.session_key
                AND a.generation=s.generation AND a.input_id=?5",
        )
        .bind(&scope.session_id)
        .bind(&scope.workspace.user_id)
        .bind(scope.provider_kind.as_str())
        .bind(scope.bound_agent_id.as_deref())
        .bind(&key)
        .bind(&scope.workspace.workspace_id)
        .bind(scope.session_kind.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(database_error)?;
        if !authorized {
            return Err(TalosError::authorization_denied());
        }
        let Some(original) = original else {
            let mut conn = self.pool.acquire().await.map_err(database_error)?;
            ensure_current(&mut conn, &scope.session_id, &key).await?;
            return Ok(None);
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
                    && identity.idempotency_key == request.idempotency_key
                    && identity.request_hash == request.request_hash
            })
            .ok_or_else(|| {
                TalosError::new(
            ErrorCode::IdempotencyConflict,
            "Execution command identity was already admitted with different or unverifiable input.",
        )
            })?;
        Ok(Some(CommandReplay {
            request_id: identity.request_id.clone(),
            turn_id: input.turn_id.clone(),
            message_id: input.message_id.clone(),
        }))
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
        use agent_protocol::AgentCommandIdentity;
        use talos_types::{IdempotentCommand, SessionKind};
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
        let request = params.command.clone().unwrap();
        assert_eq!(
            store.command_replay(&session(), &request).await.unwrap(),
            None
        );
        sqlx::query("INSERT INTO sessions(session_key,user_id,workspace_id,provider_kind) VALUES ('unbound','alice','workspace','kernel')")
        .execute(&store.pool).await.unwrap();
        let mut unbound = session();
        unbound.session_id = "unbound".into();
        assert_eq!(
            store.command_replay(&unbound, &request).await.unwrap(),
            None
        );
        unbound.bound_agent_id = Some("owner".into());
        assert!(store
            .command_replay(&unbound, &request)
            .await
            .unwrap_err()
            .is_code(ErrorCode::PermissionDenied));
        sqlx::raw_sql(
            "INSERT INTO agents(agent_id,user_id,conversation_session_id) VALUES ('owner','alice','primary');
             INSERT INTO sessions(session_key,user_id,workspace_id,provider_kind,kind)
             VALUES ('primary','alice','workspace','kernel','primary');",
        )
        .execute(&store.pool)
        .await
        .unwrap();
        unbound.session_id = "primary".into();
        for kind in [SessionKind::Standard, SessionKind::Work] {
            unbound.session_kind = kind;
            assert!(store
                .command_replay(&unbound, &request)
                .await
                .unwrap_err()
                .is_code(ErrorCode::PermissionDenied));
        }
        unbound.session_kind = SessionKind::Primary;
        assert_eq!(
            store.command_replay(&unbound, &request).await.unwrap(),
            None
        );
        unbound.bound_agent_id = Some("another".into());
        assert!(store
            .command_replay(&unbound, &request)
            .await
            .unwrap_err()
            .is_code(ErrorCode::PermissionDenied));
        unbound.bound_agent_id = Some("owner".into());
        unbound.workspace.workspace_id = "another".into();
        assert!(store
            .command_replay(&unbound, &request)
            .await
            .unwrap_err()
            .is_code(ErrorCode::PermissionDenied));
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
            store.command_replay(&session(), &request).await.unwrap(),
            Some(CommandReplay {
                request_id: "request".into(),
                turn_id: "turn".into(),
                message_id: "message".into(),
            })
        );
        for blank in ["", "   "] {
            let mut user = session();
            user.workspace.user_id = blank.into();
            let mut id = session();
            id.session_id = blank.into();
            let mut agent = session();
            agent.bound_agent_id = Some(blank.into());
            let mut missing = agent.clone();
            missing.session_id = "missing".into();
            for invalid in [user, id, agent, missing] {
                assert!(store
                    .command_replay(&invalid, &request)
                    .await
                    .unwrap_err()
                    .is_code(ErrorCode::PermissionDenied));
            }
        }
        for workspace in ["another", "", "   "] {
            let mut foreign = session();
            foreign.workspace.workspace_id = workspace.into();
            assert!(store
                .command_replay(&foreign, &request)
                .await
                .unwrap_err()
                .is_code(ErrorCode::PermissionDenied));
        }
        let mut foreign = session();
        foreign.workspace.user_id = "bob".into();
        assert!(store
            .command_replay(&foreign, &request)
            .await
            .unwrap_err()
            .is_code(ErrorCode::PermissionDenied));
        let mut different = session();
        different.bound_agent_id = Some("another".into());
        assert!(store
            .command_replay(&different, &request)
            .await
            .unwrap_err()
            .is_code(ErrorCode::PermissionDenied));
        let mut different = request.clone();
        different.request_hash = "changed".into();
        assert!(store
            .command_replay(&session(), &different)
            .await
            .unwrap_err()
            .is_code(ErrorCode::IdempotencyConflict));
        let mut different = request.clone();
        different.command = IdempotentCommand::TurnSubmission;
        assert_eq!(
            store.command_replay(&session(), &different).await.unwrap(),
            None
        );
        sqlx::query("UPDATE turn_admissions SET request_json=json_remove(request_json,'$.params.command.request_hash')")
        .execute(&store.pool).await.unwrap();
        assert!(store
            .command_replay(&session(), &request)
            .await
            .unwrap_err()
            .is_code(ErrorCode::IdempotencyConflict));
    }
}
