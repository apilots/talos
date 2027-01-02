use agent_protocol::{AgentEventReducer, AgentRunCheckpoint, MAX_EXECUTION_PAGE_BYTES};
use talos_agent_api::AgentTurnRef;

use super::super::{database_error, decode, SqliteExecutionStore};
use super::{RecordRange, TalosError, TalosResult};

impl SqliteExecutionStore {
    /// Recover a checkpoint from committed Turn records. Import can supply an
    /// initial snapshot for data whose original event log starts after it.
    pub async fn checkpoint(
        &self,
        identity: &AgentTurnRef,
    ) -> TalosResult<Option<AgentRunCheckpoint>> {
        let _reader = self.session_gate(&identity.session_id)?.read_owned().await;
        let generation = self.current_generation(&identity.session_id).await?;
        self.checkpoint_locked(identity, generation).await
    }

    /// Recover a checkpoint for one exact Session generation.
    /// Rejects stale generations so cleared history cannot produce new effects.
    pub async fn checkpoint_for_generation(
        &self,
        identity: &AgentTurnRef,
        generation: u64,
    ) -> TalosResult<Option<AgentRunCheckpoint>> {
        let _reader = self.session_gate(&identity.session_id)?.read_owned().await;
        if self.current_generation(&identity.session_id).await? != generation {
            return Err(TalosError::new(
                talos_error::ErrorCode::EventCursorExpired,
                "Execution checkpoint targets a stale Session generation.",
            ));
        }
        self.checkpoint_locked(identity, generation).await
    }

    async fn checkpoint_locked(
        &self,
        identity: &AgentTurnRef,
        generation: u64,
    ) -> TalosResult<Option<AgentRunCheckpoint>> {
        self.checkpoint_at_locked(identity, generation, None).await
    }

    /// Replay only through the captured sequence while the caller pins the log.
    pub(in crate::execution) async fn checkpoint_at_locked(
        &self,
        identity: &AgentTurnRef,
        generation: u64,
        upper_bound: Option<u64>,
    ) -> TalosResult<Option<AgentRunCheckpoint>> {
        let row: Option<(i64, String, Option<i64>, Option<i64>)> = sqlx::query_as(
            "SELECT last_sequence,metrics_json,anchor_offset,anchor_bytes FROM turn_checkpoints
             WHERE session_id=? AND generation=? AND turn_id=?",
        )
        .bind(&identity.session_id)
        .bind(generation as i64)
        .bind(&identity.turn_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        let Some((last_sequence, metrics, offset, bytes)) = row else {
            return Ok(None);
        };
        let last_sequence = match upper_bound {
            Some(bound) => last_sequence.min(i64::try_from(bound).map_err(|_| missing_record())?),
            None => last_sequence,
        };
        let mut reducer = if let (Some(offset), Some(bytes)) = (offset, bytes) {
            let id = identity.session_id.clone();
            let mut baseline = self
                .spawn_log_task(move |log| {
                    log.read::<AgentRunCheckpoint>(
                        &id,
                        generation,
                        &[RecordRange { offset, bytes }],
                    )
                })
                .await
                .map_err(|error| {
                    TalosError::internal_with_source("Read execution checkpoint baseline.", error)
                })??;
            let baseline = baseline.pop().ok_or_else(missing_record)?;
            if i64::try_from(baseline.last_sequence).map_err(|_| missing_record())? > last_sequence
            {
                return Err(missing_record());
            }
            AgentEventReducer::from_checkpoint(identity.clone(), baseline)?
        } else {
            AgentEventReducer::new(identity.clone())
        };

        while (reducer.next_sequence() as i64) <= last_sequence {
            let ranges: Vec<(i64, i64)> = sqlx::query_as(
                "SELECT body_offset,body_bytes FROM execution_events
                 WHERE session_id=? AND generation=? AND turn_id=? AND sequence BETWEEN ? AND ?
                 ORDER BY sequence LIMIT 128",
            )
            .bind(&identity.session_id)
            .bind(generation as i64)
            .bind(&identity.turn_id)
            .bind(reducer.next_sequence() as i64)
            .bind(last_sequence)
            .fetch_all(&self.pool)
            .await
            .map_err(database_error)?;
            let mut total = 0;
            let ranges: Vec<_> = ranges
                .into_iter()
                .map(|(offset, bytes)| RecordRange { offset, bytes })
                .take_while(|range| {
                    total += range.bytes;
                    total <= MAX_EXECUTION_PAGE_BYTES as i64
                })
                .collect();
            if ranges.is_empty() {
                return Err(missing_record());
            }
            for event in self
                .read_turn_events(&identity.session_id, generation, ranges)
                .await?
            {
                reducer.apply(event)?;
            }
        }
        let mut checkpoint = reducer.checkpoint();
        checkpoint.metrics = decode(&metrics)?;
        Ok(Some(checkpoint))
    }
}

fn missing_record() -> TalosError {
    TalosError::internal("Execution checkpoint has a missing Turn record.")
}
