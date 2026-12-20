//! Immutable product capability handles for each accepted Worker invocation.
use crate::{resource_tools::ResourceTools, TalosWorker, TalosWorkerResources};
use agent_client::AgentSessionDataClient;
use agent_protocol::{AgentSessionContext, NodeAuth};
use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};
use talos_agent_provider_kernel::{KernelExecutionResources, KernelResourceResolver};
use talos_error::{ErrorCode, TalosError, TalosResult};

type Key = (String, String);
#[derive(Clone)]
struct BoundResources {
    auth: NodeAuth,
    invocation_id: String,
    node_id: String,
    product: TalosWorkerResources,
    delivery: bool,
}

struct InvocationHistory {
    history: Arc<crate::execution_history::WorkerExecutionHistory>,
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
    dyn Fn(
            AgentSessionContext,
        ) -> talos_agent::AgentFuture<'static, TalosResult<TalosWorkerResources>>
        + Send
        + Sync,
>;
#[derive(Clone)]
pub(crate) struct ResourceBindings {
    pub(crate) host: Arc<std::sync::OnceLock<std::sync::Weak<crate::WorkerRpcHost>>>,
    pub(crate) files: Arc<std::sync::OnceLock<Arc<crate::manager::files::FileService>>>,
    history: Arc<crate::execution_history::WorkerExecutionHistory>,
    active: Arc<RwLock<HashMap<Key, BoundResources>>>,
    local: Arc<RwLock<Option<LocalResolver>>>,
    remote: Arc<RwLock<Option<AgentSessionDataClient>>>,
}
impl ResourceBindings {
    pub(crate) fn new(history: Arc<crate::execution_history::WorkerExecutionHistory>) -> Self {
        Self {
            host: Arc::default(),
            files: Arc::default(),
            history,
            active: Arc::default(),
            local: Arc::default(),
            remote: Arc::default(),
        }
    }

