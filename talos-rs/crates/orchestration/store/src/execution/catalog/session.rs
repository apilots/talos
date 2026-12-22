use super::*;
use agent_protocol::{generated_pb_codecs as pb, harness_pb, SessionStatistics};
use agent_protocol::{SessionDisplay, SessionDisplayRequest, SessionSettings};
use talos_types::DEFAULT_SESSION_TITLE;

#[derive(serde::Serialize, serde::Deserialize)]
struct StoredSessionSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model_selection: Option<talos_types::ModelSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    permission_mode: Option<talos_types::UserPermissionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    current_directory: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    environment: Option<talos_types::talos::TalosSessionEnvironment>,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct StoredSessionStatistics {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tokens: Option<talos_types::TokenUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    context: Option<talos_types::ContextUsage>,
    #[serde(default)]
    message_count: u64,
    #[serde(default)]
    created_at: u64,
    #[serde(default)]
    last_activity: u64,
}

fn invalid_session_settings() -> TalosError {
    TalosError::internal("Decode Session settings.")
}

pub(in crate::execution) fn encode_session_settings(
    settings: &SessionSettings,
) -> TalosResult<String> {
    let stored = StoredSessionSettings {
        model_selection: settings
            .model_selection
            .clone()
            .map(|m| harness_pb::decode_model_selection(Some(m)))
            .transpose()?,
        permission_mode: settings
            .permission_mode
            .map(|mode| pb::decode_permission_mode(mode, invalid_session_settings))
            .transpose()?,
        current_directory: settings.current_directory.clone(),
        environment: settings
            .environment
            .clone()
            .map(pb::decode_session_environment)
            .transpose()?,
    };
    encode(&stored)
}

pub(in crate::execution) fn decode_session_settings(raw: &str) -> TalosResult<SessionSettings> {
    let stored: StoredSessionSettings = decode(raw)?;
    Ok(SessionSettings {
        model_selection: stored
            .model_selection
            .map(harness_pb::encode_model_selection),
        permission_mode: stored.permission_mode.map(pb::encode_permission_mode),
        current_directory: stored.current_directory,
        environment: stored
            .environment
            .map(pb::encode_session_environment)
            .transpose()?,
    })
}

pub(in crate::execution) fn encode_initial_statistics(
    stats: &SessionStatistics,
) -> TalosResult<String> {
    let stored = StoredSessionStatistics {
        tokens: stats.tokens.map(pb::decode_token_usage_infallible),
        context: stats.context.map(pb::decode_context_usage_infallible),
        message_count: stats.message_count,
        created_at: stats.created_at,
        last_activity: stats.last_activity,
    };
    encode(&stored)
}

pub(in crate::execution) fn initial_statistics(
    raw: Option<String>,
) -> TalosResult<SessionStatistics> {
    let Some(raw) = raw else {
        return Ok(SessionStatistics::default());
    };
    let stored: StoredSessionStatistics = decode(&raw)?;
    Ok(SessionStatistics {
        tokens: stored.tokens.map(pb::encode_token_usage_infallible),
        context: stored.context.map(pb::encode_context_usage_infallible),
        message_count: stored.message_count,
        created_at: stored.created_at,
        last_activity: stored.last_activity,
    })
}

impl WorkerExecutionStore {
    // Restrict the activity scan to authorized bindings. Only rows in the page
    // need display settings and the more expensive usage calculation.
    pub async fn list_session_displays(
        &self,
        user: &str,
        query: agent_protocol::SessionDisplayQuery,
    ) -> TalosResult<agent_protocol::SessionDisplayPage> {
        let mut keys = query.bindings;
        let ids: Vec<_> = keys
            .iter()
            .map(|key| (key.session_id.as_str(), key.agent_id.as_str(), None))
            .collect();
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let activity = Self::binding_activity(&mut *tx, user, &ids).await?;
        for (key, time) in keys.iter_mut().zip(activity) {
            if time != 0 {
                key.baseline = time;
            }
        }
        keys.retain(|key| {
            query.after_id.is_empty()
                || key.baseline < query.after_activity
                || (key.baseline == query.after_activity && key.session_id > query.after_id)
        });
        keys.sort_unstable_by(|a, b| {
            b.baseline
                .cmp(&a.baseline)
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
        let mut rows = Vec::new();
        for key in keys.into_iter().take(query.limit as usize) {
            let display = Self::display_in(
                &mut tx,
                user,
                agent_protocol::SessionDisplayRequest {
                    session_id: key.session_id.clone(),
                    agent_id: key.agent_id,
                    ..Default::default()
                },
            )
            .await?;
            rows.push(agent_protocol::SessionDisplayRow {
                session_id: key.session_id,
                display: Some(display),
            });
        }
        tx.commit().await.map_err(database_error)?;
        Ok(agent_protocol::SessionDisplayPage { rows })
    }

    pub async fn session_display(
        &self,
        user: &str,
        request: SessionDisplayRequest,
    ) -> TalosResult<SessionDisplay> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let display = Self::display_in(&mut tx, user, request).await?;
        tx.commit().await.map_err(database_error)?;
        Ok(display)
    }

    pub async fn patch_binding(
        &self,
        context: &agent_protocol::AgentContext,
        owner: Option<&str>,
        peer: &str,
        request: SessionDisplayRequest,
    ) -> TalosResult<bool> {
        let session = &context.session;
        let user = &session.workspace.user_id;
        if request.session_id != session.session_id
            || request.agent_id != session.agent_id
            || request.expected_settings.is_none()
        {
            return Err(TalosError::authorization_denied());
        }
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let display = Self::display_in(&mut tx, user, request).await?;
        if matches!(
            context.tree_identity,
            talos_types::SessionTreeIdentity::Primary
        ) && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE session_key=?1 AND binding_json IS NOT NULL)
                 OR EXISTS(SELECT 1 FROM automation_sessions WHERE session_id=?1)",
        )
        .bind(&session.session_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(database_error)?
        {
            WorkerAutomationStore::register_in(
                &mut tx,
                owner.unwrap_or(user),
                context,
                owner.is_some(),
                peer,
            )
            .await?;
        }
        tx.commit().await.map_err(database_error)?;
        Ok(display.pinned)
    }

