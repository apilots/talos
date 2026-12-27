//! Retained background maintenance facts with recoverable local model accounting.

use super::*;
use agent_protocol::{
    DreamMemoryCursor, DreamMemoryFormation, DreamMemoryParams, DreamMemoryResult,
};

impl SqliteExecutionStore {
    async fn check_dream_access(
        tx: &mut Transaction<'_, Sqlite>,
        session_id: &str,
    ) -> TalosResult<()> {
        if Self::is_swarm_private_on(&mut **tx, session_id).await? {
            return Err(TalosError::authorization_denied());
        }
        Ok(())
    }

    pub async fn read_dream_formation(
        &self,
        params: &DreamMemoryParams,
    ) -> TalosResult<DreamMemoryResult> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        Self::check_dream_access(&mut tx, &params.session.session_id).await?;
        let (generation, active) = Self::binding(&mut tx, &params.session).await?;
        let (retired, processed_until): (i64, i64) = sqlx::query_as(
            "SELECT retired,memory_processed_until FROM sessions WHERE session_key=?",
        )
        .bind(&params.session.session_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(database_error)?;
        if retired != 0 {
            return Err(TalosError::new(
                ErrorCode::SessionNotFound,
                "Execution Session was permanently deleted.",
            ));
        }
        if active.is_some() {
            return Err(TalosError::new(
                ErrorCode::ActiveTurnRunning,
                "Dream Memory requires an idle execution Session.",
            ));
        }
        let after = match &params.after_cursor {
            Some(cursor) if cursor.generation != generation => {
                return Err(TalosError::new(
                    ErrorCode::EventCursorExpired,
                    "Dream Memory cursor belongs to a cleared Session generation.",
                ))
            }
            Some(cursor) => {
                if cursor.offset < 0 {
                    return Err(conflict());
                }
                if cursor.offset > 0 {
                    let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM dream_formations WHERE session_id=? AND generation=? AND formation_offset=?")
                        .bind(&params.session.session_id).bind(generation as i64).bind(cursor.offset)
                        .fetch_one(&mut *tx).await.map_err(database_error)?;
                    if exists != 1 {
                        return Err(conflict());
                    }
                }
                cursor.offset
            }
            None => 0,
        };
        let row: Option<(i64,String)> = sqlx::query_as("SELECT formation_offset, formation_json FROM dream_formations WHERE session_id=? AND generation=? AND formation_offset>? ORDER BY formation_offset LIMIT 1")
            .bind(&params.session.session_id).bind(generation as i64).bind(after)
            .fetch_optional(&mut *tx).await.map_err(database_error)?;
        let (offset, formation): (i64, Option<DreamMemoryFormation>) = match row {
            Some((offset, json)) => (offset, Some(decode(&json)?)),
            None => (after, None),
        };
        if let Some(formation) = &formation {
            Self::record_model_usage_in(
                &mut tx,
                &params.session,
                talos_types::ModelUsageKind::Dream,
                &formation.model_usage,
            )
            .await?;
        }
        tx.commit().await.map_err(database_error)?;
        Ok(DreamMemoryResult {
            formation,
            next_cursor: DreamMemoryCursor { generation, offset },
            processed_until_seq: u64::try_from(processed_until)
                .map_err(|error| TalosError::internal_with_source("Read Dream progress.", error))?,
        })
    }

