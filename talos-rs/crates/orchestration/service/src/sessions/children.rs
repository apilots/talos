//! Resolve child sessions on their owning Computer.
use super::SessionService;
use agent_protocol::AgentSessionContext;
use std::collections::HashSet;
use talos_error::{TalosError, TalosResult};
use talos_store::session::{SessionBinding, SessionRecord, SessionTreeIdentity};
use talos_store::ChildFilter;
use talos_types::DEFAULT_SESSION_TITLE;

impl SessionService {
    async fn tree_root(&self, row: &SessionBinding) -> TalosResult<SessionBinding> {
        match &row.tree_root_session_id {
            None => Ok(row.clone()),
            Some(root_id) => {
                let root = self
                    .load_binding(root_id)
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
        let root = self.tree_root(&row.binding()).await?;
        let scope = self.build_agent_session_context(&root).await?;
        let mut cursor = None;
        loop {
            let page = self
                .subagent_page(
                    &scope,
                    talos_types::SessionSubagentsRequest {
                        sides: None,
                        session_id: root.id.clone(),
                        cursor,
                        limit: Some(100),
                    },
                    ChildFilter::All,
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
                return self
                    .execution_store
                    .as_ref()
                    .ok_or_else(TalosError::authorization_denied)?
                    .tree_identity(&row.id)
                    .await;
            }
            let Some(next) = page.page.next_cursor else {
                return Err(TalosError::authorization_denied());
            };
            cursor = Some(next);
        }
    }

    pub(crate) async fn session_subagents(
        &self,
        root: &SessionRecord,
        request: talos_types::SessionSubagentsRequest,
    ) -> TalosResult<talos_types::SessionSubagentsResponse> {
        let scope = self.build_agent_session_context(&root.binding()).await?;
        let filter = if request.sides == Some(true) {
            ChildFilter::CurrentSideChats
        } else {
            ChildFilter::Delegated
        };
        let page = self.subagent_page(&scope, request, filter).await?;
        self.project_child_page(root, &scope, page)
            .await
            .map(|(page, _)| page)
    }

    pub(crate) async fn subagent_page(
        &self,
        scope: &AgentSessionContext,
        request: talos_types::SessionSubagentsRequest,
        filter: ChildFilter,
    ) -> TalosResult<agent_protocol::ChildPage> {
        self.session_gate.check_session_identity(scope)?;
        let store = self.execution_store.as_ref().ok_or_else(|| {
            TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "Execution runtime is unavailable",
            )
        })?;
        store.check_tree_owner(scope, None).await?;
        crate::turns::subagent::filtered_page(store, scope, request, filter).await
    }

    pub(crate) async fn project_child_page(
        &self,
        root: &SessionRecord,
        scope: &AgentSessionContext,
        agent_protocol::ChildPage { page, children }: agent_protocol::ChildPage,
    ) -> TalosResult<(
        talos_types::SessionSubagentsResponse,
        Vec<(SessionRecord, usize)>,
    )> {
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
        // The Store validates existing child identities in the projection transaction.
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
        row: &SessionBinding,
        mut pending: Option<HashSet<&str>>,
    ) -> TalosResult<Vec<(SessionRecord, usize)>> {
        let mut found = Vec::new();
        let root = self.tree_root(row).await?;
        let scope = self.build_agent_session_context(&root).await?;
        let request = |cursor| talos_types::SessionSubagentsRequest {
            sides: None,
            session_id: scope.session_id.clone(),
            cursor,
            limit: Some(100),
        };
        let mut batch = self
            .subagent_page(&scope, request(None), ChildFilter::All)
            .await?;
        // Retirement clears the execution tree before product deletion. A retry
        // still owns cleanup, but there are no children to inherit root settings.
        if batch.children.is_empty()
            && batch.page.data.is_empty()
            && batch.page.next_cursor.is_none()
        {
            return Ok(found);
        }
        let root = self.resolve_settings(root).await?;
        loop {
            let (page, children) = self.project_child_page(&root, &scope, batch).await?;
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
            batch = self
                .subagent_page(&scope, request(Some(next)), ChildFilter::All)
                .await?;
        }
    }
}

#[cfg(test)]
#[path = "children_tests.rs"]
mod tests;
