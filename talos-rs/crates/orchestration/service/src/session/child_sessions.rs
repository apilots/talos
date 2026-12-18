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
            self.import_children(&root, children, /*register*/ false)
                .await?;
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
        register: bool,
    ) -> TalosResult<()> {
        let scope = self.child_scope(root).await?;
        self.coordinator
            .session_harness(&scope)
            .await?
            .import_subagents(scope, children, register)
            .await
    }

    pub(crate) async fn register_child(
        &self,
        root: &SessionRecord,
        row: &SessionRecord,
    ) -> TalosResult<()> {
        self.import_children(root, vec![child(root, row)?], /*register*/ true)
            .await
    }

    pub(crate) async fn discard_child(
        &self,
        root: &SessionRecord,
        row: &SessionRecord,
    ) -> TalosResult<()> {
        let scope = self.child_scope(root).await?;
        self.coordinator
            .session_harness(&scope)
            .await?
            .discard_subagent(scope, child(root, row)?.subagent)
            .await
    }

    pub(crate) async fn session_subagents(
        &self,
        root: &SessionRecord,
        request: talos_types::SessionSubagentsRequest,
    ) -> TalosResult<talos_types::SessionSubagentsResponse> {
        let scope = self.child_scope(root).await?;
        self.ensure_child_sessions(root).await?;
        self.coordinator
            .session_harness(&scope)
            .await?
            .session_subagents(scope, request)
            .await
    }
}