    /// Record observed model usage before applying Memory files or advancing their source cursor.
    pub async fn append_dream_formation(
        &self,
        session: &AgentSessionContext,
        formation: &DreamMemoryFormation,
    ) -> TalosResult<DreamMemoryCursor> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        // Reserve the writer before reading its binding, as for execution append.
        let (generation, active) = Self::reserve_writer_binding(&mut tx, session).await?;
        Self::check_dream_access(&mut tx, &session.session_id).await?;
        if active.is_some() {
            return Err(conflict());
        }
        let offset = sqlx::query(
            "INSERT INTO dream_formations(session_id,generation,formation_json) VALUES(?,?,?)",
        )
        .bind(&session.session_id)
        .bind(generation as i64)
        .bind(encode(formation)?)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?
        .last_insert_rowid();
        tx.commit().await.map_err(database_error)?;
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        // The model observer must not abort formation after its call merely
        // because accounting is unavailable. The durable formation retains the
        // usage; finish and replay retry it before consumption can advance.
        match Self::record_model_usage_in(
            &mut tx,
            session,
            talos_types::ModelUsageKind::Dream,
            &formation.model_usage,
        )
        .await
        {
            Ok(()) => tx.commit().await.map_err(database_error)?,
            Err(_) => tx.rollback().await.map_err(database_error)?,
        }
        Ok(DreamMemoryCursor { generation, offset })
    }

    pub async fn finish_dream_formation(
        &self,
        session: &AgentSessionContext,
        cursor: &DreamMemoryCursor,
        formation: &DreamMemoryFormation,
    ) -> TalosResult<()> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        // Reserve the writer before reading its binding, as for execution append.
        let (generation, active) = Self::reserve_writer_binding(&mut tx, session).await?;
        Self::check_dream_access(&mut tx, &session.session_id).await?;
        if active.is_some() || generation != cursor.generation {
            return Err(conflict());
        }
        let changed = sqlx::query("UPDATE dream_formations SET formation_json=? WHERE session_id=? AND generation=? AND formation_offset=?")
            .bind(encode(formation)?).bind(&session.session_id).bind(generation as i64).bind(cursor.offset)
            .execute(&mut *tx).await.map_err(database_error)?.rows_affected();
        if changed != 1 {
            return Err(conflict());
        }
        // Persist the successful formation before a retryable accounting error
        // can reach the caller, so replay never invokes the model a second time.
        tx.commit().await.map_err(database_error)?;
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        Self::record_model_usage_in(
            &mut tx,
            session,
            talos_types::ModelUsageKind::Dream,
            &formation.model_usage,
        )
        .await?;
        tx.commit().await.map_err(database_error)
    }
}

impl SqliteExecutionStore {
    /// Resolve the durable consumption position and eligibility under the execution binding.
    pub async fn dream_consumption(
        &self,
        session: &AgentSessionContext,
    ) -> TalosResult<(Option<DreamMemoryCursor>, bool)> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        if Self::is_swarm_private_on(&mut *tx, &session.session_id).await? {
            return Ok((None, false));
        }
        let (generation, active) = Self::binding(&mut tx, session).await?;
        if active.is_some() {
            return Err(TalosError::new(
                ErrorCode::ActiveTurnRunning,
                "Dream Memory requires an idle execution Session.",
            ));
        }
        let (retired, child): (bool, bool) = sqlx::query_as(
            "SELECT retired, EXISTS(SELECT 1 FROM child_sessions c WHERE c.session_id=s.session_key)
             FROM sessions s WHERE session_key=?",
        )
        .bind(&session.session_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(database_error)?;
        if retired {
            return Err(TalosError::new(
                ErrorCode::SessionNotFound,
                "Execution Session was permanently deleted.",
            ));
        }
        let row: Option<(i64, i64, i64)> = sqlx::query_as(
            "SELECT generation,formation_offset,covered_until_source_seq FROM dream_cursors WHERE session_id=?"
        ).bind(&session.session_id).fetch_optional(&mut *tx).await.map_err(database_error)?;
        let (cursor, covered) = match row {
            Some((g, offset, covered)) if g == generation as i64 => {
                (Some(DreamMemoryCursor { generation, offset }), covered)
            }
            Some(_) => return Err(conflict()),
            None => (None, 0),
        };
        if child
            || session.session_kind != talos_types::SessionKind::Standard
            || session.provider_kind != talos_types::AgentProviderKind::Kernel
            || session.definition.as_ref().is_some_and(|definition| {
                definition.provider_kind != talos_types::AgentProviderKind::Kernel
            })
        {
            tx.commit().await.map_err(database_error)?;
            return Ok((cursor, false));
        }
        let settings: Option<String> =
            sqlx::query_scalar("SELECT settings FROM sessions WHERE session_key=?")
                .bind(&session.session_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(database_error)?
                .flatten();
        if let Some(settings) = settings {
            let settings = super::catalog::decode_session_settings(&settings)?;
            if settings
                .model_selection
                .and_then(|selection| selection.agent_options)
                .is_some()
            {
                tx.commit().await.map_err(database_error)?;
                return Ok((cursor, false));
            }
        }
        let ready: i64 =
            sqlx::query_scalar("SELECT dream_ready_offset FROM sessions WHERE session_key=?")
                .bind(&session.session_id)
                .fetch_one(&mut *tx)
                .await
                .map_err(database_error)?;
        let retained: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM dream_formations WHERE session_id=? AND generation=? AND formation_offset>?)")
            .bind(&session.session_id).bind(generation as i64).bind(cursor.as_ref().map_or(0, |c| c.offset))
            .fetch_one(&mut *tx).await.map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok((cursor, ready > covered || retained))
    }

