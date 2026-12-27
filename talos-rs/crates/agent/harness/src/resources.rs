//! Invocation-scoped authorization handles shared by parent and child sessions.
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

#[derive(Clone, Default)]
pub struct InvocationResources {
    active: Arc<RwLock<HashMap<Key, BoundResources>>>,
}
impl InvocationResources {
    pub fn bound_resources(
        &self,
        context: &AgentSessionContext,
    ) -> TalosResult<(String, SessionResources)> {
        let bound = self.bound(context)?;
        Ok((bound.node_id, bound.product))
    }

    fn bound(&self, context: &AgentSessionContext) -> TalosResult<BoundResources> {
        self.active
            .read()
            .expect("Execution resource lock poisoned")
            .get(&(
                crate::session_instance_key(context),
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

    pub fn inherit(
        &self,
        parent: &AgentSessionContext,
        node_id: &str,
        child: &AgentSessionContext,
    ) -> TalosResult<Box<dyn Send>> {
        let bound = self.bound(parent)?;
        if bound.node_id != node_id
            || parent.workspace.user_id != child.workspace.user_id
            || parent.workspace.workspace_id != child.workspace.workspace_id
        {
            return Err(TalosError::authorization_denied());
        }
        // Children can run before directory projection. Keep the authorized
        // file handles while installing a distinct child invocation.
        let mut product = bound.product;
        // Embedded children do not inherit the parent’s automation authority.
        product.session_owner = None;
        self.install(node_id, child, product)
    }

    pub fn install(
        &self,
        node_id: &str,
        context: &AgentSessionContext,
        resources: SessionResources,
    ) -> TalosResult<Box<dyn Send>> {
        let key = (
            crate::session_instance_key(context),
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
