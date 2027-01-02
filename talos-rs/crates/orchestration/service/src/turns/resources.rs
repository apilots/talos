//! Immutable product capability handles for each accepted execution invocation.
use crate::turns::tools::resource_tools::ResourceTools;
use agent_protocol::AgentSessionContext;
use std::sync::Arc;
use talos_error::{TalosError, TalosResult};
pub use talos_harness::resources::SessionResources;

struct InvocationHistory {
    history: Arc<crate::turns::history::ExecutionHistory>,
    node_id: String,
}
impl talos_agent::SessionHistoryReader for InvocationHistory {
    fn source_node_id(&self) -> Option<String> {
        Some(self.node_id.clone())
    }
    fn read(
        &self,
        params: talos_agent::SessionHistoryReadParams,
    ) -> talos_agent::AgentFuture<
        '_,
        talos_agent::AgentResult<Vec<talos_agent::SessionHistoryReadTurn>>,
    > {
        self.history.read(params)
    }
    fn fork_messages(
        &self,
        session_id: String,
    ) -> talos_agent::AgentFuture<'_, talos_agent::AgentResult<Vec<talos_agent_api::AgentMessage>>>
    {
        self.history.fork_messages(session_id)
    }
    fn append_supplement(
        &self,
        supplement: talos_agent_api::trajectory::SessionHistorySupplement,
    ) -> talos_agent::AgentFuture<'_, talos_agent::AgentResult<()>> {
        self.history.append_supplement(supplement)
    }
}

pub(super) type LocalResolver = Arc<
    dyn Fn(AgentSessionContext) -> talos_agent::AgentFuture<'static, TalosResult<SessionResources>>
        + Send
        + Sync,
>;
#[derive(Clone)]
pub struct ResourceBindings {
    pub attachment: crate::turns::ExecutionAttachment,
    pub files: Arc<std::sync::OnceLock<Arc<crate::file::FileService>>>,
    history: Arc<crate::turns::history::ExecutionHistory>,
}
impl super::ExecutionAttachment {
    async fn resolve_local(&self, context: &AgentSessionContext) -> TalosResult<SessionResources> {
        self.ensure_host_active()?;
        let local = self
            .local
            .read()
            .expect("Execution resource lock poisoned")
            .clone()
            .ok_or_else(TalosError::authorization_denied)?;
        local(context.clone()).await
    }

    /// A Side can start before its directory row exists and while its parent is idle.
    /// Resolve the persisted root without acquiring or replacing its live invocation.
    pub(super) async fn bind_side(
        &self,
        root: &AgentSessionContext,
        side: &AgentSessionContext,
    ) -> TalosResult<Box<dyn Send>> {
        if root.session_id == side.session_id
            // The persisted scope has no path. Ingress resolves the child path locally.
            || root.workspace.user_id != side.workspace.user_id
            || root.workspace.workspace_id != side.workspace.workspace_id
            || root.provider_kind != side.provider_kind
            || root.bound_agent_id != side.bound_agent_id
            || root.session_kind != side.session_kind
        {
            return Err(TalosError::authorization_denied());
        }
        let mut resources = self.resolve_local(root).await?;
        resources.session_owner = None;
        self.resources()
            .install(talos_types::LOCAL_COMPUTER_ID, side, resources)
    }
}

impl ResourceBindings {
    pub fn new(history: Arc<crate::turns::history::ExecutionHistory>) -> Self {
        Self {
            attachment: Default::default(),
            files: Arc::default(),
            history,
        }
    }

    pub fn set_local_resolver(
        &self,
        resolver: impl Fn(
                AgentSessionContext,
            ) -> talos_agent::AgentFuture<'static, TalosResult<SessionResources>>
            + Send
            + Sync
            + 'static,
    ) {
        *self
            .attachment
            .local
            .write()
            .expect("Execution resource lock poisoned") = Some(Arc::new(resolver));
    }

    pub fn invocation_history(
        &self,
        node_id: String,
    ) -> Arc<dyn talos_agent::SessionHistoryReader> {
        Arc::new(InvocationHistory {
            history: self.history.clone(),
            node_id,
        })
    }

