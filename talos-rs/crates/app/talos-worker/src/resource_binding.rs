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
    node_id: String,
    product: TalosWorkerResources,
    swarm_control: Option<Arc<dyn talos_tools::SwarmControl>>,
    swarm_role: talos_tools::SwarmToolRole,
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
type LocalSwarmResolver = Arc<
    dyn Fn(
            AgentSessionContext,
        ) -> talos_agent::AgentFuture<
            'static,
            TalosResult<Option<Arc<dyn talos_tools::SwarmControl>>>,
        > + Send
        + Sync,
>;
#[derive(Clone)]
pub(crate) struct ResourceBindings {
    history: Arc<crate::execution_history::WorkerExecutionHistory>,
    active: Arc<RwLock<HashMap<Key, BoundResources>>>,
    local: Arc<RwLock<Option<LocalResolver>>>,
    local_swarm: Arc<RwLock<Option<LocalSwarmResolver>>>,
    swarm_control: Arc<RwLock<Option<Arc<dyn talos_tools::SwarmControl>>>>,
    remote: Arc<RwLock<Option<AgentSessionDataClient>>>,
}
impl ResourceBindings {
    pub(crate) fn new(history: Arc<crate::execution_history::WorkerExecutionHistory>) -> Self {
        Self {
            history,
            active: Arc::default(),
            local: Arc::default(),
            local_swarm: Arc::default(),
            swarm_control: Arc::default(),
            remote: Arc::default(),
        }
    }

    fn bound(&self, context: &AgentSessionContext) -> Option<BoundResources> {
        self.active
            .read()
            .expect("Worker resource lock poisoned")
            .get(&(context.agent_id.clone(), context.session_id.clone()))
            .cloned()
    }

    pub(crate) fn resolver(&self, tools: Arc<talos_tools::ToolRegistry>) -> KernelResourceResolver {
        let bindings = self.clone();
        Arc::new(move |context| {
            let resources = bindings.bound(context);
            Ok(resources.map(|resources| KernelExecutionResources {
                session_history_reader: Arc::new(InvocationHistory {
                    history: bindings.history.clone(),
                    node_id: resources.node_id,
                }),
                memory_progress_store: bindings.history.clone(),
                attachment_reader: resources.product.attachment_reader,
                tool_executor: Arc::new(ResourceTools {
                    registry: tools.clone(),
                    images: resources.product.tool_image_store,
                    control: resources.product.agent_control,
                    automation: resources.product.automation_control,
                    swarm: resources.swarm_control,
                    swarm_role: resources.swarm_role,
                }),
            }))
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
        let local_swarm = self
            .local_swarm
            .read()
            .expect("Worker resource lock poisoned")
            .clone();
        let swarm_control = if let Some(local_swarm) = local_swarm {
            local_swarm(context.clone()).await?
        } else {
            self.swarm_control
                .read()
                .expect("Worker resource lock poisoned")
                .clone()
        };
        let swarm_role = match &swarm_control {
            Some(control) => control.session_role(&context.session_id).await?,
            None => talos_tools::SwarmToolRole::Hidden,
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
        talos_tools::get_session_tool_state(&context.session_id).set_swarm_role(Some(swarm_role));
        active.insert(
            key.clone(),
            BoundResources {
                invocation_id: id.clone(),
                node_id: auth.node_id.clone(),
                product: resources,
                swarm_control,
                swarm_role,
            },
        );
        Ok(Box::new(ResourceGuard {
            active: self.active.clone(),
            key,
            id,
        }))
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
        self.bound(context)
            .map(|bound| bound.product)
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::PermissionDenied,
                    "No active Session file authorization.",
                )
            })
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
            talos_tools::get_session_tool_state(&self.key.1).set_swarm_role(None);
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

    /// Install a shared Swarm collaboration port for local Worker invocations.
    pub fn set_swarm_control(&self, control: Arc<dyn talos_tools::SwarmControl>) {
        *self
            .resource_bindings
            .swarm_control
            .write()
            .expect("Worker resource lock poisoned") = Some(control);
    }

    /// Install an invocation-scoped Swarm collaboration port resolver.
    pub fn use_local_swarm_control(
        &self,
        resolver: impl Fn(
                AgentSessionContext,
            ) -> talos_agent::AgentFuture<
                'static,
                TalosResult<Option<Arc<dyn talos_tools::SwarmControl>>>,
            > + Send
            + Sync
            + 'static,
    ) {
        *self
            .resource_bindings
            .local_swarm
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
    let shared = Arc::new(crate::ingress::WorkerSessionResources::new(client));
    TalosWorkerResources {
        attachment_reader: shared.clone(),
        tool_image_store: shared.clone(),
        agent_control: Some(shared.clone()),
        automation_control: Some(shared),
    }
}

#[cfg(test)]
#[path = "resource_binding_tests.rs"]
mod tests;
