//! Resolve child sessions on their owning Computer.
use super::*;
use agent_protocol::{AgentHarness, AgentSessionContext};
use std::collections::HashSet;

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
                if row.user_id != root.user_id
                    || row.execution_node_id != root.execution_node_id
                    || row.workspace_id != root.workspace_id
                {
                    return Err(TalosError::authorization_denied());
                }
                Ok(root)
            }
        }
    }

    async fn child_scope(&self, root: &SessionRecord) -> TalosResult<AgentSessionContext> {
        self.ensure_execution_product_binding(root).await?;
        self.build_agent_session_context(root).await
    }

    async fn prepare_child_directory(
        &self,
        root: &SessionRecord,
    ) -> TalosResult<(AgentSessionContext, std::sync::Arc<dyn AgentHarness>)> {
        let scope = self.child_scope(root).await?;

        let harness = self.coordinator.session_harness(&scope).await?;
        Ok((scope, harness))
    }

    pub(crate) async fn session_subagents(
        &self,
        root: &SessionRecord,
        request: talos_types::SessionSubagentsRequest,
    ) -> TalosResult<talos_types::SessionSubagentsResponse> {
        let (scope, harness) = self.prepare_child_directory(root).await?;
        self.child_page(root, &scope, harness.as_ref(), request)
            .await
            .map(|(page, _)| page)
    }

    async fn child_page(
        &self,
        root: &SessionRecord,
        scope: &AgentSessionContext,
        harness: &dyn AgentHarness,
        request: talos_types::SessionSubagentsRequest,
    ) -> TalosResult<(talos_types::SessionSubagentsResponse, Vec<SessionRecord>)> {
        let agent_protocol::ChildPage { page, children } =
            harness.session_subagents(scope.clone(), request).await?;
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
        let mut bindings = Vec::new();
        for child in &children {
            if let Some(existing) = self.load_binding(&child.id).await? {
                if existing.agent_id != child.agent_id
                    || existing.tree_identity != child.tree_identity
                {
                    return Err(TalosError::authorization_denied());
                }
                bindings.push(existing);
            } else {
                bindings.push(
                    self.save_initial_settings(child, &scope.workspace.user_id)
                        .await?,
                );
            }
        }
        self.session_store
            .project_child_sessions(root, &scope.workspace.user_id, &bindings)
            .await?;
        Ok((page, children))
    }

    pub(crate) async fn refresh_child_directory(
        &self,
        row: &SessionRecord,
        mut pending: Option<HashSet<&str>>,
    ) -> TalosResult<Vec<SessionRecord>> {
        let mut found = Vec::new();
        let root = self.tree_root(row).await?;
        let (scope, harness) = self.prepare_child_directory(&root).await?;
        let mut cursor = None;
        loop {
            let (page, children) = self
                .child_page(
                    &root,
                    &scope,
                    harness.as_ref(),
                    talos_types::SessionSubagentsRequest {
                        session_id: root.id.clone(),
                        cursor,
                        limit: Some(100),
                    },
                )
                .await?;
            if let Some(ids) = pending.as_mut() {
                found.extend(
                    children
                        .into_iter()
                        .filter(|child| ids.remove(child.id.as_str())),
                );
                if ids.is_empty() {
                    return Ok(found);
                }
            }
            let Some(next) = page.next_cursor else {
                return Ok(found);
            };
            cursor = Some(next);
        }
    }
}

#[cfg(test)]
#[path = "child_sessions_tests.rs"]
mod tests;