    fn bound(&self, context: &AgentSessionContext) -> TalosResult<BoundResources> {
        self.active
            .read()
            .expect("Worker resource lock poisoned")
            .get(&(context.agent_id.clone(), context.session_id.clone()))
            .cloned()
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::PermissionDenied,
                    "No active Session file authorization.",
                )
            })
    }

    pub(crate) fn resolver(&self, tools: Arc<talos_tools::ToolRegistry>) -> KernelResourceResolver {
        let bindings = self.clone();
        Arc::new(move |context| {
            let resources = bindings.bound(context)?;
            Ok(KernelExecutionResources {
                session_history_reader: Arc::new(InvocationHistory {
                    history: bindings.history.clone(),
                    node_id: resources.node_id,
                }),
                memory_progress_store: bindings.history.clone(),
                attachment_reader: resources.product.attachment_reader,
                tool_executor: Arc::new(ResourceTools {
                    registry: tools.clone(),
                    images: resources.product.tool_image_store,
                    control: if resources.delivery {
                        Some(Arc::new(
                            crate::delivery_resource_binding::UnavailableProductResources,
                        ))
                    } else {
                        Some({
                            Arc::new(crate::agent::subagent::SubagentService {
                                store: bindings.history.0.clone(),
                                session: context.clone(),
                                execution: bindings
                                    .host
                                    .get()
                                    .cloned()
                                    .map(|host| (host, resources.auth.clone())),
                            }) as Arc<dyn talos_tools::AgentControl>
                        })
                    },
                    automation: if resources.delivery {
                        Some(
                            Arc::new(crate::delivery_resource_binding::UnavailableProductResources)
                                as Arc<dyn talos_tools::AutomationControl>,
                        )
                    } else {
                        bindings.host.get().map(|host| {
                            Arc::new(crate::agent::automation::ModelControl {
                                host: host.clone(),
                                auth: resources.auth,
                                session: context.clone(),
                                owner: resources.product.session_owner,
                            })
                                as Arc<dyn talos_tools::AutomationControl>
                        })
                    },
                }),
            })
        })
    }

    async fn bind(
        &self,
        auth: &NodeAuth,
        context: &AgentSessionContext,
        caller: Option<&agent_pb::CoordinatorCallContext>,
    ) -> TalosResult<Box<dyn Send>> {
        let local = self
            .local
            .read()
            .expect("Worker resource lock poisoned")
            .clone();
        let owner = self
            .host
            .get()
            .and_then(std::sync::Weak::upgrade)
            .map(|host| host.execution.authorized_account(auth))
            .transpose()?
            .flatten();
        let resources = if let Some(local) = local.filter(|_| owner.is_none()) {
            local(context.clone()).await?
        } else {
            if let Some(caller) = caller {
                let scope = agent_protocol::harness_pb::encode_session_context(context.clone());
                if caller.session.as_ref() != Some(&scope) {
                    return Err(TalosError::new(
                        ErrorCode::PermissionDenied,
                        "Resource callback scope does not match Session",
                    ));
                }
            }
            let owner = owner.ok_or_else(TalosError::authorization_denied)?;
            let service = self
                .files
                .get()
                .ok_or_else(|| TalosError::internal("Missing Worker file service"))?;
            let files =
                crate::manager::files::InvocationFiles::for_session(service.clone(), owner.clone());
            TalosWorkerResources {
                attachment_reader: files.clone(),
                tool_image_store: files,
                session_owner: Some(owner),
            }
        };
        self.install(auth, context, resources)
    }

    pub(crate) fn inherit(
        &self,
        parent: &AgentSessionContext,
        auth: &NodeAuth,
        child: &AgentSessionContext,
        lease_owner: Option<&str>,
    ) -> TalosResult<Box<dyn Send>> {
        let bound = self.bound(parent)?;
        if bound.node_id != auth.node_id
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
        self.install(auth, child, product)
    }

    fn install(
        &self,
        auth: &NodeAuth,
        context: &AgentSessionContext,
        resources: TalosWorkerResources,
    ) -> TalosResult<Box<dyn Send>> {
        self.insert_bound(auth, context, resources, false)
    }

    pub(crate) fn insert_bound(
        &self,
        auth: &NodeAuth,
        context: &AgentSessionContext,
        resources: TalosWorkerResources,
        delivery: bool,
    ) -> TalosResult<Box<dyn Send>> {
        let key = (context.agent_id.clone(), context.session_id.clone());
        let id = uuid::Uuid::new_v4().to_string();
        let mut active = self.active.write().expect("Worker resource lock poisoned");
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
                node_id: auth.node_id.clone(),
                auth: auth.clone(),
                product: resources,
                delivery,
            },
        );
        Ok(Box::new(ResourceGuard {
            active: self.active.clone(),
            key,
            id,
        }))
    }

    #[cfg(test)]
    pub(crate) fn set_local_resolver_for_test(&self, resolver: LocalResolver) {
        *self.local.write().expect("Worker resource lock poisoned") = Some(resolver);
    }
}

#[cfg(any(
    feature = "acp-codex",
    feature = "acp-pi",
    feature = "acp-antigravity",
    feature = "acp-claude"
))]
impl ResourceBindings {
    pub(crate) fn file_resources(
        &self,
        context: &AgentSessionContext,
    ) -> TalosResult<TalosWorkerResources> {
        Ok(self.bound(context)?.product)
    }

    pub(crate) async fn save_tool_file(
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
        let mut active = self.active.write().expect("Worker resource lock poisoned");
        if active
            .get(&self.key)
            .is_some_and(|resources| resources.invocation_id == self.id)
        {
            active.remove(&self.key);
        }
    }
}
impl TalosWorker {
    /// Connect media only to the current registered ingress. Host composition may
    /// select this connector after excluding its own local reservations; no local
    /// or arbitrary endpoint fallback is performed here.
    pub fn registered_desktop_connector(&self) -> talos_browser::DesktopConnector {
        let bindings = self.resource_bindings.clone();
        Arc::new(move |request| {
            let client = bindings
                .remote
                .read()
                .map_err(|_| TalosError::internal("Worker resource state is poisoned."))
                .and_then(|client| {
                    client.clone().ok_or_else(|| {
                        TalosError::new(
                            ErrorCode::ServiceUnavailable,
                            "The registered desktop ingress is unavailable.",
                        )
                    })
                });
            Box::pin(async move { client?.open_desktop_media(request).await })
        })
    }

