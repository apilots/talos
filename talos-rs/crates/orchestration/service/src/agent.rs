//! Local Agent execution API backed by the same admission and execution contracts as RPC.
pub mod automation;
pub(crate) mod execution_history;
pub(crate) mod memory_reflection;
pub mod message_queue;
#[cfg(any(feature = "acp-provisioning", feature = "acp-antigravity", test))]
pub(crate) mod native_bindings;
pub mod session;
pub(crate) mod session_title;
pub(crate) mod session_tool;
pub(crate) mod subagent;
pub use crate::manager::definitions::AgentDefinitions;
use crate::runtime::ExecutionHost;
use agent_protocol::AgentHarness;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use talos_agent::ProviderInstanceKey;
use talos_error::{ErrorCode, TalosError, TalosResult};

pub(crate) type HarnessMap = HashMap<ProviderInstanceKey, Arc<dyn AgentHarness>>;

/// Exact lookup table mapping internal [`ProviderInstanceKey`] endpoints to an immutable
/// snapshot of local harnesses.
#[derive(Clone, Default)]
pub(crate) struct InstanceHarnesses {
    harnesses: Arc<RwLock<Arc<HarnessMap>>>,
}

impl InstanceHarnesses {
    pub(crate) fn new(
        entries: impl IntoIterator<Item = (ProviderInstanceKey, Arc<dyn AgentHarness>)>,
    ) -> Self {
        Self {
            harnesses: Arc::new(RwLock::new(Arc::new(entries.into_iter().collect()))),
        }
    }

    pub(crate) fn snapshot(&self) -> Arc<HarnessMap> {
        self.harnesses
            .read()
            .expect("InstanceHarnesses lock poisoned")
            .clone()
    }

    pub(crate) fn harness(&self, key: &ProviderInstanceKey) -> TalosResult<Arc<dyn AgentHarness>> {
        self.snapshot().get(key).cloned().ok_or_else(|| match key {
            ProviderInstanceKey::Shared(provider) => TalosError::new(
                ErrorCode::ProviderUnavailable,
                format!("Provider '{provider}' is unavailable on this Computer."),
            ),
            ProviderInstanceKey::Agent(agent_id) => TalosError::new(
                ErrorCode::ResourceNotFound,
                format!("Agent '{agent_id}' is not registered"),
            ),
        })
    }

    pub(crate) fn replace(
        &self,
        entries: impl IntoIterator<Item = (ProviderInstanceKey, Arc<dyn AgentHarness>)>,
    ) {
        let next = Arc::new(entries.into_iter().collect());
        let mut guard = self
            .harnesses
            .write()
            .expect("InstanceHarnesses lock poisoned");
        *guard = next;
    }

    #[cfg(test)]
    pub(crate) fn remove_if_same(
        &self,
        key: &ProviderInstanceKey,
        expected: &Arc<dyn AgentHarness>,
    ) -> bool {
        let mut guard = self
            .harnesses
            .write()
            .expect("InstanceHarnesses lock poisoned");
        let matches = guard
            .get(key)
            .is_some_and(|current| Arc::ptr_eq(current, expected));
        if matches {
            let mut next = (**guard).clone();
            next.remove(key);
            *guard = Arc::new(next);
        }
        matches
    }
}

impl crate::runtime::ExecutionRuntime {
    pub(crate) fn agent_definitions(&self) -> AgentDefinitions {
        self.agents.clone()
    }

    pub fn local_execution_engine(
        &self,
        host: &ExecutionHost,
        coordinator_id: &str,
    ) -> TalosResult<crate::coordinator::LocalExecutionEngine> {
        self.ensure_execution_host(host)?;
        host.execution.ensure_active()?;
        Ok(crate::coordinator::LocalExecutionEngine {
            engine: host.execution.clone(),
            coordinator_id: coordinator_id.to_owned(),
            bind: host.local_resources(),
        })
    }

    pub fn local_environment(
        &self,
        host: &ExecutionHost,
    ) -> TalosResult<Arc<dyn agent_protocol::NodeEnvironment>> {
        self.ensure_execution_host(host)?;
        host.execution.local_environment()
    }
}
