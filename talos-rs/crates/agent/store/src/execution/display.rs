use super::*;
use agent_protocol::{generated_pb_codecs as pb, SessionStatistics};
use agent_protocol::{SessionDisplay, SessionDisplayRequest, SessionSettings};
use prost::Message;
use talos_types::DEFAULT_SESSION_TITLE;

impl WorkerExecutionStore {
    pub async fn session_display(
        &self,
        user: &str,
        request: SessionDisplayRequest,
    ) -> TalosResult<SessionDisplay> {
        let SessionDisplayRequest {
            session_id,
            agent_id,
            generation,
            legacy_title,
            legacy_pinned,
            pinned,
            settings,
            expected_settings,
            initial_statistics,
        } = request;
        let generation = i64::try_from(generation).map_err(|_| {
            TalosError::new(ErrorCode::InvalidRequest, "Invalid Session generation.")
        })?;
        if user.is_empty() || session_id.is_empty() || agent_id.is_empty() {
            return Err(TalosError::authorization_denied());
        }
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        if expected_settings.is_some() && settings.is_none() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Missing Session settings.",
            ));
        }
        let imported_settings = if expected_settings.is_none() {
            settings.as_ref().map(Message::encode_to_vec)
        } else {
            None
        };
        if !legacy_title.is_empty()
            || legacy_pinned
            || pinned.is_some()
            || imported_settings.is_some()
            || expected_settings.is_some()
        {
            sqlx::query(
                "INSERT INTO session_display(session_id,user_id,agent_id,generation,title,pinned,settings,initial_statistics)
                VALUES(?1,?2,?3,?4,NULLIF(?5,''),COALESCE(?6,?7),?8,?9)
                ON CONFLICT(session_id) DO UPDATE SET pinned=COALESCE(?6,session_display.pinned),
                    initial_statistics=COALESCE(session_display.initial_statistics,excluded.initial_statistics),
                    title=COALESCE(session_display.title,excluded.title),
                    settings=COALESCE(session_display.settings,excluded.settings)
                WHERE session_display.user_id=?2 AND session_display.agent_id=?3",
            )
            .bind(&session_id)
            .bind(user)
            .bind(&agent_id)
            .bind(generation)
            .bind(legacy_title)
            .bind(pinned)
            .bind(legacy_pinned)
            .bind(imported_settings).bind(initial_statistics.map(|v| v.encode_to_vec()))
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
        }
        let result:Option<(String,bool,Option<Vec<u8>>,bool)>=sqlx::query_as("SELECT COALESCE(
            CASE WHEN d.generation=?4 THEN d.title END,
            (SELECT json_extract(t.result_json,'$.outcome.title') FROM session_title_results t
             WHERE t.session_id=s.session_id AND t.generation=s.generation
             AND json_extract(t.result_json,'$.outcome.type')='generated' ORDER BY t.rowid LIMIT 1),?5),
            COALESCE(d.pinned,0),d.settings,s.active_turn_id IS NOT NULL
            FROM (SELECT ?1 AS session_id) b
            LEFT JOIN sessions s USING(session_id)
            LEFT JOIN session_display d USING(session_id)
            WHERE (s.session_id IS NULL OR (s.retired=0 AND s.generation=?4
              AND json_extract(s.binding_json,'$.workspace.user_id')=?2 AND json_extract(s.binding_json,'$.agent_id')=?3))
              AND (d.session_id IS NULL OR (d.user_id=?2 AND d.agent_id=?3 AND d.generation<=?4))")
            .bind(&session_id).bind(user).bind(&agent_id).bind(generation).bind(DEFAULT_SESSION_TITLE)
            .fetch_optional(&mut *tx).await.map_err(database_error)?;
        let (title, pinned, stored_settings, has_active_turn) = result.ok_or_else(|| {
            TalosError::new(
                ErrorCode::SessionNotFound,
                "Session binding is unavailable.",
            )
        })?;
        let mut stored_settings = stored_settings
            .map(|bytes| SessionSettings::decode(bytes.as_slice()))
            .transpose()
            .map_err(|error| TalosError::internal_with_source("Decode Session settings.", error))?;
        if let (Some(expected), Some(settings)) = (expected_settings, settings) {
            if stored_settings.as_ref() != Some(&settings) {
                if stored_settings.as_ref() != Some(&expected) {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "Session settings changed.",
                    ));
                }
                sqlx::query("UPDATE session_display SET settings=? WHERE session_id=? AND user_id=? AND agent_id=?")
                    .bind(settings.encode_to_vec())
                    .bind(&session_id)
                    .bind(user)
                    .bind(&agent_id)
                    .execute(&mut *tx)
                    .await
                    .map_err(database_error)?;
                stored_settings = Some(settings);
            }
        }
        let initial: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT initial_statistics FROM session_display WHERE session_id=? AND generation=?",
        )
        .bind(&session_id)
        .bind(generation)
        .fetch_optional(&mut *tx)
        .await
        .map_err(database_error)?
        .flatten();
        let mut statistics = initial
            .map(|bytes| SessionStatistics::decode(bytes.as_slice()))
            .transpose()
            .map_err(|error| TalosError::internal_with_source("Decode Session statistics.", error))?
            .unwrap_or_default();
        let (usage, messages, activity, has_history) =
            session_usage(&mut tx, &session_id, generation).await?;
        statistics.last_activity = statistics.last_activity.max(activity);
        if has_history {
            statistics.tokens = Some(pb::encode_token_usage_infallible(usage.tokens));
            statistics.context = usage.context.map(pb::encode_context_usage_infallible);
            statistics.message_count = messages;
        }
        tx.commit().await.map_err(database_error)?;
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
            (SELECT MAX(e.event_offset) FROM agent_events e
             WHERE e.session_id=s.session_id AND e.generation=0 AND e.turn_id=s.forked_at_turn_id
               AND e.event_kind='turnCompleted')
         FROM sessions s WHERE s.session_id=? AND s.generation=?",
    )
    .bind(id)
    .bind(generation)
    .fetch_optional(&mut **tx)
    .await
    .map_err(database_error)?;
    let (activity, inherited) = scope.unwrap_or_default();
    let rows: Vec<(i64, String, bool)> = sqlx::query_as(
        "SELECT e.event_offset,json_extract(e.settlement_json,'$.metrics'),
          EXISTS(SELECT 1 FROM agent_events u WHERE u.session_id=e.session_id
            AND u.generation=e.generation AND u.turn_id=e.turn_id
            AND u.event_kind='messageCompleted' AND u.message_role='user'
            AND u.event_offset<e.event_offset)
         FROM agent_events e WHERE e.session_id=? AND e.generation=?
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
#[path = "display_tests.rs"]
mod tests;