    async fn display_in(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        user: &str,
        request: SessionDisplayRequest,
    ) -> TalosResult<SessionDisplay> {
        let SessionDisplayRequest {
            session_id,
            agent_id,
            generation,
            initial_title,

            pinned,
            settings,
            expected_settings,
            initial_statistics,
        } = request;
        if user.is_empty() || session_id.is_empty() || agent_id.is_empty() {
            return Err(TalosError::authorization_denied());
        }
        if expected_settings.is_some() && settings.is_none() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Missing Session settings.",
            ));
        }
        let initial_settings = if expected_settings.is_none() {
            settings.as_ref().map(encode_session_settings).transpose()?
        } else {
            None
        };
        let encoded_initial_statistics = initial_statistics
            .as_ref()
            .map(encode_initial_statistics)
            .transpose()?;
        let writes_display = !initial_title.is_empty()
            || pinned.is_some()
            || initial_settings.is_some()
            || expected_settings.is_some();
        if writes_display {
            // Reserve the writer before the generation read. A deferred read
            // snapshot cannot upgrade while a concurrent initializer commits.
            sqlx::query("UPDATE sessions SET generation=generation WHERE session_key=? AND COALESCE(workspace_user_id,user_id)=? AND agent_id=?")
                .bind(&session_id).bind(user).bind(&agent_id)
                .execute(&mut **tx).await.map_err(database_error)?;
        }
        // A missing generation reads the Worker's current history in this transaction.
        let current: Option<i64> = sqlx::query_scalar(
            "SELECT generation FROM sessions WHERE session_key=? AND binding_json IS NOT NULL",
        )
        .bind(&session_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(database_error)?;
        let generation = generation
            .map(i64::try_from)
            .transpose()
            .map_err(|_| TalosError::new(ErrorCode::InvalidRequest, "Invalid Session generation."))?
            .unwrap_or_else(|| current.unwrap_or_default());
        if writes_display {
            sqlx::query(
                "INSERT INTO sessions(session_key,user_id,agent_id,generation,title,pinned,settings,initial_statistics,registered)
                VALUES(?1,?2,?3,?4,COALESCE(NULLIF(?5,''),''),COALESCE(?6,0),?7,?8,0)
                ON CONFLICT(session_key) DO UPDATE SET pinned=COALESCE(?6,sessions.pinned),
                    initial_statistics=COALESCE(sessions.initial_statistics,excluded.initial_statistics),
                    title=COALESCE(NULLIF(sessions.title,''),NULLIF(excluded.title,''),''),
                    settings=COALESCE(sessions.settings,excluded.settings)
                WHERE COALESCE(sessions.workspace_user_id,sessions.user_id)=?2 AND sessions.agent_id=?3",
            )
            .bind(&session_id)
            .bind(user)
            .bind(&agent_id)
            .bind(generation)
            .bind(initial_title)
            .bind(pinned)
            .bind(initial_settings)
            .bind(encoded_initial_statistics)
            .execute(&mut **tx)
            .await
            .map_err(database_error)?;
        }
        let result: Option<(String, bool, Option<String>, bool)> = sqlx::query_as(
            "SELECT COALESCE(
                CASE WHEN s.generation=?4 THEN NULLIF(s.title,'') END,
                CASE WHEN s.binding_json IS NOT NULL THEN (
                    SELECT json_extract(t.result_json,'$.outcome.title') FROM session_title_results t
                    WHERE t.session_id=s.session_key AND t.generation=s.generation
                      AND json_extract(t.result_json,'$.outcome.type')='generated' ORDER BY t.rowid LIMIT 1
                ) END,
                ?5),
                COALESCE(s.pinned,0), s.settings, s.active_turn_id IS NOT NULL
             FROM (SELECT ?1 AS session_key) b
             LEFT JOIN sessions s USING(session_key)
             WHERE s.session_key IS NULL
                OR (s.binding_json IS NOT NULL AND s.retired=0 AND s.generation=?4
                    AND json_extract(s.binding_json,'$.workspace.user_id')=?2
                    AND json_extract(s.binding_json,'$.agent_id')=?3)
                OR (s.binding_json IS NULL AND s.retired=0
                    AND COALESCE(s.workspace_user_id,s.user_id)=?2
                    AND s.agent_id=?3 AND s.generation<=?4)",
        )
        .bind(&session_id)
        .bind(user)
        .bind(&agent_id)
        .bind(generation)
        .bind(DEFAULT_SESSION_TITLE)
        .fetch_optional(&mut **tx)
        .await
        .map_err(database_error)?;
        let (title, pinned, stored_settings, has_active_turn) = result.ok_or_else(|| {
            TalosError::new(
                ErrorCode::SessionNotFound,
                "Session binding is unavailable.",
            )
        })?;
        let mut stored_settings = stored_settings
            .as_deref()
            .map(decode_session_settings)
            .transpose()?;
        if let (Some(expected), Some(settings)) = (expected_settings, settings) {
            if stored_settings.as_ref() != Some(&settings) {
                if stored_settings.as_ref() != Some(&expected) {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "Session settings changed.",
                    ));
                }
                sqlx::query("UPDATE sessions SET settings=? WHERE session_key=? AND COALESCE(workspace_user_id,user_id)=? AND agent_id=?")
                    .bind(encode_session_settings(&settings)?)
                    .bind(&session_id)
                    .bind(user)
                    .bind(&agent_id)
                    .execute(&mut **tx)
                    .await
                    .map_err(database_error)?;
                stored_settings = Some(settings);
            }
        }
        let initial: Option<String> = sqlx::query_scalar(
            "SELECT initial_statistics FROM sessions WHERE session_key=? AND generation=?",
        )
        .bind(&session_id)
        .bind(generation)
        .fetch_optional(&mut **tx)
        .await
        .map_err(database_error)?
        .flatten();
        let mut statistics = self::initial_statistics(initial)?;
        let (usage, messages, activity, has_history) =
            session_usage(tx, &session_id, generation).await?;
        statistics.last_activity = statistics.last_activity.max(activity);
        if has_history {
            statistics.tokens = Some(pb::encode_token_usage_infallible(usage.tokens));
            statistics.context = usage.context.map(pb::encode_context_usage_infallible);
            statistics.message_count = statistics.message_count.saturating_add(messages);
        }
        Ok(SessionDisplay {
            title,
            pinned,
            settings: stored_settings,
            statistics: Some(statistics),
            has_active_turn,
        })
    }
}

