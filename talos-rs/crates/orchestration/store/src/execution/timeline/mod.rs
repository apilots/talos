//! Public positions, cross-generation checks and durable notices share the journal transaction.
mod active;
mod delivery;
mod read;
use super::*;
use crate::session::{agent_execution::TimelinePosition, TimelineEventRecord};
use talos_agent_api::{TimelineActiveTurn, TimelineEventPayload, TimelineSystemNotice};

// The admission view covers direct Run and Steer messages and excludes automation and delegated inputs.
const DIRECT_ATTACHMENTS: &str = "SELECT json_extract(b.value,'$.content.data.fileId')
             FROM primary_user_inputs u JOIN turn_admissions a
               ON a.session_id=u.session_id AND a.generation=u.generation AND a.turn_id=u.turn_id
              AND u.event_offset BETWEEN a.first_offset AND a.last_offset
             JOIN json_each(a.request_json,'$.params.input.blocks') b
             WHERE (u.session_id,u.generation) IN (SELECT * FROM roots)
               AND json_extract(b.value,'$.content.type')='userContent'
               AND json_extract(b.value,'$.content.data.type')='file'
               AND json_type(b.value,'$.content.data.fileId')='text'";

#[derive(Default)]
pub struct PositionQuery {
    pub after: Option<i64>,
    pub through: Option<i64>,
    pub limit: Option<u32>,
    pub descending: bool,
    pub filter: PositionFilter,
}
#[derive(Default)]
pub enum PositionFilter {
    #[default]
    All,
    Terminals,
    TurnEvent {
        turn_id: String,
        sequence: u64,
    },
    Notices(Vec<String>),
    /// Visible execution events (e.g. direct user messages) for specific Turns.
    TurnVisibleEvents(Vec<String>),
    UnadmittedNotices {
        high_water: i64,
    },
    ExecutionRange {
        after: i64,
        through: i64,
    },
}
#[derive(Debug)]
pub struct PositionPage {
    pub positions: Vec<TimelinePosition>,
    pub previous_offset: Option<i64>,
    pub generation: u64,
}
pub enum DeliveryRead {
    Cursor,
    Pending,
}
pub enum DeliveryWrite {
    Acknowledge { after: i64, through: i64 },
    Settle { offset: i64 },
}
#[derive(Default)]
pub struct DeliveryState {
    pub delivered_offset: i64,
    pub pending: Vec<PendingEffect>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingEffectKind {
    WaitingForInput,
    Terminal,
}
pub struct PendingEffect {
    pub cursor: AgentSessionEventCursor,
    pub identity: talos_agent_api::AgentTurnRef,
    pub sequence: u64,
    pub occurred_at: i64,
    pub kind: PendingEffectKind,
    pub completed: bool,
    pub registration_warning: Option<talos_types::AutomationMode>,
}

enum Access {
    Read,
    Delivery,
    Write,
}

fn expired() -> TalosError {
    TalosError::new(
        ErrorCode::EventCursorExpired,
        "The timeline position is unavailable.",
    )
}

impl SqliteExecutionStore {
    async fn timeline_transaction(
        &self,
        scope: &AgentSessionContext,
        generation: u64,
        access: Access,
    ) -> TalosResult<(Transaction<'_, Sqlite>, bool)> {
        let id = &scope.session_id;
        let user = &scope.workspace.user_id;
        let generation = i64::try_from(generation).map_err(|_| expired())?;
        if user.is_empty() || id.is_empty() {
            return Err(TalosError::authorization_denied());
        }
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        if matches!(access, Access::Write) {
            sqlx::query("UPDATE sessions SET generation=generation WHERE session_key=?")
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(database_error)?;
        }
        let (valid, retired): (bool, bool) = sqlx::query_as(
            "SELECT CASE WHEN binding_json IS NOT NULL THEN
                        generation=?5 AND kind=?7
                        AND json_extract(binding_json,'$.session_kind')=?7
                        AND json_extract(binding_json,'$.workspace.user_id')=?2
                        AND json_extract(binding_json,'$.workspace.workspace_id')=?6
                        AND json_extract(binding_json,'$.provider_kind')=?3
                        AND COALESCE(json_extract(binding_json,'$.bound_agent_id'),'')=COALESCE(?4,'')
                    ELSE
                        (settings IS NOT NULL OR initial_statistics IS NOT NULL OR NULLIF(title,'') IS NOT NULL OR pinned<>0)
                        AND generation=?5 AND kind=?7 AND COALESCE(workspace_user_id,user_id)=?2 AND provider_kind=?3 AND workspace_id=?6
                    END, retired
             FROM sessions WHERE session_key=?1",
        )
        .bind(id)
        .bind(user)
        .bind(scope.provider_kind.as_str())
        .bind(scope.bound_agent_id.as_deref())
        .bind(generation)
        .bind(&scope.workspace.workspace_id)
        .bind(scope.session_kind.as_str())
        .fetch_optional(&mut *tx)
        .await
        .map_err(database_error)?
        .unwrap_or_default();
        // A failed binding deletion can retry after retirement. The journal has
        // no remaining effects, but must reject all history reads and writes.
        if !valid || (retired && !matches!(access, Access::Delivery)) {
            return Err(expired());
        }
        Ok((tx, retired))
    }
    pub async fn read_delivery(
        &self,
        scope: &AgentSessionContext,
        generation: u64,
        query: DeliveryRead,
    ) -> TalosResult<DeliveryState> {
        let (mut tx, retired) = self
            .timeline_transaction(scope, generation, Access::Delivery)
            .await?;
        if retired {
            return Ok(DeliveryState::default());
        }
        let result = delivery::read(&mut tx, &scope.session_id, generation, query).await?;
        tx.commit().await.map_err(database_error)?;
        Ok(result)
    }
    /// Returns the prior committed offset so replay can suppress duplicate broadcasts.
    pub async fn update_delivery(
        &self,
        scope: &AgentSessionContext,
        generation: u64,
        change: DeliveryWrite,
    ) -> TalosResult<i64> {
        let (mut tx, _) = self
            .timeline_transaction(scope, generation, Access::Write)
            .await?;
        let previous =
            delivery::update(self, &mut tx, &scope.session_id, generation, change).await?;
        tx.commit().await.map_err(database_error)?;
        Ok(previous)
    }
    pub async fn append_notice(
        &self,
        scope: &AgentSessionContext,
        generation: u64,
        notice: TimelineSystemNotice,
        key: Option<String>,
    ) -> TalosResult<(TimelineEventRecord, bool)> {
        let (mut tx, _) = self
            .timeline_transaction(scope, generation, Access::Write)
            .await?;
        let id = &scope.session_id;
        let generation = generation as i64;
        let body = encode(&notice)?;
        let turn = &notice.identity.turn_id;
        if notice.identity.session_id != *id || turn.is_empty() {
            return Err(expired());
        }
        let placement = matches!(
            notice.notice.content,
            talos_agent_api::SystemNoticeContent::GitPlacement(_)
        );
        let seq:Option<(i64,i64)>=sqlx::query_as("INSERT INTO timeline(session_id,generation,turn_id,notice_json,notice_key)
                SELECT ?1,?2,?3,?4,?5 WHERE ?6 OR EXISTS(SELECT 1 FROM execution_events WHERE session_id=?1 AND generation=?2 AND turn_id=?3)
                ON CONFLICT(session_id,generation,turn_id,notice_key) DO NOTHING RETURNING event_seq,persisted_at")
                .bind(id).bind(generation).bind(turn).bind(&body).bind(&key).bind(placement)
                .fetch_optional(&mut *tx).await.map_err(database_error)?;
        let inserted = seq.is_some();
        let (event_seq, persisted_at, stored) = match seq {
            Some((seq, at)) => (seq, at, notice),
            None => {
                let (seq,at,body):(i64,i64,String)=sqlx::query_as("SELECT event_seq,persisted_at,notice_json FROM timeline WHERE session_id=? AND generation=? AND turn_id=? AND notice_key=?")
                .bind(id).bind(generation).bind(turn).bind(&key)
                .fetch_optional(&mut *tx).await.map_err(database_error)?.ok_or_else(expired)?;
                let stored: TimelineSystemNotice = decode(&body)?;
                if stored.identity != notice.identity {
                    return Err(expired());
                }
                (seq, at, stored)
            }
        };
        tx.commit().await.map_err(database_error)?;
        Ok((
            TimelineEventRecord {
                event_seq,
                persisted_at,
                event: TimelineEventPayload::SystemNotice(stored),
            },
            inserted,
        ))
    }
    /// A finished Primary clears its execution slot before settlement publishes
    /// the public terminal. Include unacknowledged facts, but not compact operations
    /// or a notice already appended just before its settlement receipt.
    pub async fn primary_outcome_pending(
        &self,
        scope: &AgentSessionContext,
        generation: u64,
        turn: Option<&str>,
    ) -> TalosResult<bool> {
        let (mut tx, _) = self
            .timeline_transaction(scope, generation, Access::Read)
            .await?;
        let pending = sqlx::query_scalar(
            "SELECT EXISTS(
               SELECT 1 FROM execution_events e JOIN sessions s
                 ON s.session_key=e.session_id AND s.generation=e.generation
               WHERE e.session_id=?1 AND e.generation=?2 AND (?3 IS NULL OR e.turn_id=?3)
                 AND s.kind='primary' AND s.tree_root_session_id IS NULL
                 AND e.event_offset>s.primary_legacy_offset AND e.settled=0
                 AND e.settlement_json IS NOT NULL AND json_extract(e.settlement_json,'$.type')='finished'
                 AND NOT EXISTS(SELECT 1 FROM turn_admissions a WHERE a.session_id=e.session_id
                     AND a.generation=e.generation AND a.turn_id=e.turn_id
                     AND json_extract(a.request_json,'$.type')='compaction')
                 AND NOT EXISTS(SELECT 1 FROM timeline t WHERE t.session_id=e.session_id
                     AND t.generation=e.generation AND t.turn_id=e.turn_id
                     AND t.notice_key='settled:'||e.event_offset)
             )",
        )
        .bind(&scope.session_id).bind(generation as i64).bind(turn)
        .fetch_one(&mut *tx).await.map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok(pending)
    }

