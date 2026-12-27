//! Revalidate the complete reservation and transfer durable ownership in one transaction.
use super::*;
use crate::session::{SessionRecord, SqliteSessionStore};
use crate::sqlite_helpers::{decode_json, encode_json, StorageTxQueryExt};
use talos_types::{AgentMergeRequest, AgentMergeResponse, AgentNewSuccessorSpec};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergePlan {
    pub preview: AgentMergeResponse,
    pub sessions: Vec<String>,
    pub source_session: String,
    pub target_session: String,
    team_id: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct MergeCleanup {
    pub source: String,
    /// Only merges retire the source definition. Handoffs publish a successor only.
    pub source_revision: Option<u64>,
    pub new_successor: Option<AgentNewSuccessorSpec>,
    pub target_session: String,
}

pub struct MergeCommit {
    pub plan: MergePlan,
    pub source_revision: u64,
    pub new_agent: Option<(AgentDefinitionObservation, AgentPresentation)>,
    pub primary: SessionRecord,
    pub automation: Option<(agent_protocol::AgentContext, String)>,
}

fn conflict() -> TalosError {
    TalosError::new(
        ErrorCode::Conflict,
        "Agent merge changed or is blocked. Preview again.",
    )
}

pub(super) async fn is_merged(tx: &mut dyn StorageTransaction, id: &str) -> TalosResult<bool> {
    tx.exists(
        "SELECT 1 FROM agents WHERE agent_id=? AND pending=0 AND merged_into_agent_id IS NOT NULL",
        &[id],
    )
    .await
}

impl SqliteAgentStore {
    pub(super) async fn read_merge_receipt(
        &self,
        user: &str,
        source: &str,
    ) -> TalosResult<Option<AgentMergeResponse>> {
        self.storage.query("SELECT merge_receipt FROM agents WHERE user_id=? AND agent_id=? AND pending=0 AND merge_receipt IS NOT NULL", &[user,source]).await?
            .first().map(|row|decode_json(&row.req_str("merge_receipt", ERR_METADATA)?,ERR_METADATA)).transpose()
    }
    pub(super) async fn pending_merge_cleanup(&self) -> TalosResult<Vec<MergeCleanup>> {
        self.storage.query("SELECT merge_cleanup FROM agents WHERE merge_cleanup IS NOT NULL ORDER BY updated_at,agent_id", &[]).await?.iter()
            .map(|row|decode_json(&row.req_str("merge_cleanup",ERR_METADATA)?, ERR_METADATA)).collect()
    }
}

pub(super) async fn plan(
    tx: &mut dyn StorageTransaction,
    user: &str,
    request: &AgentMergeRequest,
    target_session: &str,
) -> TalosResult<MergePlan> {
    let source = &request.agent_ref.agent_id;
    let target = match (
        &request.successor_agent_id,
        &request.new_successor,
        request.expected_successor_revision,
    ) {
        (Some(id), None, Some(_)) => id,
        (None, Some(new), None) => &new.agent_id,
        _ => {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Choose a new or existing successor with its current revision.",
            ))
        }
    };
    if source == target || target_session.is_empty() || user.trim().is_empty() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Choose a distinct successor.",
        ));
    }
    let agents=tx.query("SELECT s.team_id,s.conversation_session_id,l.agent_id AS leader
        FROM agents s JOIN agents l ON l.user_id=s.user_id AND l.team_id=s.team_id
         AND l.pending=0 AND l.retired=0 AND l.system=0 AND l.role='leader'
        WHERE s.agent_id=? AND s.user_id=? AND s.pending=0 AND s.retired=0 AND s.system=0 AND s.revision=?",
        &[source,user,&request.expected_metadata_revision.to_string()]).await?;
    let agent = agents.first().ok_or_else(conflict)?;
    let team_id = agent.req_str("team_id", ERR_METADATA)?;
    let source_session = agent
        .opt_non_empty("conversation_session_id")
        .ok_or_else(conflict)?;
    let leader = agent.req_str("leader", ERR_METADATA)?;
    if let Some(new) = &request.new_successor {
        if tx
            .exists(
                "SELECT 1 FROM agents WHERE agent_id=? AND pending=0",
                &[target],
            )
            .await?
        {
            return Err(conflict());
        }
        SqliteAgentStore::check_name(tx, target, &new.name).await?;
    } else if !tx
        .exists(
            "SELECT 1 FROM agents WHERE agent_id=? AND user_id=? AND team_id=?
        AND pending=0 AND retired=0 AND system=0 AND revision=? AND conversation_session_id=?",
            &[
                target,
                user,
                &team_id,
                &request
                    .expected_successor_revision
                    .unwrap_or_default()
                    .to_string(),
                target_session,
            ],
        )
        .await?
    {
        return Err(conflict());
    }

    let rows = tx
        .query(
            "WITH roots(id,owner) AS (
            SELECT session_id,agent_id FROM agent_session_roots WHERE agent_id IN (?,?)
            UNION SELECT session_id,owner FROM inherited_agent_sessions WHERE owner IN (?,?)
            UNION SELECT ?,?
        ), affected(id,owner) AS (
            SELECT * FROM roots
            UNION SELECT session_key,owner FROM sessions JOIN roots ON tree_root_session_id=roots.id
            UNION SELECT session_id,owner FROM child_sessions JOIN roots ON root_id=roots.id
        )
        SELECT a.id AS sid,a.owner,s.user_id,s.active_turn_id,s.settings IS NOT NULL AS published,
               s.project_id,p.user_id AS project_owner,
               EXISTS(SELECT 1 FROM execution_events e
                 WHERE e.session_id=s.session_key AND e.generation=s.generation
                 AND (e.event_offset>s.delivered_offset OR e.automation_pending OR e.usage_pending
                       OR (e.settlement_json IS NOT NULL AND e.settled=0))) AS outstanding
        FROM affected a LEFT JOIN sessions s ON s.session_key=a.id
        LEFT JOIN projects p ON p.project_id=s.project_id ORDER BY a.id",
            &[source, target, source, target, target_session, target],
        )
        .await?;
    let mut sessions = Vec::new();
    let mut history_session_ids = Vec::new();
    let mut conflicts = Vec::new();
    let mut busy = false;
    for row in rows {
        let sid = row.req_str("sid", ERR_METADATA)?;
        if row.opt_non_empty("user_id").is_some_and(|id| id != user)
            || row.opt_non_empty("project_id").is_some()
                && row.opt_non_empty("project_owner").as_deref() != Some(user)
        {
            return Err(TalosError::authorization_denied());
        }
        busy |=
            row.opt_non_empty("active_turn_id").is_some() || row.get_i64("outstanding") == Some(1);
        if row.req_str("owner", ERR_METADATA)? == *source && row.get_i64("published") == Some(1) {
            history_session_ids.push(sid.clone());
        }
        sessions.push(sid);
    }
    if busy
        || tx
            .exists(
                "SELECT 1 FROM agent_operations WHERE state IN ('pending','admitted')
        AND (sender IN (?,?) OR recipient IN (?,?))",
                &[source, target, source, target],
            )
            .await?
    {
        conflicts.push("An Agent has active Turns or pending deliveries.".into());
    }
    if tx
        .exists(
            "SELECT 1 FROM agent_work w WHERE w.owner_id IN (?,?) AND w.project_id IS NOT NULL
        AND NOT EXISTS(SELECT 1 FROM projects p WHERE p.project_id=w.project_id AND p.user_id=?)",
            &[source, target, user],
        )
        .await?
    {
        return Err(TalosError::authorization_denied());
    }
    let counts = tx
        .query(
            "SELECT (SELECT count(*) FROM agent_work WHERE owner_id=?) AS work_count,
        count(*) FILTER(WHERE d.session_id=? AND cleared=0) AS routine_count,
        count(*) FILTER(WHERE kind='goal' AND status IN ('active','paused')) AS goals,
        count(*) FILTER(WHERE kind='loop' AND status='active') AS loops,
        count(pending_turn_id) AS pending, count(*) FILTER(WHERE a.owner<>?) AS denied
        FROM automation_definitions d JOIN automation_sessions a USING(session_id)
        WHERE d.session_id IN (?,?)",
            &[
                source,
                &source_session,
                user,
                &source_session,
                target_session,
            ],
        )
        .await?;
    let counts = counts.first().ok_or_else(conflict)?;
    if counts.req_i64("denied", ERR_METADATA)? != 0 {
        return Err(TalosError::authorization_denied());
    }
    let goals = counts.req_i64("goals", ERR_METADATA)?;
    if goals > 1 || goals > 0 && counts.req_i64("loops", ERR_METADATA)? > 0 {
        conflicts.push("Resolve unfinished Goals and active Loops before merging.".into());
    }
    if counts.req_i64("pending", ERR_METADATA)? > 0 {
        conflicts.push("An active Routine must finish before merging.".into());
    }
    Ok(MergePlan {
        sessions,
        source_session,
        target_session: target_session.into(),
        team_id,
        preview: AgentMergeResponse {
            source_agent_id: source.clone(),
            target_agent_id: target.clone(),
            leader_agent_id: if leader == *source {
                target.clone()
            } else {
                leader
            },
            history_session_ids,
            work_count: counts
                .req_i64("work_count", ERR_METADATA)?
                .try_into()
                .map_err(|_| conflict())?,
            routine_count: counts
                .req_i64("routine_count", ERR_METADATA)?
                .try_into()
                .map_err(|_| conflict())?,
            conflicts,
            committed: false,
        },
    })
}

