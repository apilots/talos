//! Durable Swarm bindings. Only the host supplies RoleScope, never a board caller.
use super::{database_error, SqliteExecutionStore};
use sqlx::{Sqlite, Transaction};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::swarm::{
    BoardPage, BoardPageRequest, BoardPost, BoardPostRequest, BoardRequest, Revision, Role,
    RoleScope, MAX_PAGE_SIZE,
};
use talos_types::AgentProviderKind;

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
async fn root(
    tx: &mut Tx<'_>,
    account: &str,
    id: &str,
    generation: i64,
    turn: Option<&str>,
) -> TalosResult<AgentProviderKind> {
    // Older bindings predate session_kind. A registered automation context alone
    // is normal for interactive Sessions, so inspect definitions and the original Run.
    let (provider, binding): (String, String) = sqlx::query_as(
        "UPDATE sessions SET generation = generation
         WHERE session_key = ? AND generation = ? AND (? IS NULL OR active_turn_id = ?)
           AND user_id = ? AND COALESCE(workspace_user_id, user_id) = ?
           AND binding_json IS NOT NULL AND retired = 0 AND read_only = 0
           AND tree_root_session_id IS NULL
           AND NOT EXISTS (SELECT 1 FROM child_sessions WHERE session_id = sessions.session_key)
           AND NOT EXISTS (SELECT 1 FROM agents WHERE pending = 0 AND conversation_session_id = sessions.session_key)
           AND COALESCE(json_extract(binding_json, '$.session_kind'), 'standard') = 'standard'
           AND NOT EXISTS (SELECT 1 FROM automation_definitions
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
                 AND json_extract(a.request_json, '$.params.session_input') IS NULL))
         RETURNING provider_kind, binding_json",
    )
    .bind(id)
    .bind(generation)
    .bind(turn)
    .bind(turn)
    .bind(account)
    .bind(account)
    .fetch_optional(&mut **tx)
    .await
    .map_err(database_error)?
    .ok_or_else(TalosError::authorization_denied)?;
    let session: agent_protocol::AgentSessionContext = super::decode(&binding)?;
    require(
        session.session_id == id
            && session.workspace.user_id == account
            && session.provider_kind.as_str() == provider
            && session.bound_agent_id.is_none()
            && session.definition.is_none(),
    )?;
    Ok(session.provider_kind)
}

impl SqliteExecutionStore {
    async fn active(&self, tx: &mut Tx<'_>, scope: &RoleScope) -> TalosResult<AgentProviderKind> {
        scope.validate()?;
        require(!matches!(
            scope.account_id.as_str(),
            "anonymous" | talos_types::LOCAL_COMPUTER_ID
        ))?;
        let generation = number(scope.generation)?;
        let provider = root(
            tx,
            &scope.account_id,
            &scope.session_id,
            generation,
            Some(&scope.turn_id),
        )
        .await?;
        let waiting: bool = sqlx::query_scalar(
            "SELECT c.waiting_sequence IS NOT NULL FROM turn_checkpoints c
             JOIN execution_events e USING (session_id, generation, turn_id)
             WHERE c.session_id = ? AND c.generation = ? AND c.turn_id = ?
               AND c.cancellation_requested = 0 AND e.sequence = c.last_sequence AND e.settlement_json IS NULL",
        )
        .bind(&scope.session_id)
        .bind(generation)
        .bind(&scope.turn_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(database_error)?
        .ok_or_else(TalosError::authorization_denied)?;
        require(
            self.classify_active_turn(&scope.session_id, &scope.turn_id, waiting)
                == talos_agent_api::ActiveTurnState::Running,
        )?;
        Ok(provider)
    }

    async fn authorize(
        &self,
        tx: &mut Tx<'_>,
        scope: &RoleScope,
    ) -> TalosResult<AgentProviderKind> {
        let provider = self.active(tx, scope).await?;
        let source: (String, i64) = sqlx::query_as(
            "SELECT t.source_id, t.source_generation FROM swarm_tasks t
             WHERE t.task_id = ? AND t.account_id = ? AND t.computer_id = ?
               AND t.objective_revision = ? AND t.plan_revision = ?",
        )
        .bind(&scope.task_id)
        .bind(&scope.account_id)
        .bind(&scope.computer_id)
        .bind(number(scope.revision.objective_revision)?)
        .bind(number(scope.revision.plan_revision)?)
        .fetch_optional(&mut **tx)
        .await
        .map_err(database_error)?
        .ok_or_else(TalosError::authorization_denied)?;
        match &scope.role {
            Role::Coordinator => {
                require(source.0 == scope.session_id && source.1 == number(scope.generation)?)
            }
            Role::Member {
                member_id,
                assignment_id,
            } => {
                require(source.0 != scope.session_id)?;
                root(tx, &scope.account_id, &source.0, source.1, None).await?;
                let bound = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM swarm_assignments
                     WHERE task_id = ? AND member_id = ? AND assignment_id = ?
                       AND session_id = ? AND generation = ? AND revoked = 0
                       AND objective_revision = ? AND plan_revision = ?)",
                )
                .bind(&scope.task_id)
                .bind(member_id)
                .bind(assignment_id)
                .bind(&scope.session_id)
                .bind(number(scope.generation)?)
                .bind(number(scope.revision.objective_revision)?)
                .bind(number(scope.revision.plan_revision)?)
                .fetch_one(&mut **tx)
                .await
                .map_err(database_error)?;
                require(bound)
            }
        }?;
        Ok(provider)
    }
}

