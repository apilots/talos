//! Retained title execution facts, scoped to the local successful Turn generation.
use super::{history::MESSAGE_FACTS, turn::RecordRange, *};
use agent_protocol::{AgentSessionTitleParams, AgentSessionTitleResult};
use talos_agent_api::{AgentEventPayload, AgentMessageBlockContent, AgentUserContent};

#[derive(serde::Serialize)]
pub struct ExecutionTitleText {
    pub user_message: String,
    pub assistant_response: String,
}

impl SqliteExecutionStore {
    /// Return only the title prompt's existing 400-character prefixes from local facts.
    /// Large Tool bodies and message suffixes never enter the title execution process.
    pub async fn session_title_text(
        &self,
        params: &AgentSessionTitleParams,
    ) -> TalosResult<ExecutionTitleText> {
        let _reader = self
            .session_gate(&params.session.session_id)?
            .read_owned()
            .await;
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let generation = Self::title_generation(&mut tx, params).await?;

        let query = format!("{MESSAGE_FACTS}
            SELECT body_offset,body_bytes FROM facts WHERE has_title_text=1 ORDER BY message_position");
        let ranges: Vec<(i64, i64)> = sqlx::query_as(&query)
            .bind(&params.session.session_id)
            .bind(&params.identity.turn_id)
            .bind(generation as i64)
            .fetch_all(&mut *tx)
            .await
            .map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        let mut input = ExecutionTitleText {
            user_message: String::new(),
            assistant_response: String::new(),
        };
        for (offset, bytes) in ranges {
            let blocks = self
                .title_blocks(&params.session.session_id, generation, offset, bytes)
                .await?;
            for block in blocks {
                let (target, text) = match block.content {
                    AgentMessageBlockContent::AssistantText(value) => {
                        (&mut input.assistant_response, value.text)
                    }
                    AgentMessageBlockContent::UserContent(AgentUserContent::Text { text }) => {
                        (&mut input.user_message, text)
                    }
                    _ => continue,
                };
                target.extend(
                    text.chars()
                        .take(400usize.saturating_sub(target.chars().count())),
                );
            }
            if input.user_message.chars().count() == 400
                && input.assistant_response.chars().count() == 400
            {
                break;
            }
        }
        Ok(input)
    }

    /// A later successful Turn can be the first one eligible for a title.
    pub async fn first_title_input(&self, params: &AgentSessionTitleParams) -> TalosResult<String> {
        let session = &params.session.session_id;
        let _reader = self.session_gate(session)?.read_owned().await;
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let generation = Self::title_generation(&mut tx, params).await?;
        let (offset, bytes): (i64, i64) = sqlx::query_as(
            "SELECT body_offset, body_bytes FROM execution_events
             WHERE session_id=? AND generation=? AND message_role='user' AND has_title_text=1
             ORDER BY event_offset LIMIT 1",
        )
        .bind(session)
        .bind(generation as i64)
        .fetch_one(&mut *tx)
        .await
        .map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok(self
            .title_blocks(session, generation, offset, bytes)
            .await?
            .into_iter()
            .filter_map(|block| match block.content {
                AgentMessageBlockContent::UserContent(AgentUserContent::Text { text }) => {
                    Some(text)
                }
                _ => None,
            })
            .collect::<String>())
    }

    async fn title_blocks(
        &self,
        session: &str,
        generation: u64,
        offset: i64,
        bytes: i64,
    ) -> TalosResult<Vec<talos_agent_api::AgentMessageBlock>> {
        let record = self
            .read_turn_event(session, generation, RecordRange { offset, bytes })
            .await?;
        let AgentEventPayload::MessageCompleted(message) = record.payload else {
            return Err(TalosError::internal(
                "Title index references another record kind.",
            ));
        };
        Ok(message.blocks)
    }

    async fn title_generation(
        tx: &mut Transaction<'_, Sqlite>,
        params: &AgentSessionTitleParams,
    ) -> TalosResult<u64> {
        if params.identity.session_id != params.session.session_id {
            return Err(conflict());
        }
        let (generation, _) = Self::binding(tx, &params.session).await?;
        let completed: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM execution_events e JOIN sessions s ON s.session_key=e.session_id AND s.generation=e.generation WHERE e.session_id=? AND e.turn_id=? AND s.binding_json IS NOT NULL AND s.retired=0 AND e.event_kind='turnCompleted' AND e.settlement_json IS NOT NULL")
            .bind(&params.session.session_id).bind(&params.identity.turn_id).fetch_one(&mut **tx).await.map_err(database_error)?;
        if completed != 1 {
            return Err(conflict());
        }
        Ok(generation)
    }
    pub async fn read_session_title(
        &self,
        params: &AgentSessionTitleParams,
    ) -> TalosResult<Option<AgentSessionTitleResult>> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let generation = Self::title_generation(&mut tx, params).await?;
        let json: Option<String> = sqlx::query_scalar("SELECT result_json FROM session_title_results WHERE session_id=? AND generation=? AND turn_id=?")
            .bind(&params.session.session_id).bind(generation as i64).bind(&params.identity.turn_id).fetch_optional(&mut *tx).await.map_err(database_error)?;
        let result: Option<AgentSessionTitleResult> = json.map(|json| decode(&json)).transpose()?;
        tx.commit().await.map_err(database_error)?;
        if let Some(result) = &result {
            self.record_title_usage(&params.session, result).await?;
        }
        Ok(result)
    }
    pub async fn needs_session_title(&self, params: &AgentSessionTitleParams) -> TalosResult<bool> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let generation = Self::title_generation(&mut tx, params).await?;
        let title: String = sqlx::query_scalar(
            "SELECT COALESCE(
                (SELECT NULLIF(title,'') FROM sessions WHERE session_key=?1 AND generation=?2),
                (SELECT json_extract(result_json,'$.outcome.title') FROM session_title_results
                 WHERE session_id=?1 AND generation=?2 AND json_extract(result_json,'$.outcome.type')='generated'
                 ORDER BY rowid LIMIT 1), '')",
        )
        .bind(&params.session.session_id)
        .bind(generation as i64)
        .fetch_one(&mut *tx)
        .await
        .map_err(database_error)?;
        Ok(title.trim().is_empty() || title.trim() == talos_types::DEFAULT_SESSION_TITLE)
    }
    pub async fn save_session_title(
        &self,
        params: &AgentSessionTitleParams,
        result: &AgentSessionTitleResult,
    ) -> TalosResult<()> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        // Reserve the writer before reading its binding, as for execution append.
        Self::reserve_writer_binding(&mut tx, &params.session).await?;
        let generation = Self::title_generation(&mut tx, params).await?;
        sqlx::query("INSERT INTO session_title_results(session_id,generation,turn_id,result_json) VALUES(?,?,?,?)")
            .bind(&params.session.session_id).bind(generation as i64).bind(&params.identity.turn_id).bind(encode(result)?).execute(&mut *tx).await.map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        self.record_title_usage(&params.session, result).await
    }

    async fn record_title_usage(
        &self,
        session: &AgentSessionContext,
        result: &AgentSessionTitleResult,
    ) -> TalosResult<()> {
        if let Some(call) = &result.model_usage {
            self.record_memory_usage(session, talos_types::ModelUsageKind::Title, call)
                .await?;
        }
        Ok(())
    }
}