    pub(crate) fn resource_binder(&self) -> crate::ingress::AgentInvocationResourceBinder {
        let resources = self.resource_bindings.clone();
        let namespace = self.execution_namespace.clone();
        Arc::new(move |auth, session, caller| {
            let resources = resources.clone();
            let namespace = namespace.clone();
            let (auth, session, caller) = (auth.clone(), session.clone(), caller.cloned());
            Box::pin(async move {
                let resources = resources.bind(&auth, &session, caller.as_ref()).await?;
                Ok(Box::new((resources, namespace)) as Box<dyn Send>)
            })
        })
    }
    /// Install the original product ports with their persisted invocation-scope
    /// check. Local history and callbacks never cross a transport boundary.
    pub fn use_local_resources(
        &self,
        resolver: impl Fn(
                AgentSessionContext,
            ) -> talos_agent::AgentFuture<'static, TalosResult<TalosWorkerResources>>
            + Send
            + Sync
            + 'static,
    ) {
        *self
            .resource_bindings
            .local
            .write()
            .expect("Worker resource lock poisoned") = Some(Arc::new(resolver));
    }
    pub(crate) fn use_remote_resource_rpc(&self, client: AgentSessionDataClient) {
        *self
            .resource_bindings
            .remote
            .write()
            .expect("Worker resource lock poisoned") = Some(client);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution_history::tests::{admit_turn, scope};
    use crate::rpc_host::tests::UnusedFiles;
    use talos_agent::{SessionHistoryReadParams, SessionHistoryWindow};

    #[tokio::test]
    async fn registered_children_inherit_only_the_active_accounts_file_binding() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(
            talos_agent_store::WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
                .await
                .unwrap(),
        );
        let bindings = ResourceBindings::new(Arc::new(
            crate::execution_history::WorkerExecutionHistory(store),
        ));
        let auth = NodeAuth {
            node_id: "registered".into(),
            token: "test".into(),
        };
        let parent = scope();
        let mut child = parent.clone();
        child.session_id = "child".into();
        let mut grandchild = child.clone();
        grandchild.session_id = "grandchild".into();
        let files = TalosWorkerResources {
            attachment_reader: Arc::new(UnusedFiles),
            tool_image_store: Arc::new(UnusedFiles),
            session_owner: Some("owner".into()),
        };
        let root = bindings.install(&auth, &parent, files.clone()).unwrap();
        assert!(bindings
            .inherit(&parent, &auth, &child, Some("other"))
            .is_err());
        let _child = bindings
            .inherit(&parent, &auth, &child, Some("owner"))
            .unwrap();
        drop(root);
        assert!(bindings
            .inherit(&parent, &auth, &grandchild, Some("owner"))
            .is_err());
        let _grandchild = bindings
            .inherit(&child, &auth, &grandchild, Some("owner"))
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
    async fn bound_sources_resolve_their_identity_and_share_evolving_worker_history() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(
            talos_agent_store::WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
                .await
                .unwrap(),
        );
        let context = scope();
        admit_turn(&store, &context, 0, 16, true).await;
        let bindings = ResourceBindings::new(Arc::new(
            crate::execution_history::WorkerExecutionHistory(store.clone()),
        ));
        *bindings.local.write().unwrap() = Some(Arc::new(|_| {
            Box::pin(async {
                Ok(TalosWorkerResources {
                    attachment_reader: Arc::new(UnusedFiles),
                    tool_image_store: Arc::new(UnusedFiles),
                    session_owner: None,
                })
            })
        }));
        let resolve = bindings.resolver(Arc::new(talos_tools::ToolRegistry::default()));
        let read = SessionHistoryReadParams {
            session_id: context.session_id.clone(),
            window: SessionHistoryWindow::Latest,
            limit: 10,
            message_limit: 64,
            exclude_delivery_inputs: false,
        };
        let embedded_guard = bindings
            .bind(
                &NodeAuth {
                    node_id: "embedded".into(),
                    token: "embedded-boundary".into(),
                },
                &context,
                None,
            )
            .await
            .unwrap();
        let embedded = resolve(&context).unwrap();
        assert_eq!(
            embedded.session_history_reader.source_node_id().as_deref(),
            Some("embedded")
        );
        let initial = embedded
            .session_history_reader
            .read(read.clone())
            .await
            .unwrap();
        assert_eq!(initial.len(), 1);
        assert_eq!(
            initial[0].turn.identity,
            talos_agent_api::AgentTurnRef::new(&context.session_id, "turn-0")
        );
        let first_end = initial[0].turn.completed_event_seq as u64;
        let talos_agent_api::AgentRunResult::Completed(output) = &initial[0].turn.result else {
            panic!("expected the seeded completed Turn")
        };
        assert_eq!(
            output
                .messages
                .iter()
                .map(|message| message.message_id.as_str())
                .collect::<Vec<_>>(),
            ["message-0", "tool-message-0"]
        );
        assert_eq!(
            output.messages,
            store
                .checkpoint(&initial[0].turn.identity)
                .await
                .unwrap()
                .unwrap()
                .messages
        );
        embedded
            .memory_progress_store
            .advance_processed_until_event_seq(&context.session_id, 0, first_end)
            .await
            .unwrap();
        drop(embedded_guard);
        assert!(
            matches!(resolve(&context), Err(error) if error.is_code(ErrorCode::PermissionDenied))
        );

        let registered_guard = bindings
            .bind(
                &NodeAuth {
                    node_id: "registered-worker".into(),
                    token: "registered-boundary".into(),
                },
                &context,
                None,
            )
            .await
            .unwrap();
        let registered = resolve(&context).unwrap();
        assert_eq!(
            registered
                .session_history_reader
                .source_node_id()
                .as_deref(),
            Some("registered-worker")
        );
        assert_eq!(
            registered
                .session_history_reader
                .read(read.clone())
                .await
                .unwrap(),
            initial
        );
        assert_eq!(
            registered
                .memory_progress_store
                .processed_until_event_seq(&context.session_id)
                .await
                .unwrap(),
            first_end
        );
        admit_turn(&store, &context, 1, 24, true).await;
        let evolved = registered
            .session_history_reader
            .read(read.clone())
            .await
            .unwrap();
        assert_eq!(evolved.len(), 2);
        assert_eq!(
            evolved[1].turn.identity,
            talos_agent_api::AgentTurnRef::new(&context.session_id, "turn-1")
        );
        let second_end = evolved[1].turn.completed_event_seq as u64;
        assert!(second_end > first_end);
        registered
            .memory_progress_store
            .advance_processed_until_event_seq(&context.session_id, first_end, second_end)
            .await
            .unwrap();
        assert_eq!(
            embedded.session_history_reader.read(read).await.unwrap(),
            evolved
        );
        assert_eq!(
            embedded
                .memory_progress_store
                .processed_until_event_seq(&context.session_id)
                .await
                .unwrap(),
            second_end
        );
        assert_eq!(
            embedded.session_history_reader.source_node_id().as_deref(),
            Some("embedded")
        );
        drop(registered_guard);
        assert!(
            matches!(resolve(&context), Err(error) if error.is_code(ErrorCode::PermissionDenied))
        );
    }