fn assignment<'a>(
    coordinator: &RoleScope,
    member: &'a RoleScope,
) -> TalosResult<(&'a str, &'a str)> {
    member.validate()?;
    require(
        coordinator.role == Role::Coordinator
            && coordinator.account_id == member.account_id
            && coordinator.computer_id == member.computer_id
            && coordinator.task_id == member.task_id
            && coordinator.revision == member.revision
            && coordinator.session_id != member.session_id,
    )?;
    match &member.role {
        Role::Member {
            member_id,
            assignment_id,
        } => Ok((member_id, assignment_id)),
        Role::Coordinator => Err(TalosError::authorization_denied()),
    }
}

impl SqliteExecutionStore {
    /// Verify the launch target. Board access repeats the check at commit.
    pub async fn verify_swarm_turn(&self, scope: &RoleScope) -> TalosResult<AgentProviderKind> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let provider = self.authorize(&mut tx, scope).await?;
        tx.commit().await.map_err(database_error)?;
        Ok(provider)
    }

    pub async fn create_swarm_task(
        &self,
        coordinator: &RoleScope,
        objective: &str,
    ) -> TalosResult<()> {
        require(coordinator.role == Role::Coordinator)?;
        if objective.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Missing Swarm objective.",
            ));
        }
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        self.active(&mut tx, coordinator).await?;
        let result = sqlx::query(
            "INSERT INTO swarm_tasks(task_id, account_id, computer_id, source_id, source_generation,
                                     objective, objective_revision, plan_revision)
             SELECT ?, ?, ?, ?, ?, ?, ?, ?
             WHERE NOT EXISTS(SELECT 1 FROM swarm_assignments WHERE session_id = ?)
             ON CONFLICT(task_id) DO UPDATE SET objective = excluded.objective
             WHERE account_id = excluded.account_id AND computer_id = excluded.computer_id
               AND source_id = excluded.source_id AND source_generation = excluded.source_generation
               AND objective = excluded.objective AND objective_revision = excluded.objective_revision
               AND plan_revision = excluded.plan_revision",
        )
        .bind(&coordinator.task_id)
        .bind(&coordinator.account_id)
        .bind(&coordinator.computer_id)
        .bind(&coordinator.session_id)
        .bind(number(coordinator.generation)?)
        .bind(objective)
        .bind(number(coordinator.revision.objective_revision)?)
        .bind(number(coordinator.revision.plan_revision)?)
        .bind(&coordinator.session_id)
        .execute(&mut *tx).await.map_err(database_error)?;
        require(result.rows_affected() == 1)?;
        tx.commit().await.map_err(database_error)
    }

    /// The host must have admitted a distinct private execution for this assignment.
    pub async fn bind_swarm_member(
        &self,
        coordinator: &RoleScope,
        member: &RoleScope,
    ) -> TalosResult<()> {
        let (id, assignment_id) = assignment(coordinator, member)?;
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        self.authorize(&mut tx, coordinator).await?;
        self.active(&mut tx, member).await?;
        sqlx::query(
            "INSERT INTO swarm_assignments(task_id, member_id, assignment_id, session_id,
                                           generation, objective_revision, plan_revision)
             SELECT ?, ?, ?, ?, ?, ?, ?
             WHERE NOT EXISTS(SELECT 1 FROM swarm_tasks WHERE source_id = ?)
             ON CONFLICT DO NOTHING",
        )
        .bind(&member.task_id)
        .bind(id)
        .bind(assignment_id)
        .bind(&member.session_id)
        .bind(number(member.generation)?)
        .bind(number(member.revision.objective_revision)?)
        .bind(number(member.revision.plan_revision)?)
        .bind(&member.session_id)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
        self.authorize(&mut tx, member).await?;
        tx.commit().await.map_err(database_error)
    }

    pub async fn revoke_swarm_member(
        &self,
        coordinator: &RoleScope,
        member: &RoleScope,
    ) -> TalosResult<()> {
        let (id, assignment_id) = assignment(coordinator, member)?;
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        self.authorize(&mut tx, coordinator).await?;
        let result = sqlx::query(
            "UPDATE swarm_assignments SET revoked = 1
             WHERE task_id = ? AND member_id = ? AND assignment_id = ?
               AND session_id = ? AND generation = ? AND objective_revision = ? AND plan_revision = ?",
        )
        .bind(&member.task_id)
        .bind(id)
        .bind(assignment_id)
        .bind(&member.session_id)
        .bind(number(member.generation)?)
        .bind(number(member.revision.objective_revision)?)
        .bind(number(member.revision.plan_revision)?)
        .execute(&mut *tx).await.map_err(database_error)?;
        require(result.rows_affected() == 1)?;
        tx.commit().await.map_err(database_error)
    }

    pub async fn advance_swarm_plan(&self, coordinator: &RoleScope) -> TalosResult<Revision> {
        require(coordinator.role == Role::Coordinator)?;
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        self.authorize(&mut tx, coordinator).await?;
        let mut next = coordinator.revision.clone();
        next.plan_revision += 1;
        sqlx::query("UPDATE swarm_tasks SET plan_revision = ? WHERE task_id = ?")
            .bind(number(next.plan_revision)?)
            .bind(&coordinator.task_id)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
        sqlx::query("UPDATE swarm_assignments SET revoked = 1 WHERE task_id = ? AND revoked = 0")
            .bind(&coordinator.task_id)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok(next)
    }

    pub async fn swarm_board(
        &self,
        scope: &RoleScope,
        request: BoardRequest,
    ) -> TalosResult<BoardPage> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        self.authorize(&mut tx, scope).await?;
        request.validate(&scope.revision)?;
        let latest: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(seq), 0) FROM swarm_board_posts WHERE task_id = ?",
        )
        .bind(&scope.task_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(database_error)?;
        let response = match request {
            BoardRequest::Read(page) => read(&mut tx, &scope.task_id, latest, page).await?,
            BoardRequest::Post(post) => append(&mut tx, scope, latest, post).await?,
        };
        tx.commit().await.map_err(database_error)?;
        Ok(response)
    }
}