    pub fn tool_executor(
        &self,
        tools: Arc<talos_tools::ToolRegistry>,
        context: &AgentSessionContext,
        resources: &SessionResources,
    ) -> Arc<dyn talos_tools::ToolExecutorPort> {
        Arc::new(ResourceTools {
            session_kind: context.session_kind,
            registry: tools,
            images: resources.tool_image_store.clone(),
            control: Some(Arc::new(crate::turns::subagent::SubagentService {
                store: self.history.0.clone(),
                session: context.clone(),
                execution: self.attachment.is_host_bound().then(|| {
                    Arc::new(self.attachment.clone())
                        as Arc<dyn talos_harness::subagent::ChildExecution>
                }),
            }) as Arc<dyn talos_tools::AgentControl>),
            automation: self.attachment.is_host_bound().then(|| {
                Arc::new(crate::automation::tool::ModelControl {
                    attachment: self.attachment.clone(),
                    session: context.clone(),
                    owner: resources.session_owner.clone(),
                }) as Arc<dyn talos_tools::AutomationControl>
            }),
        })
    }

    pub async fn bind(
        &self,
        node_id: &str,
        context: &AgentSessionContext,
    ) -> TalosResult<Box<dyn Send>> {
        let resources = self.attachment.resolve_local(context).await?;
        self.attachment
            .resources()
            .install(node_id, context, resources)
    }

    pub fn bound_resources(
        &self,
        context: &AgentSessionContext,
    ) -> TalosResult<(String, SessionResources)> {
        self.attachment.resources().bound_resources(context)
    }

    pub fn file_resources(&self, context: &AgentSessionContext) -> TalosResult<SessionResources> {
        Ok(self.bound_resources(context)?.1)
    }

