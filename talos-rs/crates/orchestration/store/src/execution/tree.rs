use super::*;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use talos_run_control::Cancellation;

use agent_protocol::ChildSession;
use talos_agent_api::{ActiveTurnState, AgentTurnRef};
use talos_types::{AgentPath, SessionTreeIdentity, SubagentRef};

/// Agent discovery is restricted to delegated children. Cleanup must see the whole tree.
#[derive(Clone, Copy)]
pub enum ChildFilter {
    Delegated,
    CurrentSideChats,
    All,
}

pub(super) type Cancellations = Arc<Mutex<HashMap<String, (String, Cancellation)>>>;

impl SqliteExecutionStore {
    /// Check inside the same write transaction that invalidates the Side generation.
    pub(super) async fn has_active_side(
        tx: &mut Transaction<'_, Sqlite>,
        root: &str,
    ) -> TalosResult<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM child_sessions c
            JOIN sessions s ON s.session_key=c.session_id
            JOIN child_sessions side ON side.root_id=c.root_id AND side.side_generation IS NOT NULL
                AND instr(c.agent_path || '/', side.agent_path || '/')=1
            WHERE c.root_id=? AND s.active_turn_id IS NOT NULL)",
        )
        .bind(root)
        .fetch_one(&mut **tx)
        .await
        .map_err(database_error)
    }

    /// Keep the live Harness signal only. It does not survive settlement or restart.
    pub fn observe_cancellation(&self, identity: AgentTurnRef, signal: Cancellation) {
        self.cancellations
            .lock()
            .expect("Turn cancellation signals")
            .insert(identity.session_id, (identity.turn_id, signal));
    }

    pub fn subscribe_terminal_turns(&self) -> tokio::sync::broadcast::Receiver<AgentTurnRef> {
        self.terminals.subscribe()
    }

    pub async fn active_turn_state(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<(AgentTurnRef, ActiveTurnState)>> {
        Ok(self
            .active_turn_on(&self.pool, session_id)
            .await?
            .map(|(_, turn, state)| (turn, state)))
    }

    pub(super) async fn active_turn_on<'e>(
        &self,
        executor: impl sqlx::Executor<'e, Database = sqlx::Sqlite>,
        session_id: &str,
    ) -> TalosResult<Option<(u64, AgentTurnRef, ActiveTurnState)>> {
        let row: Option<(i64, String, bool)> = sqlx::query_as(
            "SELECT s.generation, s.active_turn_id, c.waiting_sequence IS NOT NULL AND c.waiting_sequence = c.last_sequence
             FROM sessions s JOIN turn_checkpoints c ON c.session_id=s.session_key AND c.generation=s.generation
             AND c.turn_id=s.active_turn_id WHERE s.session_key=? AND s.binding_json IS NOT NULL AND s.retired=0")
            .bind(session_id).fetch_optional(executor).await.map_err(database_error)?;
        Ok(row.map(|(generation, id, waiting)| {
            (
                generation as u64,
                AgentTurnRef::new(session_id, &id),
                self.classify_active_turn(session_id, &id, waiting),
            )
        }))
    }

    pub(super) fn classify_active_turn(
        &self,
        session_id: &str,
        id: &str,
        waiting: bool,
    ) -> ActiveTurnState {
        if self
            .cancellations
            .lock()
            .expect("Turn cancellation signals")
            .get(session_id)
            .is_some_and(|(turn, signal)| turn == id && signal.is_requested())
        {
            ActiveTurnState::Cancelling
        } else if waiting {
            ActiveTurnState::WaitingForInput
        } else {
            ActiveTurnState::Running
        }
    }

    pub async fn turn_started_at(&self, identity: &AgentTurnRef) -> TalosResult<i64> {
        let _reader = self.session_gate(&identity.session_id)?.read_owned().await;
        let generation = self.current_generation(&identity.session_id).await?;
        let (offset,bytes):(i64,i64)=sqlx::query_as("SELECT body_offset,body_bytes FROM execution_events WHERE session_id=? AND generation=? AND turn_id=? ORDER BY sequence LIMIT 1")
            .bind(&identity.session_id).bind(generation as i64).bind(&identity.turn_id).fetch_one(&self.pool).await.map_err(database_error)?;
        Ok(self
            .read_turn_event(
                &identity.session_id,
                generation,
                RecordRange { offset, bytes },
            )
            .await?
            .occurred_at)
    }

    pub async fn tree_identity(&self, session_id: &str) -> TalosResult<SessionTreeIdentity> {
        // A clear invalidates the entire private branch, including delegated descendants.
        type TreeRow = (String, String, String, Option<i64>, bool);
        let row: Option<TreeRow> = sqlx::query_as(
            "SELECT c.root_id,c.agent_path,c.parent_json,c.side_generation,
                EXISTS (SELECT 1 FROM child_sessions side WHERE side.root_id=c.root_id
                    AND side.side_generation IS NOT NULL AND side.side_generation IS NOT s.generation
                    AND instr(c.agent_path || '/', side.agent_path || '/')=1)
             FROM child_sessions c LEFT JOIN sessions s ON s.session_key=c.root_id AND s.retired=0
             WHERE c.session_id=?",
        )
        .bind(session_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        let Some((tree_root_session_id, path, parent, generation, stale)) = row else {
            return Ok(SessionTreeIdentity::Primary);
        };
        let side = match generation {
            None if !stale => None,
            Some(generation) if !stale => Some(talos_types::SideContext {
                generation: generation as u64,
            }),
            _ => return Err(TalosError::authorization_denied()),
        };
        Ok(SessionTreeIdentity::Subagent {
            tree_root_session_id,
            path: path.parse()?,
            parent: decode(&parent)?,
            side,
        })
    }

    /// Return the current Side branch in descendant-first order.
    pub async fn side_branch_ids(
        &self,
        root: &str,
        side_id: &str,
        scope: &AgentSessionContext,
    ) -> TalosResult<Vec<String>> {
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT c.session_id FROM child_sessions c
             JOIN child_sessions side ON side.root_id=c.root_id
             JOIN sessions root ON root.session_key=side.root_id AND root.retired=0
             WHERE side.root_id=? AND side.session_id=? AND side.side_generation=root.generation
               AND side.user_id=? AND side.workspace_id=?
               AND (c.agent_path=side.agent_path OR instr(c.agent_path, side.agent_path || '/')=1)
             ORDER BY length(c.agent_path) DESC, c.session_id",
        )
        .bind(root)
        .bind(side_id)
        .bind(&scope.workspace.user_id)
        .bind(&scope.workspace.workspace_id)
        .fetch_all(&self.pool)
        .await
        .map_err(database_error)?;
        if !rows.iter().any(|id| id == side_id) {
            return Err(TalosError::authorization_denied());
        }
        Ok(rows)
    }

    /// Require each caller to choose the child population it may observe.
    pub async fn child_sessions(
        &self,
        scope: &AgentSessionContext,
        root: &str,
        path: Option<&AgentPath>,
        limit: Option<usize>,
        filter: ChildFilter,
    ) -> TalosResult<Vec<(ChildSession, bool, Option<talos_types::SideChatInfo>)>> {
        let side = match filter {
            ChildFilter::All => None,
            ChildFilter::Delegated => Some(false),
            ChildFilter::CurrentSideChats => Some(true),
        };
        type Row = (
            String,
            String,
            String,
            String,
            Option<String>,
            i64,
            i64,
            bool,
            String,
            String,
            Option<String>,
        );
        // Delegated work below a Side is visible only inside that Side's subtree.
        // Filter before pagination, including for exact-path agent operations.
        let rows:Vec<Row>=sqlx::query_as("SELECT c.session_id,c.agent_path,c.provider_kind,c.parent_json,c.model_json,c.created_at,c.last_activity,
            s.active_turn_id IS NOT NULL,c.user_id,c.workspace_id,
            CASE WHEN ? THEN (SELECT CASE WHEN mode IS NOT NULL AND s.title IS NOT NULL
                THEN json_object('title',s.title,'effectiveMode',mode) END
                FROM (SELECT coalesce(json_extract(a.request_json,'$.params.context.permission_mode'),
                                      json_extract(a.request_json,'$.context.permission_mode')) AS mode
                      FROM turn_admissions a WHERE a.session_id=c.session_id AND a.generation=s.generation
                        AND json_extract(a.request_json,'$.type') IN ('run','compaction')
                      ORDER BY a.first_offset DESC LIMIT 1)) END
            FROM child_sessions c LEFT JOIN sessions s ON c.session_id=s.session_key
            WHERE c.root_id=? AND (? IS NULL OR c.agent_path=?)
            AND (? IS NULL OR (c.side_generation IS NOT NULL)=?)
            AND (? IS NOT 0 OR NOT EXISTS (
                SELECT 1 FROM child_sessions side
                WHERE side.root_id=c.root_id AND side.side_generation IS NOT NULL
                  AND instr(c.agent_path, side.agent_path || '/')=1
                  AND NOT EXISTS (SELECT 1 FROM child_sessions caller WHERE caller.session_id=?
                    AND caller.root_id=side.root_id AND instr(caller.agent_path || '/',side.agent_path || '/')=1)))
            AND (c.side_generation IS NULL OR ? IS NULL OR c.side_generation=(SELECT generation FROM sessions WHERE session_key=c.root_id)) ORDER BY c.last_activity DESC,c.session_id ASC LIMIT ?")
            .bind(side).bind(root).bind(path.map(AgentPath::as_str)).bind(path.map(AgentPath::as_str)).bind(side).bind(side).bind(side).bind(&scope.session_id).bind(side).bind(limit.map_or(-1,|n|n as i64))
            .fetch_all(&self.pool).await.map_err(database_error)?;
        rows.into_iter()
            .map(
                |(
                    session_id,
                    path,
                    provider_kind,
                    parent,
                    model,
                    created_at,
                    last_activity,
                    active,
                    user,
                    workspace,
                    info,
                )| {
                    if user != scope.workspace.user_id || workspace != scope.workspace.workspace_id
                    {
                        return Err(TalosError::authorization_denied());
                    }
                    Ok((
                        ChildSession {
                            subagent: SubagentRef {
                                session_id,
                                path: path.parse()?,
                                parent: decode(&parent)?,
                            },
                            provider_kind: talos_types::AgentProviderKind::parse(&provider_kind)?,
                            bound_agent_id: scope.bound_agent_id.clone(),
                            model_selection: model.as_deref().map(decode).transpose()?,
                            created_at: created_at as u64,
                            last_activity: last_activity as u64,
                        },
                        active,
                        info.as_deref().map(decode).transpose()?,
                    ))
                },
            )
            .collect()
    }

    /// Imported bindings are checked against local journal identities before the whole tree commits.
    pub async fn import_subagents(
        &self,
        root: &AgentSessionContext,
        account: Option<&str>,
        children: Vec<ChildSession>,
        register_child: bool,
    ) -> TalosResult<()> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        Self::import_subagents_in(&mut tx, root, account, children, register_child).await?;
        tx.commit().await.map_err(database_error)
    }

    pub(super) async fn import_subagents_in(
        tx: &mut Transaction<'_, Sqlite>,
        root: &AgentSessionContext,
        account: Option<&str>,
        mut children: Vec<ChildSession>,
        register_child: bool,
    ) -> TalosResult<()> {
        if root.session_kind == talos_types::SessionKind::Primary && !children.is_empty() {
            return Err(TalosError::authorization_denied());
        }
        if register_child && children.len() != 1 {
            return Err(conflict());
        }
        children.sort_by_key(|child| child.subagent.path.depth());
        let claimed = sqlx::query(
            "INSERT INTO child_tree_owners(root_id,account,provider_kind,user_id,workspace_id) VALUES(?,?,?,?,?)
             ON CONFLICT(root_id) DO NOTHING",
        )
        .bind(&root.session_id)
        .bind(account)
        .bind(root.provider_kind.as_str())
        .bind(&root.workspace.user_id)
        .bind(&root.workspace.workspace_id)
        .execute(&mut **tx)
        .await
        .map_err(database_error)?;
        check_scope(
            tx,
            root,
            &root.session_id,
            root.provider_kind,
            root.bound_agent_id.as_deref(),
        )
        .await?;
        if claimed.rows_affected() == 0 {
            verify_tree_owner(tx, root, account).await?;
            // A retried directory snapshot must never recreate a removed child.
            if !register_child {
                return Ok(());
            }
        }
        let nested: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM child_sessions WHERE session_id=?)")
                .bind(&root.session_id)
                .fetch_one(&mut **tx)
                .await
                .map_err(database_error)?;
        if nested {
            return Err(TalosError::authorization_denied());
        }
        for child in children {
            check_scope(
                tx,
                root,
                &child.subagent.session_id,
                child.provider_kind,
                child.bound_agent_id.as_deref(),
            )
            .await?;
            let saved:Option<String>=sqlx::query_scalar("SELECT json_extract(request_json,'$.params.context.tree_identity') FROM turn_admissions
                WHERE session_id=? AND json_type(request_json,'$.params.context.tree_identity')='object' ORDER BY first_offset DESC LIMIT 1")
                .bind(&child.subagent.session_id).fetch_optional(&mut **tx).await.map_err(database_error)?;
            if let Some(saved) = saved {
                let expected = SessionTreeIdentity::Subagent {
                    side: None,
                    tree_root_session_id: root.session_id.clone(),
                    path: child.subagent.path.clone(),
                    parent: child.subagent.parent.clone(),
                };
                if decode::<SessionTreeIdentity>(&saved)? != expected {
                    return Err(conflict());
                }
            }
            register(
                tx,
                root,
                &root.session_id,
                &child,
                /* admission */ false,
                None,
            )
            .await?;
        }
        Ok(())
    }

    pub async fn check_tree_owner(
        &self,
        root: &AgentSessionContext,
        account: Option<&str>,
    ) -> TalosResult<()> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        verify_tree_owner(&mut tx, root, account).await?;
        tx.commit().await.map_err(database_error)
    }

    pub async fn discard_subagent(
        &self,
        root: &AgentSessionContext,
        child: &SubagentRef,
    ) -> TalosResult<()> {
        let result=sqlx::query("DELETE FROM child_sessions WHERE root_id=? AND session_id=? AND agent_path=? AND parent_json=?
            AND user_id=? AND workspace_id=? AND NOT EXISTS (SELECT 1 FROM turn_admissions WHERE session_id=?)")
            .bind(&root.session_id).bind(&child.session_id).bind(child.path.as_str()).bind(encode(&child.parent)?)
            .bind(&root.workspace.user_id).bind(&root.workspace.workspace_id).bind(&child.session_id)
            .execute(&self.pool).await.map_err(database_error)?;
        if result.rows_affected() == 0
            && self.tree_identity(&child.session_id).await? != SessionTreeIdentity::Primary
        {
            return Err(conflict());
        }
        Ok(())
    }

    pub(super) async fn admit_session_tree(
        tx: &mut Transaction<'_, Sqlite>,
        session: &AgentSessionContext,
        params: &agent_protocol::AgentRunParams,
        at: i64,
        generation: u64,
        ranges: &mut Vec<super::turn::RecordRange>,
    ) -> TalosResult<()> {
        Self::register_tree_admission(
            tx,
            session,
            &params.context,
            at,
            params.child_start.is_some(),
        )
        .await?;
        if let Some(seed) = params
            .child_start
            .as_ref()
            .and_then(|start| start.inherited.as_ref())
        {
            Self::publish_fork_context(tx, params, seed, ranges.remove(0)).await?;
        }
        if let (Some(limit), Some(tree_root_session_id)) = (
            params.subagent_limit,
            params.context.tree_identity.tree_root_session_id(),
        ) {
            let completed:i64=sqlx::query_scalar("SELECT COUNT(*) FROM execution_events WHERE session_id=? AND generation=? AND json_extract(settlement_json,'$.type')='finished'").bind(&session.session_id).bind(generation as i64).fetch_one(&mut **tx).await.map_err(database_error)?;
            if completed == 0 {
                let active:i64=sqlx::query_scalar("SELECT COUNT(DISTINCT s.session_key) FROM sessions s JOIN turn_admissions a ON a.session_id=s.session_key AND a.generation=s.generation AND a.turn_id=s.active_turn_id WHERE s.active_turn_id IS NOT NULL AND json_extract(a.request_json,'$.params.context.tree_identity.tree_root_session_id')=?").bind(tree_root_session_id).fetch_one(&mut **tx).await.map_err(database_error)?;
                if active >= i64::from(limit.get()) {
                    return Err(TalosError::new(
                        ErrorCode::SessionBudgetExceeded,
                        "This Session has reached its active child Turn limit.",
                    ));
                }
            }
        }
        Ok(())
    }

    async fn register_tree_admission(
        tx: &mut Transaction<'_, Sqlite>,
        session: &AgentSessionContext,
        context: &agent_protocol::AgentContext,
        at: i64,
        creating: bool,
    ) -> TalosResult<()> {
        if session.session_kind == talos_types::SessionKind::Work {
            let root_id = context
                .tree_identity
                .tree_root_session_id()
                .unwrap_or(&session.session_id);
            let authorized: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM agent_session_roots
                 WHERE session_id=? AND kind='work' AND writable AND agent_id=? AND project_id IS ?)",
            )
            .bind(root_id)
            .bind(&session.bound_agent_id)
            .bind(&context.project_id)
            .fetch_one(&mut **tx)
            .await
            .map_err(database_error)?;
            if !authorized {
                return Err(TalosError::authorization_denied());
            }
        }
        let SessionTreeIdentity::Subagent {
            parent,
            tree_root_session_id,
            path,
            side,
        } = &context.tree_identity
        else {
            let nested: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM child_sessions WHERE session_id=?)",
            )
            .bind(&session.session_id)
            .fetch_one(&mut **tx)
            .await
            .map_err(database_error)?;
            return if nested { Err(conflict()) } else { Ok(()) };
        };
        let side = if let Some(side) = side {
            if session.session_kind != talos_types::SessionKind::Standard
                || session.provider_kind != talos_types::AgentProviderKind::Kernel
                || path.depth() != 1
                || session.bound_agent_id.is_some()
            {
                return Err(TalosError::authorization_denied());
            }
            Some(side.generation as i64)
        } else {
            None
        };
        // Remote admission may arrive through a peer predating tree import.
        // Validate the saved root even when there was no pre-registration.
        // Only trusted local creation may add a new delegated path after import.
        let root: Option<String> = sqlx::query_scalar(
            "SELECT binding_json FROM sessions WHERE session_key=? AND binding_json IS NOT NULL AND retired=0
             AND NOT EXISTS (SELECT 1 FROM child_sessions WHERE session_id=?)
             AND (? IS NULL OR (generation=? AND project_id IS ?))
             AND (? OR NOT EXISTS (SELECT 1 FROM child_tree_owners WHERE root_id=?)
                  OR EXISTS (SELECT 1 FROM child_sessions WHERE session_id=? AND root_id=?))",
        )
        .bind(tree_root_session_id)
        .bind(tree_root_session_id)
        .bind(side).bind(side).bind(&context.project_id)
        .bind(side.is_some() || creating)
        .bind(tree_root_session_id)
        .bind(&session.session_id)
        .bind(tree_root_session_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(database_error)?;
        let root: AgentSessionContext =
            decode(&root.ok_or_else(TalosError::authorization_denied)?)?;
        if root.session_kind == talos_types::SessionKind::Primary
            || root.session_kind != session.session_kind
            || root.workspace.user_id != session.workspace.user_id
            || root.workspace.workspace_id != session.workspace.workspace_id
            || root.provider_kind != session.provider_kind
            || root.bound_agent_id != session.bound_agent_id
        {
            return Err(TalosError::authorization_denied());
        }
        let at = at.saturating_mul(1000);
        let child = ChildSession {
            subagent: SubagentRef {
                session_id: session.session_id.clone(),
                path: path.clone(),
                parent: parent.clone(),
            },
            provider_kind: session.provider_kind,
            bound_agent_id: session.bound_agent_id.clone(),
            model_selection: Some(context.model_selection.clone()),
            created_at: at.max(0) as u64,
            last_activity: at.max(0) as u64,
        };
        if creating && side.is_none() {
            let live: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM sessions WHERE session_key=? AND active_turn_id=? AND retired=0)"
            ).bind(&parent.session_id).bind(&parent.turn_id).fetch_one(&mut **tx).await.map_err(database_error)?;
            if !live {
                return Err(conflict());
            }
            return Self::import_subagents_in(tx, &root, None, vec![child], true).await;
        }
        register(
            tx,
            session,
            tree_root_session_id,
            &child,
            /* admission */ true,
            side,
        )
        .await
    }
}

