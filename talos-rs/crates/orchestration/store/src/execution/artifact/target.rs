use super::super::BindingCheck;
use super::*;
use agent_protocol::{
    acp_binding::{provider_id, Binding},
    AgentSessionContext,
};
use futures_util::TryStreamExt;
use talos_types::{AgentProviderKind, ArtifactTarget, SessionKind};

fn caller_scope(caller: &str) -> TalosResult<Option<&str>> {
    match caller.split_once(':') {
        Some(("user", id)) if !id.is_empty() => Ok(Some(id)),
        Some(("server", id)) if !id.is_empty() => Ok(None),
        _ => Err(unavailable()),
    }
}

// Both publication and catalog projection must observe the same live tree in
// the current snapshot. Product Sessions use the local (NULL account) tree.
pub(super) const TREE_COLUMNS: &str = "
    s.workspace_id, COALESCE(s.workspace_user_id,s.user_id) AS namespace,
    s.kind, s.provider_kind, s.tree_root_session_id,
    EXISTS(SELECT 1 FROM swarm_private_sessions WHERE session_id=s.session_key) AS is_private,
    EXISTS(SELECT 1 FROM child_sessions WHERE session_id=s.session_key) AS is_child,
    CASE WHEN s.tree_root_session_id IS NOT NULL THEN s.binding_json END AS child_binding,
    (SELECT root.binding_json FROM child_sessions c
     JOIN sessions root ON root.session_key=c.root_id
     WHERE c.session_id=s.session_key AND c.root_id=s.tree_root_session_id
       AND c.user_id=COALESCE(s.workspace_user_id,s.user_id)
       AND c.provider_kind=s.provider_kind AND c.workspace_id=s.workspace_id
       AND root.tree_root_session_id IS NULL AND root.settings IS NOT NULL
       AND root.retired=0 AND root.read_only=0 AND root.user_id=s.user_id
       AND root.workspace_id=s.workspace_id AND root.project_id IS s.project_id
       AND root.kind=s.kind AND root.provider_kind=c.provider_kind
       AND COALESCE(root.workspace_user_id,root.user_id)=c.user_id
       AND NOT EXISTS (SELECT 1 FROM child_sessions WHERE session_id=root.session_key)
       AND NOT EXISTS (SELECT 1 FROM child_tree_owners t WHERE t.root_id=root.session_key
           AND (t.account IS NOT NULL OR t.provider_kind<>c.provider_kind OR
                t.user_id<>c.user_id OR t.workspace_id<>c.workspace_id))) AS root_binding";

