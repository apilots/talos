use super::*;
use talos_agent_api::PrimaryTurnOutcomeNotice;

pub struct Terminal<'a> {
    pub session: &'a str,
    pub generation: u64,
    pub turn: &'a str,
    pub offset: i64,
    pub agent: &'a str,
    pub request: &'a str,
    pub at: i64,
}

pub enum Action {
    Assign {
        objective: String,
        project: Option<String>,
    },
    Continue {
        work: String,
        revision: u64,
        objective: String,
    },
    Send {
        recipient: String,
        text: String,
        purpose: &'static str,
    },
    Finish(String),
}

impl SqliteExecutionStore {
    pub async fn agent_request(
        &self,
        session: &str,
        generation: u64,
        turn: &str,
    ) -> TalosResult<Option<String>> {
        sqlx::query_scalar(
            "SELECT request_id FROM agent_operations WHERE target_session=? AND target_generation=?
             AND admitted_turn=? ORDER BY revision DESC LIMIT 1",
        )
        .bind(session)
        .bind(generation as i64)
        .bind(turn)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)
    }

    /// A public notice and every operation derive from one committed terminal effect.
    pub async fn commit_agent_terminal(
        &self,
        fact: &Terminal<'_>,
        notice: Option<&PrimaryTurnOutcomeNotice>,
        actions: Vec<Action>,
    ) -> TalosResult<Option<PrimaryTurnOutcomeNotice>> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let inserted = sqlx::query(
            "INSERT INTO agent_decisions(source_offset, request_id, public_outcome)
             SELECT e.event_offset,?,? FROM execution_events e JOIN sessions s
             ON e.session_id=s.session_key AND e.generation=s.generation
             JOIN agent_session_roots r ON r.session_id=s.session_key
             WHERE e.event_offset=? AND s.session_key=? AND e.generation=? AND e.turn_id=?
               AND r.agent_id=? AND r.writable AND NOT s.retired AND e.settled=0
               AND json_extract(e.settlement_json,'$.type')='finished'
             ON CONFLICT(source_offset) DO NOTHING",
        )
        .bind(fact.request)
        .bind(notice.map(super::super::encode).transpose()?)
        .bind(fact.offset)
        .bind(fact.session)
        .bind(fact.generation as i64)
        .bind(fact.turn)
        .bind(fact.agent)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
        if inserted.rows_affected() == 0 {
            let saved: Option<String> = sqlx::query_scalar(
                "SELECT d.public_outcome FROM agent_decisions d JOIN execution_events e ON e.event_offset=d.source_offset
                 JOIN sessions s ON s.session_key=e.session_id AND s.generation=e.generation
                 WHERE d.source_offset=? AND s.session_key=? AND s.generation=? AND e.turn_id=?",
            ).bind(fact.offset).bind(fact.session).bind(fact.generation as i64).bind(fact.turn)
                .fetch_optional(&mut *tx).await.map_err(database_error)?.ok_or_else(conflict)?;
            return saved.as_deref().map(super::super::decode).transpose();
        }
        for (index, action) in actions.into_iter().enumerate() {
            let id = format!("agent_{}_{}", fact.offset, index);
            match action {
                Action::Assign { objective, project } => {
                    let root = uuid::Uuid::now_v7().to_string();
                    sqlx::query("INSERT INTO agent_work(work_id, owner_id, request_id, current_root, project_id, objective, updated_at)
                        VALUES(?,?,?,?,?,?,?)").bind(&id).bind(fact.agent).bind(fact.request).bind(&root)
                        .bind(&project).bind(&objective).bind(fact.at).execute(&mut *tx).await.map_err(database_error)?;
                    reserve_root(&mut tx, &root, &id, fact.agent).await?;
                    enqueue(
                        &mut tx,
                        fact,
                        &id,
                        fact.agent,
                        "work",
                        fact.request,
                        &objective,
                        Some((&id, 1)),
                    )
                    .await?;
                }
                Action::Continue {
                    work,
                    revision,
                    objective,
                } => {
                    let changed: Option<Option<String>> = sqlx::query_scalar(
                        "UPDATE agent_work SET revision=revision+1, objective=?,request_id=?,updated_at=?,outcome=NULL
                         WHERE work_id=? AND owner_id=? AND revision=? RETURNING current_root",
                    ).bind(&objective).bind(fact.request).bind(fact.at).bind(&work).bind(fact.agent)
                        .bind(revision as i64).fetch_optional(&mut *tx).await.map_err(database_error)?;
                    if changed.ok_or_else(conflict)?.is_none() {
                        let root = uuid::Uuid::now_v7().to_string();
                        reserve_root(&mut tx, &root, &work, fact.agent).await?;
                        sqlx::query("UPDATE agent_work SET current_root=? WHERE work_id=?")
                            .bind(root)
                            .bind(&work)
                            .execute(&mut *tx)
                            .await
                            .map_err(database_error)?;
                    }
                    sqlx::query("UPDATE agent_operations SET state='replaced' WHERE work_id=? AND state IN ('pending','admitted')")
                        .bind(&work).execute(&mut *tx).await.map_err(database_error)?;
                    enqueue(
                        &mut tx,
                        fact,
                        &id,
                        fact.agent,
                        "work",
                        fact.request,
                        &objective,
                        Some((&work, revision as i64 + 1)),
                    )
                    .await?;
                }
                Action::Send {
                    recipient,
                    text,
                    purpose,
                } => {
                    // A question travels on the existing branch. Only its immediate
                    // requester can answer it. Updates are evidence, not new Turns.
                    let request = match purpose {
                        "request" => id.as_str(),
                        "update" => {
                            sqlx::query("UPDATE agent_operations SET result=? WHERE operation_id=?
                                AND sender=? AND recipient=? AND purpose='request' AND state='admitted'")
                                .bind(text).bind(fact.request).bind(recipient).bind(fact.agent)
                                .execute(&mut *tx).await.map_err(database_error)?;
                            continue;
                        }
                        "answer" => {
                            let allowed:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM agent_operations
                                 WHERE request_id=? AND sender=? AND recipient=? AND purpose='clarification'
                                   AND state='admitted' AND admitted_turn=? AND target_session=?)")
                                .bind(fact.request).bind(&recipient).bind(fact.agent).bind(fact.turn).bind(fact.session)
                                .fetch_one(&mut *tx).await.map_err(database_error)?;
                            if !allowed {
                                return Err(TalosError::authorization_denied());
                            }
                            fact.request
                        }
                        "clarification" => fact.request,
                        _ => return Err(TalosError::authorization_denied()),
                    };
                    enqueue(
                        &mut tx, fact, &id, &recipient, purpose, request, &text, None,
                    )
                    .await?;
                }
                Action::Finish(result) => {
                    let branch: Option<String> = if notice.is_some() {
                        Some(fact.request.to_owned())
                    } else {
                        sqlx::query_scalar("SELECT operation_id FROM agent_operations WHERE target_session=?
                            AND target_generation=? AND admitted_turn=? AND purpose='work' AND state='admitted'")
                            .bind(fact.session).bind(fact.generation as i64).bind(fact.turn)
                            .fetch_optional(&mut *tx).await.map_err(database_error)?
                    };
                    if let Some(branch) = branch {
                        finish_branch(&mut tx, fact, &branch, &result).await?;
                    }
                }
            }
        }
        sqlx::query("UPDATE agent_operations SET state='completed' WHERE target_session=? AND target_generation=?
            AND admitted_turn=? AND state='admitted' AND purpose NOT IN ('request','work')")
            .bind(fact.session).bind(fact.generation as i64).bind(fact.turn)
            .execute(&mut *tx).await.map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok(notice.cloned())
    }
}

async fn reserve_root(
    tx: &mut Transaction<'_, Sqlite>,
    root: &str,
    work: &str,
    agent: &str,
) -> TalosResult<()> {
    sqlx::query("INSERT INTO agent_work_roots(session_id,work_id,agent_id) VALUES(?,?,?)")
        .bind(root)
        .bind(work)
        .bind(agent)
        .execute(&mut **tx)
        .await
        .map_err(database_error)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn enqueue(
    tx: &mut Transaction<'_, Sqlite>,
    fact: &Terminal<'_>,
    id: &str,
    recipient: &str,
    purpose: &str,
    request: &str,
    text: &str,
    work: Option<(&str, i64)>,
) -> TalosResult<()> {
    let result=sqlx::query(
        "INSERT INTO agent_operations(operation_id, source_offset, sender, recipient, purpose, request_id,
         target_session, target_generation, work_id, revision, brief, created_at)
         SELECT ?,?,a.agent_id,b.agent_id,?,?,COALESCE(w.current_root,b.conversation_session_id),
                COALESCE(t.generation,0),w.work_id,?,?,?
         FROM agents a JOIN agents b ON a.user_id=b.user_id
         LEFT JOIN agent_work w ON w.work_id=? AND w.owner_id=b.agent_id
         LEFT JOIN sessions t ON t.session_key=COALESCE(w.current_root,b.conversation_session_id)
         WHERE a.agent_id=? AND b.agent_id=? AND NOT a.pending AND NOT b.pending AND NOT a.retired AND NOT b.retired
           AND (a.agent_id=b.agent_id OR (a.team_id=b.team_id AND a.user_id<>'')) AND b.conversation_session_id IS NOT NULL",
    ).bind(id).bind(fact.offset).bind(purpose).bind(request).bind(work.map_or(0,|(_,v)|v))
        .bind(text).bind(fact.at).bind(work.map(|(id,_)|id)).bind(fact.agent).bind(recipient)
        .execute(&mut **tx).await.map_err(database_error)?;
    if result.rows_affected() != 1 {
        return Err(TalosError::authorization_denied());
    }
    Ok(())
}

async fn finish_branch(
    tx: &mut Transaction<'_, Sqlite>,
    fact: &Terminal<'_>,
    id: &str,
    result: &str,
) -> TalosResult<()> {
    let row: Option<(i64,String,Option<String>,i64)> = sqlx::query_as(
        "UPDATE agent_operations SET state='completed',result=? WHERE operation_id=? AND recipient=?
         AND state='admitted' AND purpose IN ('work','request')
         RETURNING source_offset,sender,work_id,revision",
    ).bind(result).bind(id).bind(fact.agent).fetch_optional(&mut **tx).await.map_err(database_error)?;
    let Some((group, owner, work, revision)) = row else {
        return Ok(());
    };
    if let Some(work) = work {
        sqlx::query("UPDATE agent_work SET outcome=?,updated_at=? WHERE work_id=? AND revision=?")
            .bind(result)
            .bind(fact.at)
            .bind(work)
            .bind(revision)
            .execute(&mut **tx)
            .await
            .map_err(database_error)?;
    }
    let request: Option<String>=sqlx::query_scalar(
        "SELECT d.request_id FROM agent_decisions d JOIN execution_events e ON e.event_offset=d.source_offset
         JOIN sessions s ON s.session_key=e.session_id AND s.generation=e.generation
         WHERE d.source_offset=? AND NOT EXISTS(SELECT 1 FROM agent_operations WHERE source_offset=d.source_offset
              AND purpose IN ('work','request') AND state IN ('pending','admitted'))",
    ).bind(group).fetch_optional(&mut **tx).await.map_err(database_error)?;
    let Some(request) = request else {
        return Ok(());
    };
    let results: Vec<(String, String)> = sqlx::query_as(
        "SELECT recipient,result FROM agent_operations
        WHERE source_offset=? AND result IS NOT NULL ORDER BY operation_id",
    )
    .bind(group)
    .fetch_all(&mut **tx)
    .await
    .map_err(database_error)?;
    let summary = super::super::encode(&results)?;
    enqueue(
        tx,
        fact,
        &format!("return_{group}"),
        &owner,
        "return",
        &request,
        &summary,
        None,
    )
    .await
}