async fn verify_tree_owner(
    tx: &mut Transaction<'_, Sqlite>,
    root: &AgentSessionContext,
    account: Option<&str>,
) -> TalosResult<()> {
    let valid: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT 1 FROM child_tree_owners WHERE root_id=?
         AND (account IS NOT ? OR provider_kind<>? OR user_id<>? OR workspace_id<>?))",
    )
    .bind(&root.session_id)
    .bind(account)
    .bind(root.provider_kind.as_str())
    .bind(&root.workspace.user_id)
    .bind(&root.workspace.workspace_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(database_error)?;
    if !valid {
        return Err(TalosError::authorization_denied());
    }
    Ok(())
}

async fn check_scope(
    tx: &mut Transaction<'_, Sqlite>,
    root: &AgentSessionContext,
    id: &str,
    provider_kind: talos_types::AgentProviderKind,
    bound_agent_id: Option<&str>,
) -> TalosResult<()> {
    let existing: Option<(String, bool)> = sqlx::query_as(
        "SELECT binding_json,retired FROM sessions WHERE session_key=? AND binding_json IS NOT NULL",
    )
            .bind(id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(database_error)?;
    if let Some((binding, retired)) = existing {
        let saved: AgentSessionContext = decode(&binding)?;
        if retired
            || saved.session_kind != root.session_kind
            || saved.session_id != id
            || saved.provider_kind != provider_kind
            || saved.bound_agent_id.as_deref() != bound_agent_id
            || saved.workspace.user_id != root.workspace.user_id
            || saved.workspace.workspace_id != root.workspace.workspace_id
        {
            return Err(TalosError::authorization_denied());
        }
    }
    Ok(())
}

async fn register(
    tx: &mut Transaction<'_, Sqlite>,
    scope: &AgentSessionContext,
    root: &str,
    child: &ChildSession,
    admission: bool,
    side: Option<i64>,
) -> TalosResult<()> {
    let sub = &child.subagent;
    let parent_path = sub.path.parent().ok_or_else(conflict)?;
    if root.trim().is_empty()
        || sub.session_id == root
        || sub.session_id == sub.parent.session_id
        || sub.parent.turn_id.trim().is_empty()
        || sub.session_id.trim().is_empty()
        || child.provider_kind != scope.provider_kind
        || child.bound_agent_id != scope.bound_agent_id
    {
        return Err(conflict());
    }
    if parent_path == AgentPath::root() {
        if sub.parent.session_id != root {
            return Err(conflict());
        }
    } else {
        let parent:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM child_sessions WHERE session_id=? AND root_id=? AND agent_path=? AND user_id=? AND workspace_id=?
            AND (side_generation IS NULL OR side_generation=(SELECT generation FROM sessions WHERE session_key=root_id)))")
            .bind(&sub.parent.session_id).bind(root).bind(parent_path.as_str()).bind(&scope.workspace.user_id).bind(&scope.workspace.workspace_id)
            .fetch_one(&mut **tx).await.map_err(database_error)?;
        if !parent {
            return Err(conflict());
        }
    }
    let result = sqlx::query(
        "INSERT INTO child_sessions(session_id,root_id,agent_path,provider_kind,user_id,workspace_id,
            parent_json,model_json,created_at,last_activity,side_generation)
         VALUES(?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT(session_id) DO UPDATE SET
           last_activity=CASE WHEN ? THEN MAX(last_activity, excluded.last_activity) ELSE last_activity END,
           model_json=CASE WHEN ? THEN excluded.model_json ELSE model_json END
         WHERE root_id=excluded.root_id AND agent_path=excluded.agent_path AND provider_kind=excluded.provider_kind
           AND user_id=excluded.user_id AND workspace_id=excluded.workspace_id
           AND parent_json=excluded.parent_json AND side_generation IS excluded.side_generation",
    )
    .bind(&sub.session_id)
    .bind(root)
    .bind(sub.path.as_str())
    .bind(child.provider_kind.as_str())
    .bind(&scope.workspace.user_id)
    .bind(&scope.workspace.workspace_id)
    .bind(encode(&sub.parent)?)
    .bind(child.model_selection.as_ref().map(encode).transpose()?)
    .bind(i64::try_from(child.created_at).map_err(|_| conflict())?)
    .bind(i64::try_from(child.last_activity).map_err(|_| conflict())?)
    .bind(side)
    .bind(admission)
    .bind(admission)
    .execute(&mut **tx)
    .await
    .map_err(|error| {
        if error.as_database_error().is_some_and(|db| db.is_unique_violation()) {
            conflict()
        } else {
            database_error(error)
        }
    })?;
    if result.rows_affected() != 1 {
        return Err(conflict());
    }
    Ok(())
}
