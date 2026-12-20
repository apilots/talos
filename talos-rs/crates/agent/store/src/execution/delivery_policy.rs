//! Durable product-published delivery configuration; absence alone permits local fallback.

use agent_protocol::AgentContext;

use super::*;

impl WorkerExecutionStore {
    /// Block autonomous execution before changing product-owned execution configuration.
    pub async fn invalidate_delivery_policy(&self, session_id: &str) -> TalosResult<()> {
        sqlx::query(
            "INSERT INTO session_delivery_policy(session_id)
             SELECT session_id FROM sessions WHERE session_id = ?
             ON CONFLICT(session_id) DO UPDATE SET generation = NULL, binding_json = NULL, context_json = NULL",
        )
        .bind(session_id)
        .execute(&self.pool)
        .await
        .map_err(database_error)?;
        Ok(())
    }

    /// An explicit invalidation fences automatic execution until a fresh binding is published.
    pub async fn delivery_policy_invalidated(&self, session_id: &str) -> TalosResult<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM session_delivery_policy
                           WHERE session_id = ? AND generation IS NULL)",
        )
        .bind(session_id)
        .fetch_one(&self.pool)
        .await
        .map_err(database_error)
    }

    /// Publish a trusted configuration only for the currently bound execution generation.
    pub async fn publish_delivery_policy(&self, context: &AgentContext) -> TalosResult<()> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        Self::write_delivery_policy(&mut tx, context).await?;
        tx.commit().await.map_err(database_error)
    }

    pub(super) async fn write_delivery_policy(
        tx: &mut Transaction<'_, Sqlite>,
        context: &AgentContext,
    ) -> TalosResult<()> {
        sqlx::query("UPDATE sessions SET generation = generation WHERE session_id = ?")
            .bind(&context.session.session_id)
            .execute(&mut **tx)
            .await
            .map_err(database_error)?;
        // Product contexts carry saved IDs; the Worker owns the persisted Agent definition.
        let row: Option<(String, i64, i64)> = sqlx::query_as(
            "SELECT binding_json, generation, retired FROM sessions WHERE session_id = ?",
        )
        .bind(&context.session.session_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(database_error)?;
        let (binding_json, generation, retired) = row.ok_or_else(|| {
            TalosError::new(
                ErrorCode::SessionNotFound,
                "Worker execution Session does not exist.",
            )
        })?;
        if retired != 0 {
            return Err(TalosError::new(
                ErrorCode::SessionNotFound,
                "Worker Session was permanently deleted.",
            ));
        }
        let binding: AgentSessionContext = decode(&binding_json)?;
        if context.session.session_id != binding.session_id
            || context.session.agent_id != binding.agent_id
            || context.session.workspace != binding.workspace
            || context
                .session
                .definition
                .as_ref()
                .is_some_and(|definition| Some(definition) != binding.definition.as_ref())
        {
            return Err(TalosError::authorization_denied());
        }
        if context
            .history_cursor
            .as_ref()
            .map(|cursor| cursor.history_generation)
            != Some(generation as u64)
        {
            return Err(TalosError::new(
                ErrorCode::EventCursorExpired,
                "Session delivery configuration belongs to a different history generation.",
            ));
        }
        let prepared = WorkerDeliveryPreparedContext {
            history_cursor: None,
            project_id: context.project_id.clone(),
            working_directory: context.working_directory.clone(),
            environment: context.environment.clone(),
            model: None,
            model_selection: context.model_selection.clone(),
            permission_mode: context.permission_mode,
        };
        sqlx::query(
            "INSERT INTO session_delivery_policy(session_id, generation, binding_json, context_json) VALUES (?, ?, ?, ?)
             ON CONFLICT(session_id) DO UPDATE SET generation = excluded.generation,
                 binding_json = excluded.binding_json, context_json = excluded.context_json, origin = 'product'",
        )
        .bind(&context.session.session_id)
        .bind(generation)
        .bind(encode(&binding)?)
        .bind(encode(&prepared)?)
        .execute(&mut **tx)
        .await
        .map_err(database_error)?;
        Ok(())
    }

    /// Preserve only valid policy through a history-only clear; invalidation remains a fence.
    pub(super) async fn carry_delivery_policy_across_clear(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        session_id: &str,
        generation: u64,
    ) -> TalosResult<()> {
        let origin: Option<String> =
            sqlx::query_scalar("SELECT origin FROM session_delivery_policy WHERE session_id = ?")
                .bind(session_id)
                .fetch_optional(&mut **tx)
                .await
                .map_err(database_error)?;
        if origin.as_deref() == Some("product") {
            sqlx::query("UPDATE session_delivery_policy SET generation = generation + 1 WHERE session_id = ? AND generation = ? AND binding_json IS NOT NULL AND context_json IS NOT NULL")
                .bind(session_id).bind(generation as i64).execute(&mut **tx).await.map_err(database_error)?;
        } else {
            let context =
                Self::latest_session_prepared_context_in_tx(tx, session_id, generation).await?;
            match (origin, context) {
                (None, Some(context)) => {
                    sqlx::query("INSERT INTO session_delivery_policy(session_id, generation, binding_json, context_json, origin) SELECT session_id, generation + 1, binding_json, ?, 'localFallback' FROM sessions WHERE session_id = ? AND generation = ?")
                        .bind(encode(&context)?).bind(session_id).bind(generation as i64).execute(&mut **tx).await.map_err(database_error)?;
                }
                (Some(_), context) => {
                    let json = context.as_ref().map(encode).transpose()?;
                    sqlx::query("UPDATE session_delivery_policy SET generation = generation + 1, context_json = COALESCE(?, context_json) WHERE session_id = ? AND generation = ? AND binding_json IS NOT NULL AND context_json IS NOT NULL")
                        .bind(json).bind(session_id).bind(generation as i64).execute(&mut **tx).await.map_err(database_error)?;
                }
                (None, None) => {}
            }
        }
        Ok(())
    }

    /// An invalid or stale publication blocks delivery even when old admissions remain.
    pub async fn published_delivery_policy(
        &self,
        session_id: &str,
        generation: u64,
    ) -> TalosResult<Option<WorkerDeliveryPreparedContext>> {
        #[derive(sqlx::FromRow)]
        struct PublishedPolicyRow {
            generation: Option<i64>,
            policy_binding: Option<String>,
            context_json: Option<String>,
            session_binding: Option<String>,
            origin: String,
        }
        let row: Option<PublishedPolicyRow> = sqlx::query_as(
            "SELECT p.generation, p.binding_json AS policy_binding, p.context_json,
                    s.binding_json AS session_binding, p.origin
             FROM session_delivery_policy p LEFT JOIN sessions s ON s.session_id = p.session_id
             WHERE p.session_id = ?",
        )
        .bind(session_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        match row {
            None => Ok(None),
            Some(PublishedPolicyRow {
                generation: Some(saved_generation),
                policy_binding: Some(saved_binding),
                context_json: Some(json),
                session_binding: Some(binding),
                origin,
            }) if saved_generation == generation as i64
                && decode::<AgentSessionContext>(&saved_binding)?
                    == decode::<AgentSessionContext>(&binding)? =>
            {
                if origin == "localFallback" {
                    if let Some(context) = self
                        .latest_session_prepared_context(session_id, generation)
                        .await?
                    {
                        return Ok(Some(context));
                    }
                }
                decode(&json).map(Some)
            }
            Some(_) => Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Target Session delivery configuration needs to be refreshed.",
            )),
        }
    }
}