async fn session_usage(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    id: &str,
    generation: i64,
) -> TalosResult<(talos_types::SessionUsage, u64, u64, bool)> {
    let scope: Option<(i64, Option<i64>)> = sqlx::query_as(
        "SELECT COALESCE(json_extract(s.binding_json,'$._execution_scope.last_activity'),0),
            (SELECT MAX(e.event_offset) FROM execution_events e
             WHERE e.session_id=s.session_key AND e.generation=0 AND e.turn_id=s.forked_at_turn_id
               AND json_extract(e.settlement_json,'$.type')='finished')
         FROM sessions s WHERE s.session_key=? AND s.generation=? AND s.binding_json IS NOT NULL",
    )
    .bind(id)
    .bind(generation)
    .fetch_optional(&mut **tx)
    .await
    .map_err(database_error)?;
    let (activity, inherited) = scope.unwrap_or_default();
    let rows: Vec<(i64, String, bool)> = sqlx::query_as(
        "SELECT e.event_offset,json_extract(e.settlement_json,'$.metrics'),
          EXISTS(SELECT 1 FROM execution_events u WHERE u.session_id=e.session_id
            AND u.generation=e.generation AND u.turn_id=e.turn_id
            AND u.event_kind='messageCompleted' AND u.message_role='user'
            AND u.event_offset<e.event_offset)
         FROM execution_events e WHERE e.session_id=? AND e.generation=?
           AND e.event_kind='turnCompleted' AND json_extract(e.settlement_json,'$.type')='finished'
         ORDER BY e.event_offset",
    )
    .bind(id)
    .bind(generation)
    .fetch_all(&mut **tx)
    .await
    .map_err(database_error)?;
    let mut usage = talos_types::SessionUsage::default();
    let has_history = !rows.is_empty();
    let mut messages = 0;
    for (offset, metrics, user_turn) in rows {
        let metrics: talos_agent_api::AgentRunMetrics = decode(&metrics)?;
        if generation != 0 || inherited.is_none_or(|cutoff| offset > cutoff) {
            usage.tokens.accumulate(&metrics.usage);
        }
        if let Some(context) = metrics.context {
            usage.context = Some(context);
        }
        if user_turn {
            messages += 2;
        }
    }
    Ok((
        usage,
        messages,
        (activity.max(0) as u64).saturating_mul(1000),
        has_history,
    ))
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
