//! Import immutable legacy accounting and delivery boundaries without replacing Worker facts.
use super::*;

pub(super) async fn profile(tx: &mut Transaction<'_, Sqlite>, data: &Value) -> TalosResult<()> {
    sqlx::query("INSERT INTO turn_usage(user_id,usage_kind,session_id,turn_id,last_request_id,model_provider,model_id,input_tokens,output_tokens,total_tokens,reasoning_tokens,cache_creation_input_tokens,cache_read_input_tokens,usage_available,finalized,usage_date,timezone,completed_at_ms) SELECT ?,json_extract(value,'$.usage_kind'),json_extract(value,'$.session_id'),json_extract(value,'$.turn_id'),json_extract(value,'$.last_request_id'),json_extract(value,'$.model_provider'),json_extract(value,'$.model_id'),json_extract(value,'$.input_tokens'),json_extract(value,'$.output_tokens'),json_extract(value,'$.total_tokens'),json_extract(value,'$.reasoning_tokens'),json_extract(value,'$.cache_creation_input_tokens'),json_extract(value,'$.cache_read_input_tokens'),json_extract(value,'$.usage_available'),json_extract(value,'$.finalized'),json_extract(value,'$.usage_date'),json_extract(value,'$.timezone'),json_extract(value,'$.completed_at_ms') FROM json_each(?) WHERE true ON CONFLICT DO NOTHING")
        .bind(text(data, "user")?).bind(encode(&data["rows"])?).execute(&mut **tx).await.map_err(database_error)?;
    Ok(())
}

