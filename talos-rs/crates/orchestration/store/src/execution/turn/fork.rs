use std::collections::HashMap;
use std::sync::Arc;

use agent_protocol::{AgentExecutionCommand, AgentSessionContext};
use talos_error::{ErrorCode, TalosError, TalosResult};

use super::super::{conflict, database_error, decode, encode, SqliteExecutionStore};
use super::RecordRange;

type ForkEvent = (i64, i64, i64, Option<String>);
type ForkCheckpoint = (String, i64, String, Option<i64>, Option<i64>);

/// A replay requires no further work. Dropping a prepared fork releases both
/// Session gates without publishing the child.
pub enum SessionFork<'a> {
    Replayed(i64),
    Prepared(Box<PreparedSessionFork<'a>>),
}

pub struct PreparedSessionFork<'a> {
    store: &'a SqliteExecutionStore,
    source: &'a AgentSessionContext,
    target: &'a AgentSessionContext,
    turn: &'a str,
    generation: u64,
    cutoff: i64,
    source_records: Vec<ForkEvent>,
    events: Vec<RecordRange>,
    anchors: Vec<RecordRange>,
    checkpoints: Vec<ForkCheckpoint>,
    target_binding: String,
    gates: (super::events::WriteLease, super::events::WriteLease),
}

impl SqliteExecutionStore {
    /// Pin the committed prefix and close the snapshot before returning to the caller.
    pub async fn prepare_session_fork<'a>(
        &'a self,
        source: &'a AgentSessionContext,
        target: &'a AgentSessionContext,
        turn: &'a str,
    ) -> TalosResult<SessionFork<'a>> {
        if source.session_id == target.session_id
            || source.workspace != target.workspace
            || source.provider_kind != target.provider_kind
            || source.bound_agent_id != target.bound_agent_id
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Fork requires a fresh Session with the same Provider and Workspace.",
            ));
        }
        if source.bound_agent_id.is_some() || target.bound_agent_id.is_some() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Fork is available for ordinary Provider Sessions only.",
            ));
        }
        let mut sessions = [&source.session_id, &target.session_id];
        sessions.sort_unstable();
        let first = Arc::new(self.session_gate(sessions[0])?.write_owned().await);
        let second = Arc::new(self.session_gate(sessions[1])?.write_owned().await);

        let existing: Option<(String, Option<String>, Option<String>, bool)> = sqlx::query_as(
            "SELECT binding_json,forked_from_session_id,forked_at_turn_id,retired FROM sessions WHERE session_key=? AND binding_json IS NOT NULL",
        )
        .bind(&target.session_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        if let Some((binding, parent, boundary, retired)) = existing {
            if !retired
                && decode::<AgentSessionContext>(&binding)? == *target
                && parent.as_deref() == Some(source.session_id.as_str())
                && boundary.as_deref() == Some(turn)
            {
                let cutoff: Option<i64> = sqlx::query_scalar(
                    "SELECT MAX(event_offset) FROM execution_events WHERE session_id=? AND generation=0 AND turn_id=?
                     AND json_extract(settlement_json,'$.type')='finished'",
                ).bind(&target.session_id).bind(turn).fetch_one(&self.pool).await.map_err(database_error)?;
                return Ok(SessionFork::Replayed(cutoff.unwrap_or_default()));
            }
            return Err(conflict());
        }

        let mut snapshot = self.pool.begin().await.map_err(database_error)?;
        let (generation, _) = Self::binding(&mut snapshot, source).await?;
        let source_binding_json: String = sqlx::query_scalar(
            "SELECT binding_json FROM sessions WHERE session_key = ? AND binding_json IS NOT NULL",
        )
        .bind(&source.session_id)
        .fetch_one(&mut *snapshot)
        .await
        .map_err(database_error)?;
        let boundary: Option<i64> = sqlx::query_scalar(
            "SELECT event_offset FROM execution_events
             WHERE session_id=? AND generation=? AND turn_id=? AND json_extract(settlement_json,'$.type')='finished'
             ORDER BY event_offset DESC LIMIT 1",
        )
        .bind(&source.session_id)
        .bind(generation as i64)
        .bind(turn)
        .fetch_optional(&mut *snapshot)
        .await
        .map_err(database_error)?;
        let cutoff = boundary.ok_or_else(|| {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "Fork requires a committed terminal Turn.",
            )
        })?;
        let source_records: Vec<ForkEvent> = sqlx::query_as(
            "SELECT e.event_offset,e.body_offset,e.body_bytes,w.notice_json FROM execution_events e
             LEFT JOIN timeline w ON e.event_kind='steeringSubmitted'
               AND w.session_id=e.session_id AND w.generation=e.generation AND w.turn_id=e.turn_id
               AND w.notice_key='withdraw:'||e.message_id
             WHERE e.session_id=? AND e.generation=? AND e.event_offset<=? ORDER BY e.event_offset",
        )
        .bind(&source.session_id)
        .bind(generation as i64)
        .bind(cutoff)
        .fetch_all(&mut *snapshot)
        .await
        .map_err(database_error)?;
        let checkpoints: Vec<ForkCheckpoint> = sqlx::query_as(
            "SELECT c.turn_id,c.last_sequence,c.metrics_json,c.anchor_offset,c.anchor_bytes FROM turn_checkpoints c
             WHERE c.session_id=? AND c.generation=? AND EXISTS(
                 SELECT 1 FROM execution_events e WHERE e.session_id=c.session_id AND e.generation=c.generation
                 AND e.turn_id=c.turn_id AND e.event_offset<=? AND json_extract(e.settlement_json,'$.type')='finished')
             ORDER BY c.turn_id",
        ).bind(&source.session_id).bind(generation as i64).bind(cutoff)
        .fetch_all(&mut *snapshot).await.map_err(database_error)?;
        let events = source_records
            .iter()
            .map(|(_, offset, bytes, _)| RecordRange {
                offset: *offset,
                bytes: *bytes,
            })
            .collect::<Vec<_>>();
        let anchors = checkpoints
            .iter()
            .filter_map(|(_, _, _, offset, bytes)| match (offset, bytes) {
                (Some(offset), Some(bytes)) => Some(RecordRange {
                    offset: *offset,
                    bytes: *bytes,
                }),
                _ => None,
            })
            .collect::<Vec<_>>();
        let mut source_scope = super::super::session_list::resolve_session_scope(
            &mut *snapshot,
            &source.session_id,
            &source_binding_json,
            generation as i64,
            Some(cutoff),
        )
        .await?;
        ensure_forkable_source(&mut snapshot, &source.session_id).await?;
        snapshot.commit().await.map_err(database_error)?;
        if let (Some(scope), Some(last_range)) = (source_scope.as_mut(), events.last().copied()) {
            let cutoff_event = self
                .read_turn_event(&source.session_id, generation, last_range)
                .await?;
            scope.last_activity = cutoff_event.occurred_at;
        }

        let target_binding =
            super::super::session_list::attach_stored_session_scope(target, source_scope.as_ref())?;
        Ok(SessionFork::Prepared(Box::new(PreparedSessionFork {
            store: self,
            source,
            target,
            turn,
            generation,
            cutoff,
            source_records,
            events,
            anchors,
            checkpoints,
            target_binding,
            gates: (first, second),
        })))
    }
}