    #[tokio::test]
    async fn local_tools_list_and_wait_without_reverse_subagent_calls() {
        use talos_types::{
            AgentCaller, AgentTarget, ListSubagentsRequest, SubagentOutcome, SubagentRef,
            WaitSubagentRequest,
        };
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(
            talos_agent_store::WorkerExecutionStore::open(&home.path().join("worker.sqlite"))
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
            agent_id: root.agent_id.clone(),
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
                    agent_id: child.agent_id.clone(),
                    model_selection: None,
                    created_at: 1,
                    last_activity: 1,
                }],
                true,
            )
            .await
            .unwrap();
        admit_turn(&store, &child, 1, 16, true).await;
        let bindings = ResourceBindings::new(Arc::new(
            crate::execution_history::WorkerExecutionHistory(store),
        ));
        let expected = root.clone();
        *bindings.local.write().unwrap() = Some(Arc::new(move |scope| {
            assert_eq!(scope, expected);
            Box::pin(async {
                Ok(TalosWorkerResources {
                    attachment_reader: Arc::new(UnusedFiles),
                    tool_image_store: Arc::new(UnusedFiles),
                    session_owner: None,
                })
            })
        }));
        let _guard = bindings
            .bind(
                &NodeAuth {
                    node_id: "embedded".into(),
                    token: "local".into(),
                },
                &root,
                None,
            )
            .await
            .unwrap();
        let _child_guard = bindings
            .inherit(
                &root,
                &NodeAuth {
                    node_id: "embedded".into(),
                    token: "local".into(),
                },
                &child,
                None,
            )
            .unwrap();
        let resolve = bindings.resolver(Arc::new(talos_tools::ToolRegistry::default()));
        let tools = resolve(&root).unwrap().tool_executor;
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