async fn append(
    tx: &mut Tx<'_>,
    scope: &RoleScope,
    latest: i64,
    post: BoardPostRequest,
) -> TalosResult<BoardPage> {
    let (sender, assignment) = match &scope.role {
        Role::Coordinator => ("coordinator".to_owned(), ""),
        Role::Member {
            member_id,
            assignment_id,
        } => (format!("member/{member_id}"), assignment_id.as_str()),
    };
    let seq: i64 = sqlx::query_scalar(
        "INSERT INTO swarm_board_posts(task_id, seq, objective_revision, plan_revision, sender,
                                        assignment_id, client_request_id, body)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(task_id, sender, assignment_id, client_request_id) DO UPDATE SET body = excluded.body
         WHERE objective_revision = excluded.objective_revision AND plan_revision = excluded.plan_revision
           AND body = excluded.body
         RETURNING seq",
    )
    .bind(&scope.task_id)
    .bind(latest.checked_add(1).ok_or_else(|| TalosError::internal("Swarm board sequence exhausted."))?)
    .bind(number(scope.revision.objective_revision)?)
    .bind(number(scope.revision.plan_revision)?)
    .bind(&sender)
    .bind(assignment)
    .bind(&post.client_request_id)
    .bind(&post.body)
    .fetch_optional(&mut **tx).await.map_err(database_error)?
    .ok_or_else(|| TalosError::new(ErrorCode::IdempotencyConflict,
        "The board request ID already identifies a different post."))?;
    Ok(BoardPage {
        posts: vec![BoardPost {
            seq: seq as u64,
            sender,
            body: post.body,
        }],
        latest_seq: seq as u64,
        has_more: false,
    })
}

async fn read(
    tx: &mut Tx<'_>,
    task: &str,
    latest: i64,
    page: BoardPageRequest,
) -> TalosResult<BoardPage> {
    let limit = page.limit.unwrap_or(MAX_PAGE_SIZE);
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