pub(super) async fn commit(
    tx: &mut dyn StorageTransaction,
    user: &str,
    request: &AgentMergeRequest,
    mut change: MergeCommit,
) -> TalosResult<()> {
    let mut current = plan(tx, user, request, &change.plan.target_session).await?;
    if !request.confirm || current != change.plan || !current.preview.conflicts.is_empty() {
        return Err(conflict());
    }
    let source = &current.preview.source_agent_id;
    let target = &current.preview.target_agent_id;
    let now = chrono::Utc::now().timestamp().to_string();
    if let Some((definition, presentation)) = change.new_agent.take() {
        if definition.system
            || &definition.agent_id != target
            || definition.conversation_session_id.as_ref() != Some(&current.target_session)
            || request.new_successor.is_none()
        {
            return Err(conflict());
        }
        upsert_observation(tx, &definition, &now).await?;
        SqliteAgentStore::clear_name_reservation(
            tx,
            &AgentRef {
                node_id: request.agent_ref.node_id.clone(),
                agent_id: target.clone(),
            },
            &definition.name,
        )
        .await?;
        save_presentation_in(tx, target, user, &presentation, &now).await?;
    }
    let cleanup = MergeCleanup {
        source: source.clone(),
        source_revision: Some(change.source_revision),
        new_successor: request.new_successor.clone(),
        target_session: current.target_session.clone(),
    };
    current.preview.committed = true;
    tx.execute("UPDATE agents SET retired=1,role=NULL,name_key='',revision=revision+1,updated_at=?,
        merged_into_agent_id=?,merge_receipt=?,merge_cleanup=? WHERE agent_id=? AND pending=0 AND user_id=?",
        &[&now,target,&encode_json(&current.preview,ERR_METADATA)?,&encode_json(&cleanup,ERR_METADATA)?,source,user]).await?;
    if tx
        .execute(
            "UPDATE agents SET team_id=?,role=?,revision=revision+?,updated_at=?
        WHERE agent_id=? AND pending=0 AND retired=0 AND system=0 AND user_id=?",
            &[
                &current.team_id,
                if &current.preview.leader_agent_id == target {
                    "leader"
                } else {
                    "member"
                },
                if request.new_successor.is_some() {
                    "0"
                } else {
                    "1"
                },
                &now,
                target,
                user,
            ],
        )
        .await?
        != 1
    {
        return Err(conflict());
    }
    tx.execute("UPDATE sessions SET read_only=1 WHERE session_key IN (
        SELECT session_id FROM agent_session_roots WHERE agent_id=?
        UNION SELECT session_key FROM sessions JOIN agent_session_roots r ON r.session_id=tree_root_session_id WHERE r.agent_id=?
        UNION SELECT c.session_id FROM child_sessions c JOIN agent_session_roots r ON r.session_id=c.root_id WHERE r.agent_id=?)",
        &[source,source,source]).await?;
    tx.execute(
        "UPDATE agent_work SET owner_id=?,current_root=NULL WHERE owner_id=?",
        &[target, source],
    )
    .await?;
    let id = &current.target_session;
    let record = &change.primary;
    if &record.id != id
        || record.user_id != user
        || record.bound_agent_id.as_ref() != Some(target)
        || record.session_kind != talos_types::SessionKind::Primary
        || record.project_id.is_some()
        || record.tree_root_session_id.is_some()
    {
        return Err(conflict());
    }
    if !tx.exists("SELECT 1 FROM sessions WHERE session_key=?", &[id]).await? {
        let row=SqliteSessionStore::session_row(record,user)?;
        let (sql,params)=row.build_insert("sessions","");
        tx.execute(&sql,&params).await?;
    } else if !tx.exists("SELECT 1 FROM sessions WHERE session_key=? AND kind='primary' AND user_id=? AND provider_kind=? AND workspace_id=? AND read_only=0 AND retired=0 AND settings IS NOT NULL", &[id,user,record.provider_kind.as_str(),&record.workspace_id]).await? {return Err(conflict());}
    transfer_routines(tx, user, &current, change.automation).await
}

