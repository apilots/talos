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
    invocation_id: String,
    turn_id: Option<String>,
    node_id: String,
    product: TalosWorkerResources,
    cancellation: tokio_util::sync::CancellationToken,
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
    history: Arc<crate::execution_history::WorkerExecutionHistory>,
    active: Arc<RwLock<HashMap<Key, BoundResources>>>,
    local: Arc<RwLock<Option<LocalResolver>>>,
    remote: Arc<RwLock<Option<AgentSessionDataClient>>>,
}
impl ResourceBindings {
    pub(crate) fn new(history: Arc<crate::execution_history::WorkerExecutionHistory>) -> Self {
        Self {
            history,
            active: Arc::default(),
            local: Arc::default(),
            remote: Arc::default(),
        }
    }
    pub(crate) fn resolver(&self, tools: Arc<talos_tools::ToolRegistry>) -> KernelResourceResolver {
        let bindings = self.clone();
        Arc::new(move |context| {
            let resources = bindings
                .active
                .read()
                .expect("Worker resource lock poisoned")
                .get(&(context.agent_id.clone(), context.session_id.clone()))
                .cloned();
            Ok(resources.map(|resources| KernelExecutionResources {
                session_history_reader: Arc::new(InvocationHistory {
                    history: bindings.history.clone(),
                    node_id: resources.node_id,
                }),
                memory_progress_store: bindings.history.clone(),
                attachment_reader: resources.product.attachment_reader,
                tool_executor: Arc::new(ResourceTools {
                    registry: tools.clone(),
                    check: None,
                    images: resources.product.tool_image_store,
                    control: resources.product.agent_control,
                    automation: resources.product.automation_control,
                }),
            }))
        })
    }
    /// Resolve the same policy-controlled tool registry as Kernel, fenced to this invocation.
    pub(crate) fn acp_resolver(
        &self,
        tools: Arc<talos_tools::ToolRegistry>,
        config: Arc<RwLock<talos_config::Config>>,
    ) -> talos_agent_provider_acp::AcpResourceResolver {
        let bindings = self.clone();
        Arc::new(move |context| {
            let context = context.clone();
            let tools = tools.clone();
            let config = config.clone();
            let bindings = bindings.clone();
            Box::pin(async move {
                let key = (
                    context.session.agent_id.clone(),
                    context.session.session_id.clone(),
                );
                let bound = {
                    let mut active = bindings
                        .active
                        .write()
                        .expect("Worker resource lock poisoned");
                    let bound = active.get_mut(&key).ok_or_else(unavailable)?;
                    if bound
                        .turn_id
                        .as_ref()
                        .is_some_and(|id| *id != context.turn_id)
                    {
                        return Err(unavailable());
                    }
                    bound.turn_id = Some(context.turn_id.clone());
                    bound.clone()
                };
                let expected = bound.invocation_id.clone();
                let active = bindings.active.clone();
                let check: Arc<dyn Fn() -> TalosResult<()> + Send + Sync> = Arc::new(move || {
                    if active
                        .read()
                        .expect("Worker resource lock poisoned")
                        .get(&key)
                        .is_some_and(|bound| bound.invocation_id == expected)
                    {
                        Ok(())
                    } else {
                        Err(unavailable())
                    }
                });
                let executor = Arc::new(ResourceTools {
                    registry: tools.clone(),
                    check: Some(check.clone()),
                    images: bound.product.tool_image_store,
                    control: bound.product.agent_control,
                    automation: bound.product.automation_control,
                });
                let mut kernel_config = config
                    .read()
                    .expect("Worker config lock poisoned")
                    .agent
                    .kernel
                    .clone();
                kernel_config.workspace_dir = context
                    .session
                    .workspace
                    .root
                    .to_string_lossy()
                    .into_owned();
                let params = talos_tools::ToolExecutionContextParams {
                    session_id: context.session.session_id.clone(),
                    turn_id: context.turn_id.clone(),
                    agent_id: context.session.agent_id.clone(),
                    workspace_id: context.session.workspace.workspace_id.clone(),
                    user_id: context.session.workspace.user_id.clone(),
                    project_root: context.working_directory.clone(),
                    kernel_config: Arc::new(kernel_config),
                };
                let cancellation = bound.cancellation;
                let tool_context =
                    talos_tools::build_tool_execution_context(executor.as_ref(), &params)
                        .await?
                        .with_sandbox_user_permission_mode(context.permission_mode)
                        .with_cancellation(talos_tools::InvocationCancellation::new(async move {
                            cancellation.cancelled().await;
                        }));
                check()?;
                Ok(
                    talos_agent_provider_acp::AcpToolResources::new(executor, tool_context, check)
                        .with_attachment_reader(
                            bound.product.attachment_reader,
                            talos_agent::TurnFileScope {
                                owner_user_id: context.session.workspace.user_id.clone(),
                                project_id: context.project_id.clone(),
                            },
                        ),
                )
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
        let resources = if let Some(local) = local {
            local(context.clone()).await?
        } else {
            let remote = self
                .remote
                .read()
                .expect("Worker resource lock poisoned")
                .clone()
                .ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::ServiceUnavailable,
                        "Worker product resources are unavailable.",
                    )
                })?;
            let client = remote.for_invocation(auth.clone(), context, caller.cloned())?;
            client_resources(client)
        };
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
                turn_id: caller.and_then(|caller| caller.turn_id.clone()),
                node_id: auth.node_id.clone(),
                product: resources,
                cancellation: tokio_util::sync::CancellationToken::new(),
            },
        );
        Ok(Box::new(ResourceGuard {
            active: self.active.clone(),
            key,
            id,
        }))
    }
}
fn unavailable() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "The admitted tool execution resources are no longer available.",
    )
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
            if let Some(bound) = active.remove(&self.key) {
                bound.cancellation.cancel();
            }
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

    pub(crate) fn resource_binder(&self) -> talos_agent::AgentInvocationResourceBinder {
        let resources = self.resource_bindings.clone();
        let namespace = self._execution_namespace.clone();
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
fn client_resources(client: AgentSessionDataClient) -> TalosWorkerResources {
    let shared = Arc::new(client.clone());
    TalosWorkerResources {
        attachment_reader: shared.clone(),
        tool_image_store: shared.clone(),
        agent_control: Some(shared.clone()),
        automation_control: Some(shared),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution_history::tests::{admit_turn, scope};
    use crate::rpc_host::tests::UnusedFiles;
    use talos_agent::{SessionHistoryReadParams, SessionHistoryWindow};

    struct CheckoutOnly(RwLock<std::path::PathBuf>);
    impl talos_tools::WorktreeControl for CheckoutOnly {
        fn execute(
            &self,
            _: String,
            _: talos_types::WorktreeRequest,
        ) -> talos_tools::WorktreeUpdateStream {
            unreachable!("This fixture only resolves the current checkout")
        }
        fn current_checkout<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
        ) -> talos_tools::CheckoutFuture<'a> {
            Box::pin(async { Ok(Some(self.0.read().unwrap().clone())) })
        }
    }

    #[tokio::test]
    async fn acp_tool_loans_expire_and_cannot_rebind_to_the_next_turn() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(
            talos_store::execution::WorkerExecutionStore::open(
                &directory.path().join("worker.sqlite"),
            )
            .await
            .unwrap(),
        );
        let bindings = ResourceBindings::new(Arc::new(
            crate::execution_history::WorkerExecutionHistory(store),
        ));
        let config = talos_config::Config::default();
        let model = talos_types::ModelInfo::from_provider_model(
            "test",
            talos_config::ProviderModelConfig {
                id: "model".into(),
                name: "Model".into(),
                context_window: 32768,
                reasoning: false,
                reasoning_effort: Default::default(),
                reasoning_efforts: None,
                reasoning_replay: Default::default(),
                request_parameters: Default::default(),
                speed: Default::default(),
                input: Vec::new(),
                cost: Default::default(),
            },
        );
        let mut session = scope();
        session.workspace.root = directory.path().to_owned();
        let mut context = agent_protocol::AgentContext {
            tree_identity: talos_types::SessionTreeIdentity::Primary,
            history_cursor: None,
            session: session.clone(),
            turn_id: "turn-1".into(),
            project_id: None,
            working_directory: None,
            environment: None,
            model,
            model_selection: talos_types::ModelSelection::without_reasoning(
                talos_types::ModelRef {
                    provider: "test".into(),
                    id: "model".into(),
                },
            ),
            permission_mode: talos_types::UserPermissionMode::AskForApproval,
        };
        let key = (session.agent_id.clone(), session.session_id.clone());
        let product = TalosWorkerResources {
            attachment_reader: Arc::new(UnusedFiles),
            tool_image_store: Arc::new(UnusedFiles),
            agent_control: None,
            automation_control: None,
        };
        bindings.active.write().unwrap().insert(
            key.clone(),
            BoundResources {
                invocation_id: "first".into(),
                turn_id: Some(context.turn_id.clone()),
                node_id: "worker".into(),
                product: product.clone(),
                cancellation: Default::default(),
            },
        );
        let guard = ResourceGuard {
            active: bindings.active.clone(),
            key: key.clone(),
            id: "first".into(),
        };
        let root = directory.path().canonicalize().unwrap();
        let first_checkout = root.join("first-checkout");
        let next_checkout = root.join("next-checkout");
        std::fs::create_dir(&first_checkout).unwrap();
        std::fs::create_dir(&next_checkout).unwrap();
        let checkout = Arc::new(CheckoutOnly(RwLock::new(first_checkout.clone())));
        let registry = Arc::new(talos_tools::ToolRegistry::default());
        registry.set_worktree_control(checkout.clone());
        let resolve = bindings.acp_resolver(registry, Arc::new(RwLock::new(config)));
        let first = resolve(&context).await.unwrap();
        assert!(first.check_active().is_ok());
        assert_eq!(first.context.project_root(), Some(first_checkout));
        *checkout.0.write().unwrap() = next_checkout.clone();
        assert_eq!(
            resolve(&context).await.unwrap().context.project_root(),
            Some(next_checkout)
        );
        drop(guard);
        assert!(first
            .check_active()
            .unwrap_err()
            .is_code(ErrorCode::ServiceUnavailable));
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            first.context.cancellation().unwrap().requested(),
        )
        .await
        .unwrap();
        context.turn_id = "turn-2".into();
        bindings.active.write().unwrap().insert(
            key,
            BoundResources {
                invocation_id: "second".into(),
                turn_id: Some(context.turn_id.clone()),
                node_id: "worker".into(),
                product,
                cancellation: Default::default(),
            },
        );
        assert!(resolve(&context).await.is_ok());
        context.turn_id = "turn-1".into();
        assert!(resolve(&context)
            .await
            .err()
            .unwrap()
            .is_code(ErrorCode::ServiceUnavailable));
        assert!(first
            .executor
            .build_function_invocation("call".into(), "Bash".into(), serde_json::json!({}))
            .unwrap_err()
            .is_code(ErrorCode::ServiceUnavailable));
    }

    #[tokio::test]
    async fn bound_sources_resolve_their_identity_and_share_evolving_worker_history() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(
            talos_store::execution::WorkerExecutionStore::open(
                &directory.path().join("worker.sqlite"),
            )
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
                    agent_control: None,
                    automation_control: None,
                })
            })
        }));
        let resolve = bindings.resolver(Arc::new(talos_tools::ToolRegistry::default()));
        let read = SessionHistoryReadParams {
            session_id: context.session_id.clone(),
            window: SessionHistoryWindow::Latest,
            limit: 10,
            message_limit: 64,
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
        let embedded = resolve(&context).unwrap().unwrap();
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
        assert_eq!(initial[0].turn.completed_event_seq, 4);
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
            .advance_processed_until_event_seq(&context.session_id, 0, 4)
            .await
            .unwrap();
        drop(embedded_guard);
        assert!(resolve(&context).unwrap().is_none());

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
        let registered = resolve(&context).unwrap().unwrap();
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
            4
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
        assert_eq!(evolved[1].turn.completed_event_seq, 8);
        registered
            .memory_progress_store
            .advance_processed_until_event_seq(&context.session_id, 4, 8)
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
            8
        );
        assert_eq!(
            embedded.session_history_reader.source_node_id().as_deref(),
            Some("embedded")
        );
        drop(registered_guard);
        assert!(resolve(&context).unwrap().is_none());
    }
}
