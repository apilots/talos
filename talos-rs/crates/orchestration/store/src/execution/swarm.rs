//! Persisted Session tasks and the owner-visible evidence board.
use super::{database_error, SqliteExecutionStore};
use sqlx::{Sqlite, Transaction};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::swarm::{
    BoardPage, BoardPageRequest, BoardPost, Reservation, Revision, SwarmOwner, TaskSnapshot,
    MAX_PAGE_SIZE,
};

/// Internal dispatch input from one checked revision. Never sent to clients.
pub struct SwarmDispatch {
    pub task: TaskSnapshot,
    pub reservation: Reservation,
    pub evidence: Vec<BoardPost>,
}

mod control;
mod dispatch;
mod lifecycle;
mod start;

type Tx<'a> = Transaction<'a, Sqlite>;

fn require(condition: bool) -> TalosResult<()> {
    condition
        .then_some(())
        .ok_or_else(TalosError::authorization_denied)
}

fn number(value: u64) -> TalosResult<i64> {
    value
        .try_into()
        .map_err(|_| TalosError::authorization_denied())
}

// Reserve the SQLite writer before checking authority, including on replay.
// A member may outlive the coordinator Turn, but never its eligible source root.
async fn check_owner(tx: &mut Tx<'_>, owner: &SwarmOwner, maintenance: bool) -> TalosResult<i64> {
    let account = owner.account_id.as_str();
    let id = &owner.session_id;
    require(!matches!(
        account,
        "" | "anonymous" | talos_types::LOCAL_COMPUTER_ID
    ))?;
    // Older bindings predate session_kind. A registered automation context alone
    // is normal for interactive Sessions, so inspect definitions and the original Run.
    let (generation, provider, binding): (i64, String, Option<String>) = sqlx::query_as(
        "UPDATE sessions SET generation = generation
         WHERE session_key = ? AND NOT EXISTS (SELECT 1 FROM swarm_private_sessions WHERE session_id=sessions.session_key)
           AND user_id = ? AND COALESCE(workspace_user_id, user_id) = ?
           AND retired = 0 AND read_only = 0
           AND tree_root_session_id IS NULL AND (binding_json IS NOT NULL OR active_turn_id IS NULL)
           AND NOT EXISTS (SELECT 1 FROM child_sessions WHERE session_id = sessions.session_key)
           AND NOT EXISTS (SELECT 1 FROM agents WHERE pending = 0 AND conversation_session_id = sessions.session_key)
           AND COALESCE(json_extract(binding_json, '$.session_kind'), 'standard') = 'standard'
           AND (? OR (NOT EXISTS (SELECT 1 FROM automation_definitions
                           WHERE session_id = sessions.session_key AND cleared = 0 AND status IN ('active', 'paused'))
           AND (active_turn_id IS NULL OR EXISTS (
               SELECT 1 FROM turn_admissions a
               JOIN execution_events e ON e.event_offset = a.first_offset AND e.sequence = 1
                 AND e.session_id = a.session_id AND e.generation = a.generation AND e.turn_id = a.turn_id
               WHERE a.session_id = sessions.session_key AND a.generation = sessions.generation
                 AND a.turn_id = sessions.active_turn_id AND a.activated_goal_json IS NULL
                 AND json_extract(a.request_json, '$.type') = 'run'
                 AND json_extract(a.request_json, '$.params.context.tree_identity.type') = 'primary'
                 AND json_extract(a.request_json, '$.params.context.turn_id') = a.turn_id
                 AND json_extract(a.request_json, '$.params.context.session.session_id') = a.session_id
                 AND json_extract(a.request_json, '$.params.automation_origin') IS NULL
                 AND json_extract(a.request_json, '$.params.session_input') IS NULL))))
         RETURNING generation, provider_kind, binding_json",
    )
    .bind(id)
    .bind(account)
    .bind(account)
    .bind(maintenance)
    .fetch_optional(&mut **tx)
    .await
    .map_err(database_error)?
    .ok_or_else(TalosError::authorization_denied)?;
    // An existing, idle source can be reviewed before its first Harness admission.
    let Some(binding) = binding else {
        talos_types::AgentProviderKind::parse(&provider)?;
        return Ok(generation);
    };
    let session: agent_protocol::AgentSessionContext = super::decode(&binding)?;
    require(
        session.session_id == *id
            && session.workspace.user_id == account
            && session.provider_kind.as_str() == provider
            && session.bound_agent_id.is_none()
            && session.definition.is_none(),
    )?;
    Ok(generation)
}

async fn read(
    tx: &mut Tx<'_>,
    task: &str,
    latest: i64,
    page: BoardPageRequest,
) -> TalosResult<BoardPage> {
    let limit = page.limit.unwrap_or(MAX_PAGE_SIZE);
    if (page.after_seq.is_some() && page.before_seq.is_some())
        || !(1..=MAX_PAGE_SIZE).contains(&limit)
    {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Invalid Swarm board page.",
        ));
    }
    let (query, cursor) = match page.after_seq {
        Some(after) => (
            "SELECT seq, sender, body FROM swarm_board_posts WHERE task_id = ? AND seq > ? ORDER BY seq LIMIT ?",
            after,
        ),
        None => (
            "SELECT seq, sender, body FROM swarm_board_posts WHERE task_id = ? AND seq <= ? ORDER BY seq DESC LIMIT ?",
            page.before_seq.unwrap_or(u64::MAX).saturating_sub(1),
        ),
    };
    let rows: Vec<(i64, String, String)> = sqlx::query_as(query)
        .bind(task)
        .bind(i64::try_from(cursor).unwrap_or(i64::MAX))
        .bind(limit + 1)
        .fetch_all(&mut **tx)
        .await
        .map_err(database_error)?;
    let has_more = rows.len() > limit as usize;
    let mut posts: Vec<_> = rows
        .into_iter()
        .take(limit as usize)
        .map(|(seq, sender, body)| BoardPost {
            seq: seq as u64,
            sender,
            body,
        })
        .collect();
    if page.after_seq.is_none() {
        posts.reverse();
    }
    Ok(BoardPage {
        posts,
        latest_seq: latest as u64,
        has_more,
    })
}

#[cfg(test)]
#[path = "swarm_tests.rs"]
mod tests;
