//! Callable Agent routes shared by execution composition and transport projections.
use agent_protocol::AgentHarness;
use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};
use talos_error::{ErrorCode, TalosError, TalosResult};

// A missing Harness denotes a known Agent whose Provider is unavailable.
type Routes = HashMap<String, Option<Arc<dyn AgentHarness>>>;

#[derive(Clone, Default)]
pub struct AgentRouter {
    routes: Arc<RwLock<Routes>>,
}

impl AgentRouter {
    pub fn new(harnesses: Vec<(String, Arc<dyn AgentHarness>)>) -> Self {
        Self {
            routes: Arc::new(RwLock::new(
                harnesses
                    .into_iter()
                    .map(|(id, harness)| (id, Some(harness)))
                    .collect(),
            )),
        }
    }

    /// Publish callable routes without replacing active Harness instances.
    pub fn replace(&self, harnesses: Vec<(String, Option<Arc<dyn AgentHarness>>)>) {
        *self.routes.write().expect("Agent routes lock poisoned") = harnesses.into_iter().collect();
    }

    pub fn harness(&self, agent_id: &str) -> TalosResult<Arc<dyn AgentHarness>> {
        match self
            .routes
            .read()
            .expect("Agent routes lock poisoned")
            .get(agent_id)
        {
            Some(Some(harness)) => Ok(harness.clone()),
            Some(None) => Err(TalosError::new(
                ErrorCode::ProviderUnavailable,
                "Agent Provider is unavailable on this Computer",
            )),
            None => Err(TalosError::new(
                ErrorCode::ResourceNotFound,
                "Agent Harness is not registered",
            )),
        }
    }

    /// A completed shutdown must not remove a newly published replacement.
    pub fn remove_if_same(&self, agent_id: &str, harness: &Arc<dyn AgentHarness>) {
        let mut routes = self.routes.write().expect("Agent routes lock poisoned");
        if routes
            .get(agent_id)
            .and_then(Option::as_ref)
            .is_some_and(|current| Arc::ptr_eq(current, harness))
        {
            routes.remove(agent_id);
        }
    }
}
