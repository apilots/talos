//! Immutable model-only prefix. Its first log range is published with child admission.
use super::super::{conflict, database_error, SqliteExecutionStore};
use super::RecordRange;
use agent_protocol::{AgentRunParams, ForkContext};
use sqlx::{Sqlite, Transaction};
use talos_agent_api::{AgentMessage, AgentMessageBlockContent, AgentUserContent};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::SessionTreeIdentity;

const MAX_SEED_BYTES: usize = 4 * 1024 * 1024;

pub(super) fn encode_seed(seed: &ForkContext) -> TalosResult<Vec<u8>> {
    let bytes = serde_json::to_vec(seed)
        .map_err(|e| TalosError::internal_with_source("Encode Fork reference.", e))?;
    if bytes.len() > MAX_SEED_BYTES {
        return Err(TalosError::new(
            ErrorCode::ContextWindowExceeded,
            "Inherited history exceeds the Session context limit.",
        ));
    }
    Ok(bytes)
}

impl SqliteExecutionStore {
    pub(in crate::execution) async fn publish_fork_context(
        tx: &mut Transaction<'_, Sqlite>,
        params: &AgentRunParams,
        seed: &ForkContext,
        range: RecordRange,
    ) -> TalosResult<()> {
        let SessionTreeIdentity::Subagent { parent, side, .. } = &params.context.tree_identity
        else {
            return Err(TalosError::authorization_denied());
        };
        let child = &params.context.session;
        if range.offset != 0
            || parent.session_id != seed.source.session_id
            || seed.messages.is_empty()
        {
            return Err(conflict());
        }
        let title = side.as_ref().map(|_| {
            params
                .input
                .blocks
                .iter()
                .find_map(|block| match &block.content {
                    AgentMessageBlockContent::UserContent(AgentUserContent::Text { text })
                        if !text.trim().is_empty() =>
                    {
                        Some(text.trim())
                    }
                    _ => None,
                })
                .unwrap_or(talos_types::DEFAULT_SESSION_TITLE)
                .chars()
                .take(64)
                .collect::<String>()
        });
        let published = sqlx::query(
            "UPDATE sessions SET fork_context=json_object('version',1,'bytes',?),title=COALESCE(?,title)
             WHERE session_key=? AND fork_context IS NULL AND log_end=0 AND EXISTS (
               SELECT 1 FROM sessions p WHERE p.session_key=? AND p.generation=? AND p.retired=0
               AND COALESCE(p.workspace_user_id,p.user_id)=COALESCE(sessions.workspace_user_id,sessions.user_id) AND p.workspace_id=sessions.workspace_id
               AND p.provider_kind=sessions.provider_kind AND (? OR p.active_turn_id=?))")
            .bind(range.bytes).bind(title).bind(&child.session_id).bind(&parent.session_id)
            .bind(seed.generation as i64).bind(side.is_some()).bind(&parent.turn_id)
            .execute(&mut **tx).await.map_err(database_error)?;
        if published.rows_affected() != 1 {
            return Err(conflict());
        }
        Ok(())
    }

    pub async fn fork_messages(&self, id: &str) -> TalosResult<Vec<AgentMessage>> {
        let lease = self.session_gate(id)?.read_owned().await;
        let row: Option<(i64,i64,i64)> = sqlx::query_as(
            "SELECT generation,json_extract(fork_context,'$.version'),json_extract(fork_context,'$.bytes')
             FROM sessions WHERE session_key=? AND retired=0 AND fork_context IS NOT NULL")
            .bind(id).fetch_optional(&self.pool).await.map_err(database_error)?;
        let Some((generation, version, bytes)) = row else {
            return Ok(Vec::new());
        };
        if version != 1 || !(1..=MAX_SEED_BYTES as i64).contains(&bytes) {
            return Err(TalosError::internal("Invalid Fork reference."));
        }
        let id = id.to_owned();
        self.spawn_log_task(move |log| {
            let _lease = lease;
            let mut records = log.read::<ForkContext>(
                &id,
                generation as u64,
                &[RecordRange { offset: 0, bytes }],
            )?;
            Ok(records.pop().ok_or_else(conflict)?.messages)
        })
        .await
        .map_err(|e| TalosError::internal_with_source("Read Fork reference.", e))?
    }
}
