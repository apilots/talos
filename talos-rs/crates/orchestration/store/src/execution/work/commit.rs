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
        title: Option<String>,
        file_ids: Vec<String>,
        objective: String,
        project: Option<String>,
    },
    Continue {
        file_ids: Vec<String>,
        work: String,
        revision: u64,
        objective: String,
    },
    Send {
        file_ids: Vec<String>,
        recipient: String,
        review: Option<(String, u64)>,
        text: String,
        purpose: &'static str,
    },
    Finish(String, Vec<String>),
    Fail(&'static str),
}

impl SqliteExecutionStore {
    /// Resolve both identities from admission, never from the model decision.
    pub async fn agent_turn_origin(
        &self,
        session: &str,
        generation: u64,
        turn: &str,
    ) -> TalosResult<(Option<String>, bool)> {
        sqlx::query_as(
            "SELECT (SELECT request_id FROM agent_operations WHERE target_session=?1 AND target_generation=?2
             AND admitted_turn=?3 ORDER BY revision DESC LIMIT 1),
             EXISTS(SELECT 1 FROM primary_user_inputs WHERE session_id=?1 AND generation=?2 AND turn_id=?3)",
        )
        .bind(session)
        .bind(generation as i64)
        .bind(turn)
        .fetch_one(&self.pool)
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
        let stopped: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM agent_operations
            WHERE target_session=? AND target_generation=? AND admitted_turn=? AND state IN ('stopped','detached','failed')
              AND request_id=?)",
        )
        .bind(fact.session)
        .bind(fact.generation as i64)
        .bind(fact.turn)
        .bind(fact.request)
        .fetch_one(&mut *tx)
        .await
        .map_err(database_error)?;
        if stopped {
            let cancelled = notice.cloned().map(|mut saved| {
                saved.kind = talos_agent_api::PrimaryTurnOutcomeKind::Stopped;
                saved.text = None;
                saved.file_ids = None;
                saved.error = None;
                saved.agent_ids.clear();
                saved
            });
            sqlx::query("UPDATE agent_decisions SET public_outcome=? WHERE source_offset=?")
                .bind(cancelled.as_ref().map(super::super::encode).transpose()?)
                .bind(fact.offset)
                .execute(&mut *tx)
                .await
                .map_err(database_error)?;
            tx.commit().await.map_err(database_error)?;
            return Ok(cancelled);
        }
        for (index, action) in actions.into_iter().enumerate() {
            let id = format!("agent_{}_{}", fact.offset, index);
            match action {
                Action::Assign {
                    title,
                    objective,
                    project,
                    file_ids,
                } => {
                    let root = uuid::Uuid::now_v7().to_string();
                    sqlx::query("INSERT INTO agent_work(work_id, owner_id, request_id, current_root, project_id, title, objective, updated_at)
                        VALUES(?,?,?,?,?,?,?,?)").bind(&id).bind(fact.agent).bind(fact.request).bind(&root)
                        .bind(&project).bind(title).bind(&objective).bind(fact.at).execute(&mut *tx).await.map_err(database_error)?;
                    reserve_root(&mut tx, &root, &id, fact.agent).await?;
                    enqueue(
                        &mut tx,
                        fact,
                        &id,
                        fact.agent,
                        "work",
                        fact.request,
                        &objective,
                        &file_ids,
                        Some((&id, 1)),
                    )
                    .await?;
                }
                Action::Continue {
                    file_ids,
                    work,
                    revision,
                    objective,
                } => {
                    let changed: Option<Option<String>> = sqlx::query_scalar(
                        "UPDATE agent_work SET revision=revision+1, objective=?,request_id=?,updated_at=?,outcome=NULL
                         WHERE work_id=? AND owner_id=? AND revision=?
                           AND NOT EXISTS (SELECT 1 FROM agent_operations original
                             WHERE original.operation_id=agent_work.request_id AND original.purpose='request'
                               AND original.state='admitted' AND original.operation_id<>?)
                           AND NOT EXISTS (SELECT 1 FROM automation_definitions
                             WHERE session_id=? AND pending_turn_id=agent_work.request_id AND pending_turn_id<>?
                               AND cleared=0 AND status='active')
                         RETURNING current_root",
                    ).bind(&objective).bind(fact.request).bind(fact.at).bind(&work).bind(fact.agent)
                        .bind(revision as i64).bind(fact.request).bind(fact.session).bind(fact.request).fetch_optional(&mut *tx).await.map_err(database_error)?;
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
                    // A user correction can overtake a queued join. Refresh only unclaimed
                    // returns and invalidate any delivery read before this transaction.
                    // A completed branch may still be waiting for its siblings or for
                    // Primary admission. Keep already claimed returns immutable.
                    sqlx::query(
                        "UPDATE agent_operations AS o SET state='replaced'
                         WHERE o.work_id=? AND o.revision=? AND o.state IN ('completed','failed')
                           AND NOT EXISTS (SELECT 1 FROM agent_operations j
                             WHERE j.operation_id='return_'||o.source_offset AND j.state<>'pending')",
                    )
                    .bind(&work)
                    .bind(revision as i64)
                    .execute(&mut *tx)
                    .await
                    .map_err(database_error)?;
                    let groups: Vec<i64> = sqlx::query_scalar(
                        "SELECT DISTINCT r.source_offset FROM agent_operations r
                         JOIN agent_operations j ON j.operation_id='return_'||r.source_offset
                         WHERE (r.review_work_id=?1 OR r.work_id=?1)
                           AND r.revision=?2 AND j.state='pending'",
                    )
                    .bind(&work)
                    .bind(revision as i64)
                    .fetch_all(&mut *tx)
                    .await
                    .map_err(database_error)?;
                    for group in groups {
                        let (summary, files) = group_summary(&mut tx, group).await?;
                        sqlx::query(
                            "UPDATE agent_operations SET brief=?,file_ids=?,revision=revision+1,
                             state=CASE WHEN EXISTS (SELECT 1 FROM agent_operations
                               WHERE source_offset=? AND purpose IN ('work','request')
                                 AND state IN ('completed','failed')) THEN 'pending' ELSE 'replaced' END
                             WHERE operation_id=? AND state='pending'",
                        )
                        .bind(summary)
                        .bind(files)
                        .bind(group)
                        .bind(format!("return_{group}"))
                        .execute(&mut *tx)
                        .await
                        .map_err(database_error)?;
                    }
                    let previous: Vec<i64> = sqlx::query_scalar("UPDATE agent_operations SET state='replaced'
                        WHERE work_id=? AND state IN ('pending','admitted') RETURNING source_offset")
                        .bind(&work).fetch_all(&mut *tx).await.map_err(database_error)?;
                    for group in previous {
                        join_group(&mut tx, group, fact.agent, fact.at).await?;
                    }
                    enqueue(
                        &mut tx,
                        fact,
                        &id,
                        fact.agent,
                        "work",
                        fact.request,
                        &objective,
                        &file_ids,
                        Some((&work, revision as i64 + 1)),
                    )
                    .await?;
                }
                Action::Send {
                    file_ids,
                    recipient,
                    review,
                    text,
                    purpose,
                } => {
                    if review.is_some() && (purpose != "request" || recipient == fact.agent) {
                        return Err(TalosError::authorization_denied());
                    }
                    // A question travels on the existing branch. Only its immediate
                    // requester can answer it. Updates are evidence, not new Turns.
                    let request = match purpose {
                        "request" => id.as_str(),
                        "update" => {
                            // Record a progress message without waking the requester.
                            sqlx::query("INSERT INTO agent_operations(operation_id,source_offset,sender,recipient,
                                purpose,request_id,target_session,target_generation,revision,brief,state,created_at)
                                SELECT ?,?,recipient,sender,'update',operation_id,a.conversation_session_id,s.generation,0,?,'completed',?
                                FROM agent_operations o JOIN agents a ON a.agent_id=o.sender
                                JOIN sessions s ON s.session_key=a.conversation_session_id
                                WHERE o.operation_id=? AND o.sender=? AND o.recipient=?
                                  AND o.purpose='request' AND o.state='admitted'")
                                .bind(&id).bind(fact.offset)
                                .bind(text).bind(fact.at).bind(fact.request).bind(recipient).bind(fact.agent)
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
                        &mut tx, fact, &id, &recipient, purpose, request, &text, &file_ids, None,
                    )
                    .await?;
                    if let Some((work, revision)) = review {
                        let bound = sqlx::query(
                            "UPDATE agent_operations SET review_work_id=?1,revision=?2,
                             brief=json_object('review',json_object('workId',?1,'revision',?2),'text',brief)
                             WHERE operation_id=?3 AND EXISTS(
                               SELECT 1 FROM agent_work WHERE work_id=?1 AND revision=?2
                                 AND owner_id=?4 AND outcome IS NOT NULL)",
                        ).bind(work).bind(revision as i64).bind(id).bind(fact.agent)
                            .execute(&mut *tx).await.map_err(database_error)?;
                        if bound.rows_affected() != 1 {
                            return Err(conflict());
                        }
                    }
                }
                Action::Finish(result, file_ids) => {
                    finish_branch(&mut tx, fact, notice.is_some(), Ok((&result, &file_ids)))
                        .await?;
                }
                Action::Fail(reason) => {
                    finish_branch(&mut tx, fact, notice.is_some(), Err(reason)).await?;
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
    file_ids: &[String],
    work: Option<(&str, i64)>,
) -> TalosResult<()> {
    let result=sqlx::query(
        "INSERT INTO agent_operations(operation_id, source_offset, sender, recipient, purpose, request_id,
         target_session, target_generation, work_id, revision, brief, file_ids, created_at)
         SELECT ?,?,a.agent_id,b.agent_id,?,?,COALESCE(w.current_root,b.conversation_session_id),
                COALESCE(t.generation,0),w.work_id,?,?,?,?
         FROM agents a JOIN agents b ON a.user_id=b.user_id
         LEFT JOIN agent_work w ON w.work_id=? AND w.owner_id=b.agent_id
         LEFT JOIN sessions t ON t.session_key=COALESCE(w.current_root,b.conversation_session_id)
         WHERE a.agent_id=? AND b.agent_id=? AND NOT a.retired AND NOT b.retired
           AND (a.agent_id=b.agent_id OR (a.team_id=b.team_id AND a.user_id<>'')) AND b.conversation_session_id IS NOT NULL",
    ).bind(id).bind(fact.offset).bind(purpose).bind(request).bind(work.map_or(0,|(_,v)|v))
        .bind(text).bind(encode_files(file_ids)?).bind(fact.at).bind(work.map(|(id,_)|id)).bind(fact.agent).bind(recipient)
        .execute(&mut **tx).await.map_err(database_error)?;
    if result.rows_affected() != 1 {
        return Err(TalosError::authorization_denied());
    }
    Ok(())
}

fn encode_files(ids: &[String]) -> TalosResult<Option<String>> {
    (!ids.is_empty())
        .then(|| super::super::encode(&ids))
        .transpose()
}

async fn finish_branch(
    tx: &mut Transaction<'_, Sqlite>,
    fact: &Terminal<'_>,
    peer: bool,
    outcome: Result<(&str, &[String]), &str>,
) -> TalosResult<()> {
    let (state, result, files) = match outcome {
        Ok((text, ids)) => ("completed", text, encode_files(ids)?),
        Err(reason) => ("failed", reason, None),
    };
    let row: Option<(i64, String, Option<String>, i64)> = sqlx::query_as(
        "UPDATE agent_operations SET state=?,result=?,
         file_ids=CASE WHEN review_work_id IS NULL THEN ? END WHERE recipient=? AND state='admitted'
         AND operation_id=CASE WHEN ? THEN ? ELSE (
           SELECT operation_id FROM agent_operations WHERE target_session=? AND target_generation=?
             AND admitted_turn=? AND purpose='work' AND state='admitted'
         ) END AND purpose IN ('work','request')
         RETURNING source_offset,sender,work_id,revision",
    )
    .bind(state)
    .bind(result)
    .bind(files)
    .bind(fact.agent)
    .bind(peer)
    .bind(fact.request)
    .bind(fact.session)
    .bind(fact.generation as i64)
    .bind(fact.turn)
    .fetch_optional(&mut **tx)
    .await
    .map_err(database_error)?;
    let Some((group, owner, work, revision)) = row else {
        return Ok(());
    };
    if let Some(work) = work {
        sqlx::query("UPDATE agent_work SET outcome=?,updated_at=? WHERE work_id=? AND revision=?")
            .bind(outcome.ok().map(|(text, _)| text))
            .bind(fact.at)
            .bind(work)
            .bind(revision)
            .execute(&mut **tx)
            .await
            .map_err(database_error)?;
    }
    join_group(tx, group, &owner, fact.at).await
}

async fn group_summary(
    tx: &mut Transaction<'_, Sqlite>,
    group: i64,
) -> TalosResult<(String, Option<String>)> {
    // Keep model text inside a string, separate from the authoritative branch state.
    let summary = sqlx::query_scalar(
        "SELECT json_group_array(json(item)) FROM (
         SELECT json_object('agentId',o.recipient,'status',CASE WHEN o.review_work_id IS NOT NULL
            AND w.work_id IS NULL AND o.state='completed' THEN 'failed' ELSE o.state END,
            'review',CASE WHEN o.review_work_id IS NOT NULL THEN
                json_object('workId',o.review_work_id,'revision',o.revision) END,
            'result',CASE WHEN o.state='stopped' THEN 'Cancelled.'
              WHEN o.review_work_id IS NULL OR w.work_id IS NOT NULL OR o.state='failed' THEN o.result
              ELSE 'Revision changed. Fresh review required.' END) AS item
         FROM agent_operations o LEFT JOIN agent_work w ON w.work_id=o.review_work_id
           AND w.revision=o.revision AND w.owner_id=o.sender
         WHERE o.source_offset=? AND o.purpose IN ('work','request')
           AND (o.state='stopped' OR (o.state IN ('completed','failed') AND o.result IS NOT NULL))
         ORDER BY o.operation_id)",
    )
    .bind(group)
    .fetch_one(&mut **tx)
    .await
    .map_err(database_error)?;
    // Only selected results travel back. Pending input files and review evidence
    // are never inherited by the requester as deliverables.
    let files = sqlx::query_scalar(
        "SELECT NULLIF(json_group_array(file_id),'[]') FROM (
            SELECT DISTINCT f.value AS file_id FROM agent_operations o
            JOIN json_each(o.file_ids) f LEFT JOIN agent_work w ON w.work_id=o.work_id
            WHERE o.source_offset=? AND o.state='completed' AND o.review_work_id IS NULL
              AND (o.purpose='request' OR (o.purpose='work' AND w.owner_id=o.sender AND w.revision=o.revision))
            ORDER BY file_id)",
    )
    .bind(group)
    .fetch_one(&mut **tx)
    .await
    .map_err(database_error)?;
    Ok((summary, files))
}

pub(super) async fn join_group(
    tx: &mut Transaction<'_, Sqlite>,
    group: i64,
    owner: &str,
    at: i64,
) -> TalosResult<()> {
    let request: Option<String>=sqlx::query_scalar(
        "SELECT d.request_id FROM agent_decisions d JOIN execution_events e ON e.event_offset=d.source_offset
         JOIN sessions s ON s.session_key=e.session_id AND s.generation=e.generation
         WHERE d.source_offset=? AND EXISTS(SELECT 1 FROM agent_operations WHERE source_offset=d.source_offset
              AND purpose IN ('work','request') AND state IN ('completed','failed'))
            AND NOT EXISTS(SELECT 1 FROM agent_operations WHERE source_offset=d.source_offset
              AND purpose IN ('work','request') AND state IN ('pending','admitted','detached'))",
    ).bind(group).fetch_optional(&mut **tx).await.map_err(database_error)?;
    let Some(request) = request else {
        return Ok(());
    };
    let (summary, files) = group_summary(tx, group).await?;
    // Each result retains its sender. A join is the owner's own decision input,
    // never authority for one peer to speak on behalf of its siblings.
    sqlx::query("INSERT INTO agent_operations(operation_id,source_offset,sender,recipient,purpose,request_id,
        target_session,target_generation,revision,brief,file_ids,created_at)
        SELECT ?,?,a.agent_id,a.agent_id,'return',?,s.session_key,s.generation,0,?,?,?
        FROM agents a JOIN sessions s ON s.session_key=a.conversation_session_id
        WHERE a.agent_id=? AND NOT a.retired AND NOT s.retired")
        .bind(format!("return_{group}")).bind(group).bind(request).bind(summary).bind(files).bind(at).bind(owner)
        .execute(&mut **tx).await.map_err(database_error)?;
    Ok(())
}

impl SqliteExecutionStore {
    /// A definitive start rejection closes just this branch. Unknown admission
    /// still reconciles through the journal and can never create a second run.
    pub async fn reject_agent_delivery(&self, id: &str, revision: i64) -> TalosResult<()> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let rejected:Option<(i64,String,String,i64)>=sqlx::query_as(
            "UPDATE agent_operations SET state='failed', result='Task could not be admitted.'
             WHERE operation_id=? AND revision=? AND state='pending' RETURNING source_offset,sender,purpose,created_at")
            .bind(id).bind(revision).fetch_optional(&mut *tx).await.map_err(database_error)?;
        if let Some((group, owner, purpose, at)) = rejected {
            if matches!(purpose.as_str(), "work" | "request") {
                join_group(&mut tx, group, &owner, at).await?;
            }
        }
        tx.commit().await.map_err(database_error)
    }
}