async fn transfer_routines(
    tx: &mut dyn StorageTransaction,
    user: &str,
    plan: &MergePlan,
    automation: Option<(agent_protocol::AgentContext, String)>,
) -> TalosResult<()> {
    let source = &plan.source_session;
    let target = &plan.target_session;
    if plan.preview.routine_count > 0 {
        let (context, peer) = automation.ok_or_else(conflict)?;
        if context.session.session_id != *target
            || context.session.bound_agent_id.as_ref() != Some(&plan.preview.target_agent_id)
        {
            return Err(conflict());
        }
        if tx.execute("INSERT INTO automation_sessions(session_id,owner,context_json,coordinator_id) VALUES(?,?,?,?)
            ON CONFLICT(session_id) DO UPDATE SET coordinator_id=excluded.coordinator_id
            WHERE owner=excluded.owner
            AND json_extract(context_json,'$.session.session_id')=excluded.session_id
            AND json_extract(context_json,'$.session.session_kind')=json_extract(excluded.context_json,'$.session.session_kind')
            AND json_extract(context_json,'$.session.provider_kind')=json_extract(excluded.context_json,'$.session.provider_kind')
            AND json_extract(context_json,'$.session.bound_agent_id')=json_extract(excluded.context_json,'$.session.bound_agent_id')
            AND json_extract(context_json,'$.session.workspace.workspace_id')=json_extract(excluded.context_json,'$.session.workspace.workspace_id')
            AND json_extract(context_json,'$.session.workspace.user_id')=json_extract(excluded.context_json,'$.session.workspace.user_id')",
            &[target,user,&encode_json(&context,ERR_METADATA)?,&peer]).await?!=1 {return Err(conflict());}
        tx.execute("INSERT INTO inherited_routine_history SELECT session_id,id,activation_turn_id,activation_call_id,json_extract(body,'$.latestTurnId')
            FROM automation_definitions WHERE session_id=? AND cleared=0", &[source]).await?;
        tx.execute("UPDATE automation_definitions SET session_id=?,body=json_remove(json_set(body,'$.sessionId',?),'$.latestTurnId'),
            activation_turn_id=NULL, activation_call_id=NULL,pending_turn_id=NULL WHERE session_id=? AND cleared=0", &[target,target,source]).await?;
    }
    tx.execute(
        "UPDATE automation_sessions SET change_token=randomblob(16) WHERE session_id IN (?,?)",
        &[source, target],
    )
    .await?;
    Ok(())
}