pub(super) fn valid_tree(row: &SqliteRow) -> TalosResult<bool> {
    if row.col::<bool>("is_private")? {
        return Ok(false);
    }
    let Some(root) = row.col::<Option<String>>("tree_root_session_id")? else {
        // Root Sessions can publish before the first Turn creates a binding.
        return Ok(!row.col::<bool>("is_child")?);
    };
    let kind = AgentProviderKind::parse(&row.col::<String>("provider_kind")?)?;
    let session_kind = SessionKind::parse(&row.col::<String>("kind")?)?;
    let child = row.col("session_key")?;
    for (column, id) in [("child_binding", child), ("root_binding", root)] {
        let expected = AgentSessionContext::from_saved_ids(
            session_kind,
            kind,
            row.col("agent_id")?,
            id,
            row.col("workspace_id")?,
            row.col("namespace")?,
        );
        let Some(json) = row.col::<Option<String>>(column)? else {
            return Ok(false);
        };
        let Ok(saved) = serde_json::from_str(&json) else {
            return Ok(false);
        };
        if !BindingCheck::History.matches(&saved, &expected) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Match the adapter namespace separately from the current product owner.
/// The indexed generated column follows normal binding writes and resets.
pub(super) async fn resolve(
    db: &mut SqliteConnection,
    owner: Option<&str>,
    target: &ArtifactTarget,
) -> TalosResult<ArtifactDestination> {
    let (join, filter) = match target {
        ArtifactTarget::Talos { .. } => ("", "s.session_key=?"),
        ArtifactTarget::Acp { .. } => (
            "JOIN native_session_bindings n ON n.session_id=s.session_key
             AND n.provider_kind=s.provider_kind AND n.workspace_id=s.workspace_id
             AND n.user_id=COALESCE(s.workspace_user_id,s.user_id)
             AND n.bound_agent_id=COALESCE(a.agent_id,'')",
            "n.native_session_id=? AND (? IS NULL OR n.provider_id=?)",
        ),
    };
    let provider = if join.is_empty() {
        "NULL AS provider"
    } else {
        "n.provider_id AS provider, n.binding_json"
    };
    let sql = format!(
        "SELECT s.session_key,s.user_id,s.generation,s.project_id,a.agent_id,{provider},
             {TREE_COLUMNS}
             FROM sessions s LEFT JOIN agents a ON a.pending=0 AND
             a.conversation_session_id=COALESCE(s.tree_root_session_id,s.session_key)
             {join}
             WHERE {filter} AND (? IS NULL OR s.user_id=?)
             AND s.settings IS NOT NULL AND s.retired=0 AND s.read_only=0
             AND ((s.kind='standard' AND a.agent_id IS NULL)
                  OR (s.kind='primary' AND a.retired=0 AND a.user_id IN ('',s.user_id)))
             AND (s.project_id IS NULL OR EXISTS(SELECT 1 FROM projects p
             WHERE p.user_id=s.user_id AND p.project_id=s.project_id))"
    );
    let q = sqlx::query(&sql);
    let q = match target {
        ArtifactTarget::Talos { session_id } => q.bind(session_id),
        ArtifactTarget::Acp {
            native_session_id,
            provider_id,
        } => q
            .bind(native_session_id)
            .bind(provider_id)
            .bind(provider_id),
    };
    // Count only current, authorized bindings. An obsolete child can share a
    // native ID with a live Session. Stop at the second valid match.
    let mut rows = q.bind(owner).bind(owner).fetch(&mut *db);
    let mut matched = None;
    while let Some(row) = rows.try_next().await.map_err(database_error)? {
        if !valid_tree(&row)? {
            continue;
        }
        if let ArtifactTarget::Acp {
            native_session_id, ..
        } = target
        {
            let kind = AgentProviderKind::parse(&row.col::<String>("provider_kind")?)?;
            let provider: Option<String> = row.col("provider")?;
            if provider.as_deref() != provider_id(kind)
                || !Binding::decode(&row.col::<String>("binding_json")?)
                    .is_ok_and(|binding| binding.session_id == *native_session_id)
            {
                continue;
            }
        }
        if matched.replace(row).is_some() {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Ambiguous native Session. Supply the Talos Session ID.",
            ));
        }
    }
    let row = matched.ok_or_else(unavailable)?;
    Ok(ArtifactDestination {
        owner: row.col("user_id")?,
        session_id: row.col("session_key")?,
        generation: row.col("generation")?,
        project_id: row.col("project_id")?,
        agent_id: row.col("agent_id")?,
        workspace_id: row.col("workspace_id")?,
        namespace: row.col("namespace")?,
        provider_kind: row.col("provider_kind")?,
        native_provider: row.col("provider")?,
        root_id: row.col("tree_root_session_id")?,
    })
}

pub(super) async fn verify(
    db: &mut SqliteConnection,
    submission: &ArtifactSubmission,
) -> TalosResult<()> {
    let current = resolve(
        db,
        caller_scope(&submission.caller)?,
        &submission.request.target,
    )
    .await?;
    if current != submission.destination {
        return Err(unavailable());
    }
    Ok(())
}

/// Read the winning row even if another publisher reserved the key after initial resolution.
/// Restrict the lookup to its original owner, independently of any new native binding.
pub(super) async fn pinned_destination(
    db: &mut SqliteConnection,
    caller: &str,
    row: &SqliteRow,
) -> TalosResult<ArtifactDestination> {
    let expected: ArtifactDestination = decode_json(
        &row.col::<String>("destination_json")?,
        "artifact destination",
    )?;
    if caller_scope(caller)?.is_some_and(|user| user != expected.owner) {
        return Err(unavailable());
    }
    let mut current = resolve(
        db,
        Some(&expected.owner),
        &ArtifactTarget::Talos {
            session_id: expected.session_id.clone(),
        },
    )
    .await?;
    current
        .native_provider
        .clone_from(&expected.native_provider);
    if current != expected {
        return Err(unavailable());
    }
    Ok(expected)
}

impl SqliteExecutionStore {
    pub async fn artifact_destination(
        &self,
        caller: &str,
        request: &ArtifactPublishRequest,
    ) -> TalosResult<ArtifactDestination> {
        let mut db = self.pool.acquire().await.map_err(database_error)?;
        if let Some(row) = prior(&mut db, caller, &request.client_request_id).await? {
            return pinned_destination(&mut db, caller, &row).await;
        }
        resolve(&mut db, caller_scope(caller)?, &request.target).await
    }
}