    pub async fn save_tool_file(
        &self,
        context: &AgentSessionContext,
        file: talos_types::ToolOutputFile,
        mime: String,
    ) -> TalosResult<talos_types::FileInfo> {
        use talos_llm_provider::{Attachment, AttachmentKind};
        let store = self.file_resources(context)?.tool_image_store;
        let owner = &context.workspace.user_id;
        let mut files = if mime.starts_with("image/") {
            store
                .save(
                    owner,
                    vec![Attachment::new(
                        AttachmentKind::Image,
                        file.filename,
                        mime,
                        file.bytes,
                    )],
                )
                .await?
        } else {
            store.save_files(owner, vec![file]).await?
        };
        if files.len() != 1 {
            return Err(TalosError::internal(
                "Tool file Store returned an invalid result count",
            ));
        }
        Ok(files.remove(0))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::turns::history::tests::{admit_turn, scope};

    pub(crate) struct UnusedFiles;
    impl agent_protocol::AttachmentReader for UnusedFiles {
        fn read<'a>(
            &'a self,
            _: &'a agent_protocol::TurnFileScope,
            _: &'a [String],
        ) -> talos_agent::AgentFuture<'a, TalosResult<Vec<agent_protocol::ResolvedAttachment>>>
        {
            Box::pin(async { Ok(vec![]) })
        }
    }
    impl talos_tools::ToolImageStore for UnusedFiles {
        fn save<'a>(
            &'a self,
            _: &'a str,
            _: Vec<talos_llm_provider::Attachment>,
        ) -> talos_agent::AgentFuture<'a, TalosResult<Vec<talos_types::FileInfo>>> {
            Box::pin(async { Ok(vec![]) })
        }
        fn read<'a>(
            &'a self,
            _: &'a str,
            _: &'a [String],
        ) -> talos_agent::AgentFuture<'a, TalosResult<Vec<talos_llm_provider::Attachment>>>
        {
            Box::pin(async { Ok(vec![]) })
        }
    }

    #[tokio::test]
    async fn local_tools_list_and_wait_without_reverse_subagent_calls() {
        use talos_types::{
            AgentCaller, AgentTarget, ListSubagentsRequest, SubagentOutcome, SubagentRef,
            WaitSubagentRequest,
        };
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(
            talos_store::SqliteExecutionStore::open(&home.path().join("execution.sqlite"))
                .await
                .unwrap(),
        );
        let root = scope();
        let child = AgentSessionContext {
            session_id: "child".into(),
            ..root.clone()
        };
        admit_turn(&store, &root, 0, 16, false).await;
        let caller = AgentCaller {
            session_id: root.session_id.clone(),
            turn_id: "turn-0".into(),
            provider_kind: root.provider_kind,
            bound_agent_id: root.bound_agent_id.clone(),
        };
        let subagent = SubagentRef {
            path: "/root/child".parse().unwrap(),
            session_id: child.session_id.clone(),
            parent: caller.turn_ref(),
        };
        store
            .import_subagents(
                &root,
                None,
                vec![agent_protocol::ChildSession {
                    subagent: subagent.clone(),
                    provider_kind: child.provider_kind,
                    bound_agent_id: child.bound_agent_id.clone(),
                    model_selection: None,
                    created_at: 1,
                    last_activity: 1,
                }],
                true,
            )
            .await
            .unwrap();
        admit_turn(&store, &child, 1, 16, true).await;
        let bindings =
            ResourceBindings::new(Arc::new(crate::turns::history::ExecutionHistory(store)));
        let expected = root.clone();
        bindings.set_local_resolver(move |scope| {
            assert_eq!(scope, expected);
            Box::pin(async {
                Ok(SessionResources {
                    attachment_reader: Arc::new(UnusedFiles),
                    tool_image_store: Arc::new(UnusedFiles),
                    session_owner: Some("owner".into()),
                })
            })
        });
        let guard = bindings
            .bind(talos_types::LOCAL_COMPUTER_ID, &root)
            .await
            .unwrap();
        let (node, resources) = bindings.bound_resources(&root).unwrap();
        let active = bindings.attachment.resources();
        assert!(active.inherit(&root, "other", &child).is_err());
        let mut foreign = child.clone();
        foreign.workspace.user_id = "other".into();
        assert!(active.inherit(&root, &node, &foreign).is_err());
        let mut foreign = child.clone();
        foreign.workspace.workspace_id = "other".into();
        assert!(active.inherit(&root, &node, &foreign).is_err());
        let child_guard = active.inherit(&root, &node, &child).unwrap();
        drop(guard);
        assert!(bindings.file_resources(&root).is_err());
        let inherited = bindings.file_resources(&child).unwrap();
        assert!(inherited.session_owner.is_none());
        assert!(Arc::ptr_eq(
            &inherited.attachment_reader,
            &resources.attachment_reader
        ));
        assert!(Arc::ptr_eq(
            &inherited.tool_image_store,
            &resources.tool_image_store
        ));
        drop(child_guard);
        assert!(bindings.file_resources(&child).is_err());
        // The owner is idle, and only the persisted root can be resolved.
        assert!(bindings
            .attachment
            .bind_side(&root, &foreign)
            .await
            .is_err());
        let mut child = child;
        child.workspace.root = home.path().join("resolved");
        let side = bindings.attachment.bind_side(&root, &child).await.unwrap();
        assert!(bindings
            .file_resources(&child)
            .unwrap()
            .session_owner
            .is_none());
        drop(side);
        let tools = bindings.tool_executor(
            Arc::new(talos_tools::ToolRegistry::default()),
            &root,
            &resources,
        );
        let control = tools
            .build_context(root.session_id, root.workspace.user_id, None)
            .agent_control()
            .unwrap();
        let tree = control
            .list(ListSubagentsRequest {
                caller: caller.clone(),
            })
            .await
            .unwrap();
        assert_eq!(tree.children[0].snapshot.subagent, subagent);
        let snapshot = control
            .wait(WaitSubagentRequest {
                caller,
                target: AgentTarget::canonical(subagent.path),
                timeout_ms: 0,
            })
            .await
            .unwrap();
        assert_eq!(snapshot, tree.children[0].snapshot);
        assert!(matches!(
            snapshot.outcome,
            SubagentOutcome::Completed { .. }
        ));
    }
}