impl PreparedSessionFork<'_> {
    /// Copy the pinned prefix once the caller has accepted the fork.
    pub async fn commit(self) -> TalosResult<i64> {
        let Self {
            store,
            source,
            target,
            turn,
            generation,
            cutoff,
            source_records,
            events,
            anchors,
            checkpoints,
            target_binding,
            gates,
        } = self;
        let parent = source.session_id.clone();
        let child = target.session_id.clone();
        let leases = gates.clone();
        let (ranges, anchors) = store
            .spawn_log_task(move |log| {
                let _leases = leases;
                log.copy_prefix(&parent, generation, &events, &anchors, &child)
            })
            .await
            .map_err(|error| {
                TalosError::internal_with_source("Copy execution Turn history.", error)
            })??;

        let mut tx = store.pool.begin().await.map_err(database_error)?;
        ensure_forkable_source(&mut tx, &source.session_id).await?;
        let inserted = sqlx::query(
            "INSERT INTO sessions(session_key,user_id,provider_kind,workspace_id,kind,binding_json,forked_from_session_id,forked_at_turn_id,log_end)
             VALUES (?,?,?,?,?,?,?,?,?)
             ON CONFLICT(session_key) DO UPDATE SET
                 binding_json=excluded.binding_json,
                 workspace_id=CASE WHEN sessions.settings IS NULL THEN excluded.workspace_id ELSE sessions.workspace_id END,
                 forked_from_session_id=excluded.forked_from_session_id,
                 forked_at_turn_id=excluded.forked_at_turn_id,
                 log_end=excluded.log_end
             WHERE sessions.binding_json IS NULL
               AND COALESCE(sessions.workspace_user_id,sessions.user_id)=excluded.user_id
               AND sessions.provider_kind=excluded.provider_kind
               AND sessions.kind=excluded.kind",
        )
        .bind(&target.session_id)
        .bind(&target.workspace.user_id)
        .bind(target.provider_kind.as_str())
        .bind(&target.workspace.workspace_id)
        .bind(target.session_kind.as_str())
        .bind(target_binding)
        .bind(&source.session_id)
        .bind(turn)
        .bind(anchors.last().or_else(|| ranges.last()).copied().ok_or_else(conflict)?.end())
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
        if inserted.rows_affected() != 1 {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Execution Session binding does not match the authorized scope.",
            ));
        }

        let mut offsets = HashMap::with_capacity(ranges.len());
        for ((original, _, _, withdrawal), RecordRange { offset, bytes }) in
            source_records.into_iter().zip(&ranges)
        {
            let new: i64 = sqlx::query_scalar(
                    "INSERT INTO execution_events(session_id,generation,turn_id,sequence,body_offset,body_bytes,event_kind,message_id,message_role,has_title_text,settlement_json)
                     SELECT ?,0,turn_id,sequence,?,?,event_kind,message_id,message_role,has_title_text,settlement_json
                     FROM execution_events WHERE event_offset=? RETURNING event_offset",
                )
                .bind(&target.session_id)
                .bind(offset)
                .bind(bytes)
                .bind(original)
                .fetch_one(&mut *tx)
                .await
                .map_err(database_error)?;
            sqlx::query(
                    "INSERT INTO agent_event_tools(event_offset,call_id,is_result,successful_tool_name)
                     SELECT ?,call_id,is_result,successful_tool_name FROM agent_event_tools WHERE event_offset=?",
                )
                .bind(new)
                .bind(original)
                .execute(&mut *tx)
                .await
                .map_err(database_error)?;
            // Copy the withdrawal inside its Turn's prefix, before its terminal
            // cursor. Only the source Session owns the original request receipt.
            if let Some(raw) = withdrawal {
                let mut notice: talos_agent_api::TimelineSystemNotice = decode(&raw)?;
                notice.identity.session_id.clone_from(&target.session_id);
                let talos_agent_api::SystemNoticeContent::SteeringWithdrawn(id) =
                    &notice.notice.content
                else {
                    return Err(conflict());
                };
                sqlx::query("INSERT INTO timeline(session_id,generation,turn_id,notice_key,notice_json) VALUES(?,0,?,?,?)")
                    .bind(&target.session_id)
                    .bind(&notice.identity.turn_id)
                    .bind(format!("withdraw:{id}"))
                    .bind(encode(&notice)?)
                    .execute(&mut *tx)
                    .await
                    .map_err(database_error)?;
            }
            offsets.insert(original, new);
        }

        let mut after = 0;
        loop {
            let admissions: Vec<(String, String, i64, i64)> = sqlx::query_as(
            "SELECT turn_id,request_json,first_offset,last_offset FROM turn_admissions
             WHERE session_id=? AND generation=? AND last_offset<=? AND first_offset>? ORDER BY first_offset LIMIT 16",
        )
        .bind(&source.session_id)
        .bind(generation as i64)
        .bind(cutoff)
        .bind(after)
        .fetch_all(&mut *tx)
        .await
        .map_err(database_error)?;
            if admissions.is_empty() {
                break;
            }
            for (turn, request, start, end) in admissions {
                after = start;
                let mut command: AgentExecutionCommand = decode(&request)?;
                match &mut command {
                    AgentExecutionCommand::Run { params } => {
                        params.context.session = target.clone()
                    }
                    AgentExecutionCommand::Input { params } => {
                        params.identity.session_id = target.session_id.clone()
                    }
                    AgentExecutionCommand::Compaction { context } => {
                        context.session = target.clone()
                    }
                }
                let start = offsets.get(&start).ok_or_else(conflict)?;
                let end = offsets.get(&end).ok_or_else(conflict)?;
                sqlx::query(
                "INSERT INTO turn_admissions(session_id,generation,turn_id,input_id,request_json,first_offset,last_offset)
                 VALUES (?,0,?,?,?,?,?)",
            )
            .bind(&target.session_id)
            .bind(turn)
            .bind(format!("fork-history:{start}"))
            .bind(encode(&command)?)
            .bind(start)
            .bind(end)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
            }
        }

        let copied_through = *offsets.get(&cutoff).ok_or_else(conflict)?;
        sqlx::query("UPDATE execution_events SET settled=1 WHERE session_id=? AND event_offset<=? AND settlement_json IS NOT NULL")
            .bind(&target.session_id).bind(copied_through).execute(&mut *tx).await.map_err(database_error)?;
        sqlx::query("UPDATE sessions SET memory_processed_until=? WHERE session_key=?")
            .bind(copied_through)
            .bind(&target.session_id)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;

        let mut anchors = anchors.into_iter();
        for (turn, last_sequence, metrics, previous_anchor, _) in checkpoints {
            let anchor = if previous_anchor.is_some() {
                Some(anchors.next().ok_or_else(conflict)?)
            } else {
                None
            };
            sqlx::query(
                "INSERT INTO turn_checkpoints(session_id,generation,turn_id,last_sequence,metrics_json,anchor_offset,anchor_bytes)
                 VALUES (?,0,?,?,?,?,?)",
            ).bind(&target.session_id).bind(turn).bind(last_sequence).bind(metrics)
                .bind(anchor.map(|range| range.offset)).bind(anchor.map(|range| range.bytes))
                .execute(&mut *tx).await.map_err(database_error)?;
        }
        store.commit_index(tx, gates).await?;
        Ok(copied_through)
    }
}

async fn ensure_forkable_source(
    conn: &mut sqlx::SqliteConnection,
    session_id: &str,
) -> TalosResult<()> {
    let is_child: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM child_sessions WHERE session_id = ?)")
            .bind(session_id)
            .fetch_one(&mut *conn)
            .await
            .map_err(database_error)?;
    if is_child {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Subagent child Sessions cannot be forked.",
        ));
    }
    let has_agents_table: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='agents')",
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(database_error)?;
    if has_agents_table {
        let bound_to_agent: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM agents WHERE conversation_session_id=?)",
        )
        .bind(session_id)
        .fetch_one(&mut *conn)
        .await
        .map_err(database_error)?;
        if bound_to_agent {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Fork is available for ordinary Provider Sessions only.",
            ));
        }
    }
    Ok(())
}
