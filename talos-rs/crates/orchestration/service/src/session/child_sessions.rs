//! Hand off legacy directory rows once per binding before the first Worker traversal.
use super::*;
use agent_protocol::{AgentSessionContext, ChildSession};
use std::collections::HashSet;

type Binding = (String, String, String, String);
pub(super) type ImportedTrees = Arc<RwLock<HashSet<Binding>>>;

fn child(root: &SessionRecord, row: &SessionRecord) -> TalosResult<ChildSession> {
    let SessionTreeIdentity::Subagent {
        tree_root_session_id,
        path,
        parent,
    } = &row.tree_identity
    else {
        return Err(TalosError::internal("Expected a child session."));
    };
    if tree_root_session_id != &root.id
        || row.user_id != root.user_id
        || row.execution_node_id != root.execution_node_id
        || row.workspace_id != root.workspace_id
    {
        return Err(TalosError::authorization_denied());
    }
    Ok(ChildSession {
        subagent: talos_types::SubagentRef {
            path: path.clone(),
            parent: parent.clone(),
            session_id: row.id.clone(),
        },
        agent_id: row.agent_id.clone(),
        model_selection: row.conf.model_selection.clone(),
        last_activity: row.last_activity,
        created_at: row.created_at,
    })
}

impl SessionService {
    pub(crate) async fn tree_root(&self, row: &SessionRecord) -> TalosResult<SessionRecord> {
        match &row.tree_identity {
            SessionTreeIdentity::Primary => Ok(row.clone()),
            SessionTreeIdentity::Subagent {
                tree_root_session_id,
                ..
            } => {
                let root = self
                    .load_record(tree_root_session_id)
                    .await?
                    .ok_or_else(TalosError::authorization_denied)?;
                child(&root, row)?;
                Ok(root)
            }
        }
    }

    pub(crate) async fn ensure_child_sessions(&self, row: &SessionRecord) -> TalosResult<()> {
        let id = match &row.tree_identity {
            SessionTreeIdentity::Primary => &row.id,
            SessionTreeIdentity::Subagent {
                tree_root_session_id,
                ..
            } => tree_root_session_id,
        };
        let key = (
            id.clone(),
            row.user_id.clone(),
            row.workspace_id.clone(),
            row.execution_node_id.clone(),
        );
        if self
            .imported_trees
            .read()
            .expect("Session tree import lock")
            .contains(&key)
        {
            return Ok(());
        }
        let rows = self.list_subagent_tree_records(id.clone(), None).await?;
        if !rows.is_empty() {
            let root = self.tree_root(row).await?;
            let children = rows
                .iter()
                .map(|r| child(&root, r))
                .collect::<TalosResult<Vec<_>>>()?;
            self.import_children(&root, children).await?;
        }
        // The Worker persists the import fence. Eviction only repeats the directory check.
        let mut imported = self
            .imported_trees
            .write()
            .expect("Session tree import lock");
        if imported.len() >= 1024 {
            imported.clear();
        }
        imported.insert(key);
        Ok(())
    }

    async fn child_scope(&self, root: &SessionRecord) -> TalosResult<AgentSessionContext> {
        self.ensure_execution_product_binding(root).await?;
        self.build_agent_session_context(root).await
    }

    async fn import_children(
        &self,
        root: &SessionRecord,
        children: Vec<ChildSession>,
    ) -> TalosResult<()> {
        let scope = self.child_scope(root).await?;
        self.coordinator
            .session_harness(&scope)
            .await?
            .import_subagents(scope, children)
            .await
    }

    pub(crate) async fn session_subagents(
        &self,
        root: &SessionRecord,
        request: talos_types::SessionSubagentsRequest,
    ) -> TalosResult<talos_types::SessionSubagentsResponse> {
        let scope = self.child_scope(root).await?;
        self.ensure_child_sessions(root).await?;
        let agent_protocol::ChildPage { page, children } = self
            .coordinator
            .session_harness(&scope)
            .await?
            .session_subagents(scope.clone(), request)
            .await?;
        if !page
            .data
            .iter()
            .map(|item| &item.subagent)
            .eq(children.iter().map(|child| &child.subagent))
        {
            return Err(TalosError::internal(
                "Worker child page identities do not match.",
            ));
        }
        let children = children
            .into_iter()
            .map(|item| {
                let source = talos_types::talos::SessionSource::system();
                SessionRecord {
                    id: item.subagent.session_id,
                    agent_id: item.agent_id,
                    tree_identity: SessionTreeIdentity::Subagent {
                        tree_root_session_id: root.id.clone(),
                        parent: item.subagent.parent,
                        path: item.subagent.path,
                    },
                    source_type: source.source_type,
                    source_provider: source.source_provider,
                    channel_id: None,
                    thread_id: None,
                    conf: talos_types::SessionConf {
                        model_selection: item.model_selection,
                        user_permission_mode: root.conf.user_permission_mode,
                    },
                    created_at: item.created_at,
                    last_activity: item.last_activity,
                    title: DEFAULT_SESSION_TITLE.into(),
                    message_count: 0,
                    latest_turn_seq: 0,
                    memory_processed_until_event_seq: 0,
                    usage: Default::default(),
                    pinned: false,
                    ..root.clone()
                }
            })
            .collect::<Vec<_>>();
        self.session_store
            .project_child_sessions(root, &scope.workspace.user_id, &children)
            .await?;
        Ok(page)
    }

    pub(crate) async fn refresh_child_directory(
        &self,
        row: &SessionRecord,
        mut pending: Option<HashSet<&str>>,
    ) -> TalosResult<()> {
        let root = self.tree_root(row).await?;
        let mut cursor = None;
        loop {
            let page = self
                .session_subagents(
                    &root,
                    talos_types::SessionSubagentsRequest {
                        session_id: root.id.clone(),
                        cursor,
                        limit: Some(100),
                    },
                )
                .await?;
            if let Some(ids) = pending.as_mut() {
                for item in page.data {
                    ids.remove(item.subagent.session_id.as_str());
                }
                if ids.is_empty() {
                    return Ok(());
                }
            }
            let Some(next) = page.next_cursor else {
                return Ok(());
            };
            cursor = Some(next);
        }
    }
}

#[cfg(test)]
#[path = "child_sessions_tests.rs"]
mod tests;
