//! Resolve child sessions on their owning Computer.
use super::SessionService;
use agent_protocol::AgentSessionContext;
use std::collections::HashSet;
use talos_error::{TalosError, TalosResult};
use talos_store::session::{SessionRecord, SessionTreeIdentity};
use talos_types::DEFAULT_SESSION_TITLE;

impl SessionService {
    pub(crate) async fn tree_root(&self, row: &SessionRecord) -> TalosResult<SessionRecord> {
        match &row.tree_root_session_id {
            None => Ok(row.clone()),
            Some(root_id) => {
                let root = self
                    .load_record(root_id)
                    .await?
                    .ok_or_else(TalosError::authorization_denied)?;
                if root.tree_root_session_id.is_some()
                    || row.user_id != root.user_id
                    || row.workspace_id != root.workspace_id
                    || row.project_id != root.project_id
                {
                    return Err(TalosError::authorization_denied());
                }
                Ok(root)
            }
        }
    }

    /// Resolve the execution-owned identity without reconstructing parent or path.
    pub(crate) async fn execution_tree_identity(
        &self,
        row: &SessionRecord,
    ) -> TalosResult<SessionTreeIdentity> {
        if row.tree_root_session_id.is_none() {
            return Ok(SessionTreeIdentity::Primary);
        }
        let root = self.tree_root(row).await?;
        let scope = self.child_scope(&root).await?;
        let mut cursor = None;
        loop {
            let page = self
                .subagent_page(
                    &scope,
                    talos_types::SessionSubagentsRequest {
                        session_id: root.id.clone(),
                        cursor,
                        limit: Some(100),
                    },
                )
                .await?;
            if let Some(child) = page
                .children
                .into_iter()
                .find(|child| child.subagent.session_id == row.id)
            {
                if child.provider_kind != row.provider_kind
                    || child.bound_agent_id != row.bound_agent_id
                {
                    return Err(TalosError::authorization_denied());
                }
                return Ok(SessionTreeIdentity::Subagent {
                    tree_root_session_id: root.id,
                    parent: child.subagent.parent,
                    path: child.subagent.path,
                });
            }
            let Some(next) = page.page.next_cursor else {
                return Err(TalosError::authorization_denied());
            };
            cursor = Some(next);
        }
    }

    async fn child_scope(&self, root: &SessionRecord) -> TalosResult<AgentSessionContext> {
        self.build_agent_session_context(root).await
    }

    pub(crate) async fn session_subagents(
        &self,
        root: &SessionRecord,
        request: talos_types::SessionSubagentsRequest,
    ) -> TalosResult<talos_types::SessionSubagentsResponse> {
        let scope = self.child_scope(root).await?;
        self.child_page(root, &scope, request)
            .await
            .map(|(page, _)| page)
    }

    async fn subagent_page(
        &self,
        scope: &AgentSessionContext,
        request: talos_types::SessionSubagentsRequest,
    ) -> TalosResult<agent_protocol::ChildPage> {
        self.session_gate.check_session_identity(scope)?;
        let store = self.execution_store.as_ref().ok_or_else(|| {
            TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "Execution runtime is unavailable",
            )
        })?;
        store.check_tree_owner(scope, None).await?;
        crate::turns::subagent::session_page(store, scope, request).await
    }

    async fn child_page(
        &self,
        root: &SessionRecord,
        scope: &AgentSessionContext,
        request: talos_types::SessionSubagentsRequest,
    ) -> TalosResult<(
        talos_types::SessionSubagentsResponse,
        Vec<(SessionRecord, usize)>,
    )> {
        let agent_protocol::ChildPage { page, children } =
            self.subagent_page(scope, request).await?;
        if !page
            .data
            .iter()
            .map(|item| &item.subagent)
            .eq(children.iter().map(|child| &child.subagent))
        {
            return Err(TalosError::internal(
                "Child session page identities do not match.",
            ));
        }
        let children = children
            .into_iter()
            .map(|item| {
                let source = talos_types::talos::SessionSource::system();
                let depth = item.subagent.path.depth();
                (
                    SessionRecord {
                        id: item.subagent.session_id,
                        provider_kind: item.provider_kind,
                        bound_agent_id: item.bound_agent_id,
                        tree_root_session_id: Some(root.id.clone()),
                        source_type: source.source_type,
                        source_provider: source.source_provider,
                        conf: talos_types::SessionConf {
                            model_selection: item.model_selection,
                            user_permission_mode: root.conf.user_permission_mode,
                        },
                        created_at: item.created_at,
                        last_activity: item.last_activity,
                        title: DEFAULT_SESSION_TITLE.into(),
                        message_count: 0,
                        latest_turn_seq: 0,
                        usage: Default::default(),
                        pinned: false,
                        ..root.clone()
                    },
                    depth,
                )
            })
            .collect::<Vec<_>>();
        for (child, _) in &children {
            if let Some(existing) = self.load_binding(&child.id).await? {
                if existing.provider_kind != child.provider_kind
                    || existing.bound_agent_id != child.bound_agent_id
                    || existing.tree_root_session_id != child.tree_root_session_id
                    || existing.user_id != child.user_id
                    || existing.workspace_id != child.workspace_id
                    || existing.project_id != child.project_id
                {
                    return Err(TalosError::authorization_denied());
                }
            }
        }
        let bindings = children
            .iter()
            .map(|(child, _)| child.clone())
            .collect::<Vec<_>>();
        self.session_store
            .project_child_sessions(root, &scope.workspace.user_id, &bindings)
            .await?;
        Ok((page, children))
    }

    pub(crate) async fn refresh_child_directory(
        &self,
        row: &SessionRecord,
        mut pending: Option<HashSet<&str>>,
    ) -> TalosResult<Vec<(SessionRecord, usize)>> {
        let mut found = Vec::new();
        let root = self.tree_root(row).await?;
        let scope = self.child_scope(&root).await?;
        let mut cursor = None;
        loop {
            let (page, children) = self
                .child_page(
                    &root,
                    &scope,
                    talos_types::SessionSubagentsRequest {
                        session_id: root.id.clone(),
                        cursor,
                        limit: Some(100),
                    },
                )
                .await?;
            match pending.as_mut() {
                Some(ids) => {
                    found.extend(
                        children
                            .into_iter()
                            .filter(|(child, _)| ids.remove(child.id.as_str())),
                    );
                    if ids.is_empty() {
                        return Ok(found);
                    }
                }
                None => found.extend(children),
            }
            let Some(next) = page.next_cursor else {
                return Ok(found);
            };
            cursor = Some(next);
        }
    }
}

#[cfg(test)]
#[path = "children_tests.rs"]
mod tests;