    /// Commit consumption only after the caller has settled the corresponding usage.
    pub async fn acknowledge_dream(
        &self,
        session: &AgentSessionContext,
        cursor: &DreamMemoryCursor,
    ) -> TalosResult<()> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let (generation, active) = Self::reserve_writer_binding(&mut tx, session).await?;
        Self::check_dream_access(&mut tx, &session.session_id).await?;
        if active.is_some() || generation != cursor.generation || cursor.offset < 0 {
            return Err(conflict());
        }
        let retired: bool = sqlx::query_scalar("SELECT retired FROM sessions WHERE session_key=?")
            .bind(&session.session_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(database_error)?;
        if retired {
            return Err(TalosError::new(
                ErrorCode::SessionNotFound,
                "Execution Session was permanently deleted.",
            ));
        }
        let current: Option<(i64, i64)> = sqlx::query_as("SELECT formation_offset,covered_until_source_seq FROM dream_cursors WHERE session_id=? AND generation=?")
            .bind(&session.session_id).bind(generation as i64).fetch_optional(&mut *tx).await.map_err(database_error)?;
        let (previous, covered) = current.unwrap_or((0, 0));
        if cursor.offset < previous {
            return Err(conflict());
        }
        let next: Option<(i64, String)> = sqlx::query_as("SELECT formation_offset,formation_json FROM dream_formations WHERE session_id=? AND generation=? AND formation_offset>? ORDER BY formation_offset LIMIT 1")
            .bind(&session.session_id).bind(generation as i64).bind(previous)
            .fetch_optional(&mut *tx).await.map_err(database_error)?;
        let mut covered = covered;
        if cursor.offset != previous {
            let (offset, json) = next.ok_or_else(conflict)?;
            if offset != cursor.offset {
                return Err(conflict());
            }
            let formation: DreamMemoryFormation = decode(&json)?;
            if let Some(seq) = formation.covers_until_seq {
                covered = covered.max(i64::try_from(seq).map_err(|_| conflict())?);
            }
        } else if next.is_none() {
            let processed: i64 = sqlx::query_scalar(
                "SELECT memory_processed_until FROM sessions WHERE session_key=?",
            )
            .bind(&session.session_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(database_error)?;
            covered = covered.max(processed);
        }
        sqlx::query("INSERT INTO dream_cursors(session_id,generation,formation_offset,covered_until_source_seq) VALUES(?,?,?,?) ON CONFLICT(session_id) DO UPDATE SET generation=excluded.generation,formation_offset=excluded.formation_offset,covered_until_source_seq=excluded.covered_until_source_seq")
            .bind(&session.session_id).bind(generation as i64).bind(cursor.offset).bind(covered)
            .execute(&mut *tx).await.map_err(database_error)?;
        tx.commit().await.map_err(database_error)
    }
}

impl SqliteExecutionStore {
    /// Find pending Dream work for a managed owner and its root routing binding.
    pub async fn pending_dream_root(&self, owner: &str) -> TalosResult<Option<String>> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT s.binding_json,s.session_key FROM sessions s
             LEFT JOIN dream_cursors d ON d.session_id=s.session_key AND d.generation=s.generation
             WHERE s.binding_json IS NOT NULL AND s.retired=0 AND s.kind='standard'
               AND NOT EXISTS(SELECT 1 FROM swarm_private_sessions WHERE session_id=s.session_key)
               AND NOT EXISTS(SELECT 1 FROM child_sessions c WHERE c.session_id=s.session_key)
               AND json_extract(s.binding_json,'$.workspace.user_id')=?
               AND (s.dream_ready_offset>COALESCE(d.covered_until_source_seq,0)
                 OR EXISTS(SELECT 1 FROM dream_formations f WHERE f.session_id=s.session_key
                    AND f.generation=s.generation AND f.formation_offset>COALESCE(d.formation_offset,0)))
             ORDER BY s.session_key"
        ).bind(owner).fetch_all(&self.pool).await.map_err(database_error)?;
        for (binding, root) in rows {
            let session = decode::<AgentSessionContext>(&binding)?;
            match self.dream_consumption(&session).await {
                Ok((_, true)) => return Ok(Some(root)),
                Ok((_, false)) => (),
                Err(error) if error.is_code(ErrorCode::ActiveTurnRunning) => {
                    // A live Turn must settle before Dream can sleep.
                    return Err(error);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }
}
