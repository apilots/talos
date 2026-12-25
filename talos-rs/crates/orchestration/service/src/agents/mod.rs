//! User-defined Agents: registration, catalog, availability, and ACP bindings.
#[cfg(any(feature = "acp-provisioning", feature = "acp-antigravity", test))]
pub(crate) mod binding;
pub(crate) mod catalog;
pub(crate) mod definitions;
mod facade;
pub(crate) mod factory;
mod inventory;
#[cfg(feature = "acp-provisioning")]
pub(crate) mod provisioning;
pub(crate) mod retired;
pub(crate) use definitions::AgentDefinitions;

#[cfg(test)]
mod catalog_tests;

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
    #[cfg(any(test, feature = "test-support"))]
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