pub(super) async fn authority(
    store: &WorkerExecutionStore,
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    data: &Value,
) -> TalosResult<()> {
    let generation = number(data, "generation")?;
    let current: Option<(i64, String, bool)> = sqlx::query_as(
        "SELECT generation,binding_json,retired FROM sessions WHERE session_key=? AND binding_json IS NOT NULL",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(database_error)?;
    if let Some((current, binding, retired)) = &current {
        let binding: AgentSessionContext = decode(binding)?;
        if binding.workspace.user_id != text(data, "user")?
            || binding.agent_id != text(data, "agent")?
        {
            return Err(invalid());
        }
        // A successful clear or retirement on the Worker fences every older boundary.
        if *retired || *current > generation {
            return Ok(());
        }
        if *current != generation {
            return Err(invalid());
        }
    } else if generation != 0
        || number(data, "fork")? != 0
        || number(data, "delivered")? != 0
        || !rows(data, "pending")?.is_empty()
    {
        return Err(invalid());
    }
    let delivered = number(data, "delivered")?;
    // The copied prefix belongs to the parent even if delivery was interrupted.
    let cutoff = if generation == 0 {
        number(data, "fork")?
    } else {
        0
    };
    if cutoff > 0 {
        let turn: Option<String> = sqlx::query_scalar("SELECT turn_id FROM execution_events WHERE session_id=? AND generation=0 AND event_offset=? AND json_extract(settlement_json,'$.type')='finished'")
                .bind(id).bind(cutoff).fetch_optional(&mut **tx).await.map_err(database_error)?;
        let turn = turn.ok_or_else(invalid)?;
        sqlx::query("UPDATE execution_events SET settled=1 WHERE session_id=? AND generation=0 AND event_offset<=? AND settlement_json IS NOT NULL")
                .bind(id).bind(cutoff).execute(&mut **tx).await.map_err(database_error)?;
        sqlx::query("UPDATE sessions SET forked_at_turn_id=COALESCE(forked_at_turn_id,?) WHERE session_key=?")
                .bind(turn).bind(id).execute(&mut **tx).await.map_err(database_error)?;
    }
    for receipt in rows(data, "pending")? {
        if number(receipt, "generation")? != generation
            || (cutoff > 0 && number(receipt, "offset")? <= cutoff)
        {
            continue;
        }
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM execution_events WHERE session_id=? AND generation=? AND event_offset=? AND turn_id=? AND settlement_json IS NOT NULL)")
            .bind(id).bind(generation).bind(number(receipt,"offset")?).bind(text(receipt,"turn")?)
            .fetch_one(&mut **tx).await.map_err(database_error)?;
        if !exists {
            return Err(invalid());
        }
        let (binding, start, bytes, settlement): (String, i64, i64, String) = sqlx::query_as(
            "SELECT s.binding_json,e.body_offset,e.body_bytes,e.settlement_json FROM sessions s JOIN execution_events e ON e.session_id=s.session_key
             WHERE e.session_id=? AND e.generation=? AND e.event_offset=?",
        ).bind(id).bind(generation).bind(number(receipt,"offset")?).fetch_one(&mut **tx).await.map_err(database_error)?;
        let event = store
            .read_turn_event(
                id,
                generation as u64,
                super::super::turn::RecordRange {
                    offset: start,
                    bytes,
                },
            )
            .await?;
        store
            .settle_usage(
                tx,
                &decode(&binding)?,
                (generation as u64, number(receipt, "offset")?),
                &event,
                &decode(&settlement)?,
            )
            .await?;
    }
    if current.is_some() {
        let max_offset: i64 = sqlx::query_scalar("SELECT coalesce(MAX(event_offset),0) FROM execution_events WHERE session_id=? AND generation=?")
            .bind(id).bind(generation).fetch_one(&mut **tx).await.map_err(database_error)?;
        if delivered > max_offset {
            return Err(invalid());
        }
        sqlx::query("UPDATE sessions SET delivered_offset=MAX(delivered_offset,?) WHERE session_key=? AND generation=?")
            .bind(delivered).bind(id).bind(generation).execute(&mut **tx).await.map_err(database_error)?;
        sqlx::query("UPDATE execution_events SET settled=1 WHERE session_id=? AND generation=? AND event_offset<=? AND settlement_json IS NOT NULL AND NOT EXISTS(SELECT 1 FROM json_each(?) r WHERE json_extract(r.value,'$.generation')=execution_events.generation AND json_extract(r.value,'$.offset')=execution_events.event_offset)")
            .bind(id).bind(generation).bind(delivered).bind(encode(&data["pending"])?).execute(&mut **tx).await.map_err(database_error)?;
    }
    // Imported aggregate messages are only the amount absent from the journal
    // already delivered to the old product. Later Worker completions add normally.
    let legacy: i64 = rows(data, "messages")?
        .iter()
        .map(|row| number(row, "messages"))
        .collect::<TalosResult<Vec<_>>>()?
        .into_iter()
        .sum();
    let reconstructed: i64 = sqlx::query_scalar("SELECT 2*COUNT(*) FROM execution_events e WHERE e.session_id=? AND e.generation=? AND e.event_offset<=? AND e.event_kind='turnCompleted' AND EXISTS(SELECT 1 FROM execution_events u WHERE u.session_id=e.session_id AND u.generation=e.generation AND u.turn_id=e.turn_id AND u.event_kind='messageCompleted' AND u.message_role='user')")
        .bind(id).bind(generation).bind(delivered).fetch_one(&mut **tx).await.map_err(database_error)?;
    let baseline = legacy.saturating_sub(reconstructed).max(0) as u64;
    let initial: Option<Option<String>> = sqlx::query_scalar(
        "SELECT initial_statistics FROM sessions
         WHERE session_key=? AND generation=? AND COALESCE(workspace_user_id,user_id)=? AND agent_id=?
           AND (settings IS NOT NULL OR initial_statistics IS NOT NULL OR registered=1 OR NULLIF(title,'') IS NOT NULL OR pinned<>0)",
    )
        .bind(id).bind(generation).bind(text(data,"user")?).bind(text(data,"agent")?).fetch_optional(&mut **tx).await.map_err(database_error)?;
    if let Some(initial) = initial {
        let mut stats = crate::execution::catalog::initial_statistics(initial)?;
        stats.message_count = baseline;
        sqlx::query(
            "UPDATE sessions SET initial_statistics=? WHERE session_key=? AND generation=?",
        )
        .bind(crate::execution::catalog::encode_initial_statistics(
            &stats,
        )?)
        .bind(id)
        .bind(generation)
        .execute(&mut **tx)
        .await
        .map_err(database_error)?;
    } else if baseline > 0 {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod tests;