    pub async fn timeline_active_turn(
        &self,
        scope: &AgentSessionContext,
        generation: u64,
    ) -> TalosResult<Option<TimelineActiveTurn>> {
        let (mut tx, _) = self
            .timeline_transaction(scope, generation, Access::Read)
            .await?;
        let result = active::active(&mut tx, &scope.session_id, generation as i64).await?;
        tx.commit().await.map_err(database_error)?;
        Ok(result)
    }
    /// Resolve visible direct inputs before applying the File catalog's owner, tags and cursor.
    pub async fn attachment_file_ids(
        &self,
        owner: &str,
        session_id: Option<&str>,
        remote: bool,
    ) -> TalosResult<std::collections::BTreeSet<String>> {
        let ids: Vec<String> = sqlx::query_scalar(&format!(
            "WITH visible(id,generation) AS (
                SELECT s.session_key,s.generation FROM sessions s
                WHERE s.user_id=?1 AND (?2 IS NULL OR s.session_key=?2)
                AND s.settings IS NOT NULL AND s.retired=0 AND s.kind IN ('standard','primary')
                AND (NOT ?3 OR s.read_only=0 OR (s.kind='primary' AND EXISTS (
                    SELECT 1 FROM inherited_agent_sessions h
                    WHERE h.session_id=coalesce(s.tree_root_session_id,s.session_key)
                    AND h.user_id=s.user_id)))
                AND (s.project_id IS NULL OR EXISTS(
                    SELECT 1 FROM projects p WHERE p.project_id=s.project_id AND p.user_id=s.user_id))
                AND NOT EXISTS(SELECT 1 FROM swarm_private_sessions WHERE session_id=s.session_key)
             ), roots(id,generation) AS (
                SELECT * FROM visible UNION ALL
                SELECT s.session_key,s.generation FROM visible v
                JOIN agents a ON a.conversation_session_id=v.id AND a.user_id=?1
                JOIN inherited_agent_sessions i ON i.owner=a.agent_id AND i.user_id=a.user_id
                JOIN sessions s ON s.session_key=i.session_id AND s.user_id=i.user_id
                WHERE s.kind='primary' AND s.settings IS NOT NULL
                AND (s.project_id IS NULL OR EXISTS(
                    SELECT 1 FROM projects p WHERE p.project_id=s.project_id AND p.user_id=s.user_id))
             )
             {DIRECT_ATTACHMENTS}"
        ))
        .bind(owner)
        .bind(session_id)
        .bind(remote)
        .fetch_all(&self.pool)
        .await
        .map_err(database_error)?;
        Ok(ids.into_iter().collect())
    }

