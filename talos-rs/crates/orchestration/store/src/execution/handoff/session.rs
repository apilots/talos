use super::*;
use agent_protocol::{generated_pb_codecs as pb, harness_pb, SessionSettings, SessionStatistics};

pub(super) async fn import(
    tx: &mut Transaction<'_, Sqlite>,
    owner: &str,
    id: &str,
    data: &Value,
) -> TalosResult<()> {
    let user = text(data, "user")?;
    let agent = text(data, "agent")?;
    let generation = number(data, "generation")?;
    let conf: talos_types::SessionConf = decode(text(data, "conf")?)?;
    let environment: Option<talos_types::talos::TalosSessionEnvironment> =
        match text(data, "environment")? {
            "{}" => None,
            json => decode(json)?,
        };
    let usage: talos_types::SessionUsage = match text(data, "usage")? {
        "{}" => Default::default(),
        json => decode(json)?,
    };
    let settings = SessionSettings {
        model_selection: conf
            .model_selection
            .clone()
            .map(harness_pb::encode_model_selection),
        permission_mode: conf.user_permission_mode.map(pb::encode_permission_mode),
        current_directory: data["directory"].as_str().map(String::from),
        environment: environment
            .clone()
            .map(pb::encode_session_environment)
            .transpose()?,
    };
    // Legacy display statistics include completed Turns already present in the
    // owning journal. Retain only the messages the journal cannot reconstruct.
    let journal_messages: i64 = sqlx::query_scalar(
        "SELECT 2*COUNT(*) FROM execution_events e WHERE e.session_id=? AND e.generation=?
         AND e.event_kind='turnCompleted' AND EXISTS(SELECT 1 FROM execution_events u
         WHERE u.session_id=e.session_id AND u.generation=e.generation AND u.turn_id=e.turn_id
         AND u.event_kind='messageCompleted' AND u.message_role='user')",
    )
    .bind(id)
    .bind(generation)
    .fetch_one(&mut **tx)
    .await
    .map_err(database_error)?;
    let message_baseline = number(data, "count")?
        .saturating_sub(journal_messages)
        .max(0) as u64;
    let stats = SessionStatistics {
        tokens: Some(pb::encode_token_usage_infallible(usage.tokens)),
        context: usage.context.map(pb::encode_context_usage_infallible),
        message_count: message_baseline,
        created_at: number(data, "created")? as u64,
        last_activity: number(data, "activity")? as u64,
    };
    let encoded_settings = crate::execution::catalog::encode_session_settings(&settings)?;
    let encoded_stats = crate::execution::catalog::encode_initial_statistics(&stats)?;
    let result=sqlx::query("INSERT INTO sessions(session_key,user_id,agent_id,generation,title,pinned,settings,initial_statistics,registered)
        SELECT ?1,?2,?3,?4,COALESCE(NULLIF(?5,''),''),?6,?7,?8,0 WHERE NOT EXISTS(SELECT 1 FROM sessions WHERE session_key=?1 AND binding_json IS NOT NULL AND
          (retired=1 OR generation<>?4 OR json_extract(binding_json,'$.workspace.user_id')<>?2 OR json_extract(binding_json,'$.agent_id')<>?3))
        ON CONFLICT(session_key) DO UPDATE SET
          title=COALESCE(NULLIF(sessions.title,''),excluded.title),
          settings=COALESCE(sessions.settings,excluded.settings),
          initial_statistics=COALESCE(sessions.initial_statistics,excluded.initial_statistics)
        WHERE COALESCE(sessions.workspace_user_id,sessions.user_id)=?2 AND sessions.agent_id=?3 AND sessions.generation=?4")
        .bind(id).bind(user).bind(agent).bind(generation).bind(text(data,"title")?).bind(number(data,"pinned")?)
        .bind(encoded_settings).bind(encoded_stats).execute(&mut **tx).await.map_err(database_error)?;
    if result.rows_affected() != 1 {
        return Err(invalid());
    }
    let goals = rows(data, "goals")?;
    let loops = rows(data, "loops")?;
    if goals.is_empty() && loops.is_empty() {
        return Ok(());
    }
    let context = agent_protocol::AgentContext {
        session: AgentSessionContext::from_saved_ids(
            agent.into(),
            id.into(),
            text(data, "workspace")?.into(),
            user.into(),
        ),
        turn_id: String::new(),
        tree_identity: talos_types::SessionTreeIdentity::Primary,
        history_cursor: None,
        project_id: data["project"].as_str().map(String::from),
        working_directory: settings.current_directory.map(Into::into),
        environment,
        model: None,
        model_selection: conf.model_selection.ok_or_else(invalid)?,
        permission_mode: conf.user_permission_mode,
    };
    let claimed=sqlx::query("INSERT INTO automation_sessions(session_id,owner,context_json,remote,coordinator_id,imported)
        VALUES(?,?,?,?,'',1) ON CONFLICT(session_id) DO UPDATE SET imported=1 WHERE owner=excluded.owner AND imported=0")
        .bind(id).bind(owner).bind(encode(&context)?).bind(number(data,"remote")?).execute(&mut **tx).await.map_err(database_error)?;
    if claimed.rows_affected() != 1 {
        return Err(invalid());
    }
    for goal in goals {
        let body = encode(goal)?;
        let goal: talos_types::SessionGoal = decode(&body)?;
        sqlx::query("INSERT INTO automation_definitions(id,session_id,kind,body) VALUES(?,?,'goal',?) ON CONFLICT(id) DO NOTHING")
            .bind(goal.id).bind(id).bind(body).execute(&mut **tx).await.map_err(database_error)?;
    }
    for row in loops {
        let body = encode(&row["body"])?;
        let task: talos_types::SessionLoop = decode(&body)?;
        task.schedule.validate()?;
        sqlx::query("INSERT INTO automation_definitions(id,session_id,kind,body,activation_turn_id,activation_call_id,pending_turn_id,cleared)
            VALUES(?,?,'loop',?,?,?,?,?) ON CONFLICT(id) DO NOTHING")
            .bind(task.id).bind(id).bind(body).bind(row["activation"].as_str()).bind(row["call"].as_str()).bind(row["pending"].as_str())
            .bind(number(row,"cleared")?).execute(&mut **tx).await.map_err(database_error)?;
    }
    sqlx::query("UPDATE execution_events SET automation_pending=1 WHERE session_id=? AND json_extract(settlement_json,'$.type')='finished'
        AND turn_id IN (SELECT pending_turn_id FROM automation_definitions WHERE session_id=? AND cleared=0 AND status='active')")
        .bind(id).bind(id).execute(&mut **tx).await.map_err(database_error)?;
    Ok(())
}
