use super::*;

pub(super) async fn import(
    store: &WorkerExecutionStore,
    tx: &mut Transaction<'_, Sqlite>,
    kind: &str,
    id: &str,
    data: &Value,
) -> TalosResult<()> {
    let generation = number(data, "generation")?;
    // A notice can precede the first admission. As in session_timeline,
    // an execution binding always takes precedence over a display binding.
    let valid: bool = sqlx::query_scalar(
        "SELECT CASE WHEN s.binding_json IS NOT NULL THEN
            s.retired=0 AND s.generation=?2 AND json_extract(s.binding_json,'$.workspace.user_id')=?3
            AND json_extract(s.binding_json,'$.agent_id')=?4
            ELSE ?5 AND s.session_key IS NOT NULL
              AND (s.settings IS NOT NULL OR s.initial_statistics IS NOT NULL OR NULLIF(s.title,'') IS NOT NULL OR s.pinned<>0)
              AND COALESCE(s.workspace_user_id,s.user_id)=?3 AND s.agent_id=?4 AND s.generation=?2 END
         FROM (SELECT ?1 AS session_key) b LEFT JOIN sessions s USING(session_key)",
    )
    .bind(id)
    .bind(generation)
    .bind(text(data,"user")?)
    .bind(text(data,"agent")?)
    .bind(kind == "timeline")
    .fetch_one(&mut **tx)
    .await
    .map_err(database_error)?;
    if !valid {
        return Err(invalid());
    }
    match kind {
        "dream" => {
            let offset = data["offset"].as_i64().unwrap_or_default();
            if offset > 0 {
                let changed=sqlx::query("INSERT INTO dream_cursors(session_id,generation,formation_offset,covered_until_source_seq)
                    SELECT session_id,generation,formation_offset,? FROM dream_formations WHERE session_id=? AND generation=? AND formation_offset=?
                    ON CONFLICT(session_id) DO UPDATE SET formation_offset=MAX(formation_offset,excluded.formation_offset),
                    covered_until_source_seq=MAX(covered_until_source_seq,excluded.covered_until_source_seq) WHERE generation=excluded.generation")
                    .bind(number(data,"covered")?).bind(id).bind(generation).bind(offset).execute(&mut **tx).await.map_err(database_error)?;
                if changed.rows_affected() != 1 {
                    return Err(invalid());
                }
            }
            sqlx::query("UPDATE sessions SET dream_ready_offset=MAX(dream_ready_offset,?) WHERE session_key=?")
                .bind(number(data,"ready")?).bind(id).execute(&mut **tx).await.map_err(database_error)?;
        }
        "memory" => {
            // The old cursor identifies a public event. Translate only after
            // the matching generation's timeline batches have committed.
            let offset: i64 = sqlx::query_scalar(
                "SELECT worker_offset FROM timeline
                 WHERE session_id=? AND generation=? AND event_seq=? AND worker_offset IS NOT NULL",
            )
            .bind(id)
            .bind(generation)
            .bind(number(data, "memory")?)
            .fetch_optional(&mut **tx)
            .await
            .map_err(database_error)?
            .ok_or_else(invalid)?;
            sqlx::query("UPDATE sessions SET memory_processed_until=MAX(memory_processed_until,?) WHERE session_key=?")
                .bind(offset).bind(id).execute(&mut **tx).await.map_err(database_error)?;
        }
        "timeline" => {
            for row in rows(data, "rows")? {
                import_position(store, tx, id, generation, row).await?;
            }
        }
        "automation" => {
            for row in rows(data, "rows")? {
                let changed=sqlx::query("UPDATE turn_admissions SET activated_goal_json=COALESCE(activated_goal_json,?),
              loop_decision_json=COALESCE(loop_decision_json,?),accounted_tokens=MAX(accounted_tokens,?)
              WHERE session_id=? AND generation=? AND turn_id=? AND json_extract(request_json,'$.params.input.messageId')=?")
              .bind(text(row,"origin")?).bind(row["decision"].as_str()).bind(number(row,"tokens")?).bind(id).bind(generation)
              .bind(text(row,"turn")?).bind(text(row,"message")?).execute(&mut **tx).await.map_err(database_error)?;
                if changed.rows_affected() != 1 {
                    return Err(invalid());
                }
            }
        }
        _ => return Err(invalid()),
    }
    Ok(())
}

async fn import_position(
    store: &WorkerExecutionStore,
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    generation: i64,
    row: &Value,
) -> TalosResult<()> {
    let seq = number(row, "id")?;
    if !(1..1 << 50).contains(&seq) {
        return Err(invalid());
    }
    let turn = text(row, "turn")?;
    let at = number(row, "at")?;
    let changed =
        if !row["notice"].is_null() {
            let notice = encode(&row["notice"])?;
            let parsed: talos_agent_api::TimelineSystemNotice = decode(&notice)?;
            if parsed.identity.session_id != id || parsed.identity.turn_id != turn {
                return Err(invalid());
            }
            sqlx::query(
            "INSERT INTO timeline(session_id,generation,turn_id,event_seq,notice_json,persisted_at)
             VALUES(?,?,?,?,?,?) ON CONFLICT(event_seq) DO UPDATE SET event_seq=excluded.event_seq
             WHERE session_id=excluded.session_id AND generation=excluded.generation
               AND notice_json=excluded.notice_json AND turn_id=excluded.turn_id"
        ).bind(id).bind(generation).bind(turn).bind(seq).bind(notice).bind(at)
            .execute(&mut **tx).await
        } else {
            let sequence = number(row, "seq")?;
            let (offset, start, bytes): (i64, i64, i64) = sqlx::query_as(
                "SELECT event_offset,body_offset,body_bytes FROM execution_events
             WHERE session_id=? AND generation=? AND turn_id=? AND sequence=?",
            )
            .bind(id)
            .bind(generation)
            .bind(turn)
            .bind(sequence)
            .fetch_optional(&mut **tx)
            .await
            .map_err(database_error)?
            .ok_or_else(invalid)?;
            // Sequence alone cannot authorize discarding an unprojected event.
            if let Some(expected) = row["offset"].as_i64() {
                if offset != expected {
                    return Err(invalid());
                }
            } else {
                let original = &row["unmapped"];
                let event = store
                    .read_turn_event(
                        id,
                        generation as u64,
                        RecordRange {
                            offset: start,
                            bytes,
                        },
                    )
                    .await?;
                let payload: talos_agent_api::AgentEventPayload =
                    decode(text(original, "payload")?)?;
                if event.occurred_at != number(original, "occurredAt")? || event.payload != payload
                {
                    return Err(invalid());
                }
            }
            sqlx::query(
            "UPDATE timeline SET event_seq=?1,persisted_at=?2 WHERE session_id=?3 AND generation=?4
             AND turn_id=?5 AND worker_offset=?6 AND (event_seq>=1125899906842624 OR event_seq=?1)"
        ).bind(seq).bind(at).bind(id).bind(generation).bind(turn).bind(offset)
            .execute(&mut **tx).await
        }
        .map_err(database_error)?;
    if changed.rows_affected() != 1 {
        return Err(invalid());
    }
    Ok(())
}
