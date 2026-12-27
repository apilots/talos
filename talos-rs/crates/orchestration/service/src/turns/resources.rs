//! Immutable product capability handles for each accepted execution invocation.
use crate::turns::tools::resource_tools::ResourceTools;
use agent_protocol::{AgentSessionContext, AttachmentReader};
use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_tools::ToolImageStore;

#[derive(Clone)]
pub struct SessionResources {
    pub attachment_reader: Arc<dyn AttachmentReader>,
    pub tool_image_store: Arc<dyn ToolImageStore>,
    pub session_owner: Option<String>,
}

type Key = (talos_agent::ProviderInstanceKey, String);
#[derive(Clone)]
struct BoundResources {
    invocation_id: String,
    node_id: String,
    product: SessionResources,
}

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
    fn append_supplement(
        &self,
        supplement: talos_agent_api::trajectory::SessionHistorySupplement,
    ) -> talos_agent::AgentFuture<'_, talos_agent::AgentResult<()>> {
        self.history.append_supplement(supplement)
    }
}

type LocalResolver = Arc<
    dyn Fn(AgentSessionContext) -> talos_agent::AgentFuture<'static, TalosResult<SessionResources>>
        + Send
        + Sync,
>;
#[derive(Clone)]
pub struct ResourceBindings {
    pub attachment: crate::turns::ExecutionAttachment,
    pub files: Arc<std::sync::OnceLock<Arc<crate::file::FileService>>>,
    history: Arc<crate::turns::history::ExecutionHistory>,
    active: Arc<RwLock<HashMap<Key, BoundResources>>>,
    local: Arc<RwLock<Option<LocalResolver>>>,
}
impl ResourceBindings {
    pub fn new(history: Arc<crate::turns::history::ExecutionHistory>) -> Self {
        Self {
            attachment: Default::default(),
            files: Arc::default(),
            history,
            active: Arc::default(),
            local: Arc::default(),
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
            .local
            .write()
            .expect("Execution resource lock poisoned") = Some(Arc::new(resolver));
    }

    pub fn bound_resources(
        &self,
        context: &AgentSessionContext,
    ) -> TalosResult<(String, SessionResources)> {
        let bound = self.bound(context)?;
        Ok((bound.node_id, bound.product))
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

    fn bound(&self, context: &AgentSessionContext) -> TalosResult<BoundResources> {
        self.active
            .read()
            .expect("Execution resource lock poisoned")
            .get(&(
                crate::turns::session_instance_key(context),
                context.session_id.clone(),
            ))
            .cloned()
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::PermissionDenied,
                    "No active Session file authorization.",
                )
            })
    }

    pub async fn bind(
        &self,
        node_id: &str,
        context: &AgentSessionContext,
    ) -> TalosResult<Box<dyn Send>> {
        self.attachment.ensure_host_active()?;
        let local = self
            .local
            .read()
            .expect("Execution resource lock poisoned")
            .clone()
            .ok_or_else(TalosError::authorization_denied)?;
        let resources = local(context.clone()).await?;
        self.install(node_id, context, resources)
    }

    pub fn inherit(
        &self,
        parent: &AgentSessionContext,
        node_id: &str,
        child: &AgentSessionContext,
        lease_owner: Option<&str>,
    ) -> TalosResult<Box<dyn Send>> {
        let bound = self.bound(parent)?;
        if bound.node_id != node_id
            || parent.workspace.user_id != child.workspace.user_id
            || parent.workspace.workspace_id != child.workspace.workspace_id
        {
            return Err(TalosError::authorization_denied());
        }
        if lease_owner.is_some_and(|owner| bound.product.session_owner.as_deref() != Some(owner)) {
            return Err(TalosError::authorization_denied());
        }
        // Children can run before directory projection. Keep the authorized
        // file handles while installing a distinct child invocation.
        let mut product = bound.product;
        // Embedded children do not inherit the parent’s automation authority.
        if lease_owner.is_none() {
            product.session_owner = None;
        }
        self.install(node_id, child, product)
    }

    fn install(
        &self,
        node_id: &str,
        context: &AgentSessionContext,
        resources: SessionResources,
    ) -> TalosResult<Box<dyn Send>> {
        let key = (
            crate::turns::session_instance_key(context),
            context.session_id.clone(),
        );
        let id = uuid::Uuid::new_v4().to_string();
        let mut active = self
            .active
            .write()
            .expect("Execution resource lock poisoned");
        if active.contains_key(&key) {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Session resource invocation is already active",
            ));
        }
        active.insert(
            key.clone(),
            BoundResources {
                invocation_id: id.clone(),
                node_id: node_id.to_owned(),
                product: resources,
            },
        );
        Ok(Box::new(ResourceGuard {
            active: self.active.clone(),
            key,
            id,
        }))
    }
}

impl ResourceBindings {
    pub fn file_resources(&self, context: &AgentSessionContext) -> TalosResult<SessionResources> {
        Ok(self.bound(context)?.product)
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

struct ResourceGuard {
    active: Arc<RwLock<HashMap<Key, BoundResources>>>,
    key: Key,
    id: String,
}
impl Drop for ResourceGuard {
    fn drop(&mut self) {
        let mut active = self
            .active
            .write()
            .expect("Execution resource lock poisoned");
        if active
            .get(&self.key)
            .is_some_and(|resources| resources.invocation_id == self.id)
        {
            active.remove(&self.key);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::turns::history::tests::{admit_turn, scope};

    struct UnusedFiles;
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
    async fn registered_children_inherit_only_the_active_accounts_file_binding() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(
            talos_store::SqliteExecutionStore::open(&directory.path().join("execution.sqlite"))
                .await
                .unwrap(),
        );
        let bindings =
            ResourceBindings::new(Arc::new(crate::turns::history::ExecutionHistory(store)));
        let node_id = "registered";
        let parent = scope();
        let mut child = parent.clone();
        child.session_id = "child".into();
        let mut grandchild = child.clone();
        grandchild.session_id = "grandchild".into();
        let files = SessionResources {
            attachment_reader: Arc::new(UnusedFiles),
            tool_image_store: Arc::new(UnusedFiles),
            session_owner: Some("owner".into()),
        };
        let root = bindings.install(node_id, &parent, files.clone()).unwrap();
        assert!(bindings
            .inherit(&parent, node_id, &child, Some("other"))
            .is_err());
        let _child = bindings
            .inherit(&parent, node_id, &child, Some("owner"))
            .unwrap();
        drop(root);
        assert!(bindings
            .inherit(&parent, node_id, &grandchild, Some("owner"))
            .is_err());
        let _grandchild = bindings
            .inherit(&child, node_id, &grandchild, Some("owner"))
            .unwrap();
        let bound = bindings.bound(&grandchild).unwrap().product;
        assert!(Arc::ptr_eq(
            &bound.attachment_reader,
            &files.attachment_reader
        ));
        assert!(Arc::ptr_eq(
            &bound.tool_image_store,
            &files.tool_image_store
        ));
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
        *bindings.local.write().unwrap() = Some(Arc::new(move |scope| {
            assert_eq!(scope, expected);
            Box::pin(async {
                Ok(SessionResources {
                    attachment_reader: Arc::new(UnusedFiles),
                    tool_image_store: Arc::new(UnusedFiles),
                    session_owner: None,
                })
            })
        }));
        let _guard = bindings
            .bind(talos_types::LOCAL_COMPUTER_ID, &root)
            .await
            .unwrap();
        let _child_guard = bindings
            .inherit(&root, talos_types::LOCAL_COMPUTER_ID, &child, None)
            .unwrap();
        let (_, resources) = bindings.bound_resources(&root).unwrap();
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