    /// Only direct attachments and explicitly delivered replies enter a Primary Library.
    /// Read public sources in one generation without opening private journal bodies.
    pub async fn primary_file_ids(
        &self,
        scope: &AgentSessionContext,
    ) -> TalosResult<std::collections::BTreeSet<String>> {
        if scope.session_kind != talos_types::SessionKind::Primary {
            return Err(TalosError::authorization_denied());
        }
        let generation = self.history_generation(scope).await?.ok_or_else(expired)?;
        let (mut tx, _) = self
            .timeline_transaction(scope, generation, Access::Read)
            .await?;
        let ids: Vec<String> = sqlx::query_scalar(&format!(
            "WITH roots(id,generation) AS (
                SELECT ?1, ?2 UNION ALL
                SELECT s.session_key,s.generation FROM agents a
                JOIN inherited_agent_sessions i ON i.owner=a.agent_id AND i.user_id=a.user_id
                JOIN sessions s ON s.session_key=i.session_id AND s.user_id=a.user_id
                WHERE a.conversation_session_id=?1 AND s.kind='primary'
             )
             {DIRECT_ATTACHMENTS}
             UNION
             SELECT f.value FROM timeline t
             JOIN json_each(t.notice_json,'$.notice.content.data.fileIds') f
             WHERE (t.session_id,t.generation) IN (SELECT * FROM roots) AND f.type='text'
               AND json_extract(t.notice_json,'$.identity.sessionId')=t.session_id
               AND json_extract(t.notice_json,'$.identity.turnId')=t.turn_id
               AND json_extract(t.notice_json,'$.notice.content.type')='primaryOutcome'
               AND json_extract(t.notice_json,'$.notice.content.data.kind')='reply'
               AND json_type(t.notice_json,'$.notice.content.data.fileIds')='array'",
        ))
        .bind(&scope.session_id)
        .bind(generation as i64)
        .fetch_all(&mut *tx)
        .await
        .map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok(ids.into_iter().collect())
    }

    pub async fn timeline_positions(
        &self,
        scope: &AgentSessionContext,
        generation: u64,
        request: &PositionQuery,
    ) -> TalosResult<PositionPage> {
        let (mut tx, _) = self
            .timeline_transaction(scope, generation, Access::Read)
            .await?;
        let id = &scope.session_id;
        let user = &scope.workspace.user_id;
        let positions = read::positions(&mut tx, id, generation as i64, request).await?;
        // Exact cursor lookups distinguish another Session of this owner
        // from expired history without exposing another account's positions.
        let exact = request
            .after
            .and_then(|n| n.checked_add(1))
            .filter(|seq| Some(*seq) == request.through);
        if let Some(seq) = exact.filter(|_| positions.is_empty() && request.limit == Some(1)) {
            let foreign_sql = format!(
                "SELECT EXISTS(SELECT 1 FROM timeline t
                 JOIN sessions s ON s.session_key=t.session_id AND s.generation=t.generation
                 LEFT JOIN execution_events e ON e.event_offset=t.execution_event_offset
                 WHERE t.event_seq=? AND t.session_id<>?
                   AND s.binding_json IS NOT NULL AND s.retired=0
                   AND json_extract(s.binding_json,'$.workspace.user_id')=?
                   AND {})",
                read::PRIMARY_VISIBLE_TIMELINE_SQL
            );
            let foreign: bool = sqlx::query_scalar(&foreign_sql)
                .bind(seq)
                .bind(id)
                .bind(user)
                .fetch_one(&mut *tx)
                .await
                .map_err(database_error)?;
            if foreign {
                return Err(TalosError::new(
                    ErrorCode::InvalidCursor,
                    "timeline cursor belongs to another Session",
                ));
            }
        }
        let previous_offset = if let Some(offset) =
            positions.iter().find_map(|row| row.execution_event_offset)
        {
            sqlx::query_scalar("SELECT MAX(event_offset) FROM execution_events WHERE session_id=? AND generation=? AND event_offset<?")
 .bind(id).bind(generation as i64).bind(offset).fetch_one(&mut *tx).await.map_err(database_error)?
        } else {
            None
        };
        tx.commit().await.map_err(database_error)?;
        Ok(PositionPage {
            positions,
            generation,
            previous_offset,
        })
    }
}

#[cfg(test)]
#[path = "timeline_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "delivery_tests.rs"]
mod delivery_tests;
