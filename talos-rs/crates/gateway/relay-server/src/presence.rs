use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use uuid::Uuid;

/// Lightweight, read-only connection presence handle shared between Relay and Directory.
/// Holds no owning reference back to `RelayServer` or `ConnectionsDirectory`.
#[derive(Clone, Default)]
pub struct RelayPresence {
    connected: Arc<RwLock<HashMap<String, Uuid>>>,
}

impl RelayPresence {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_connected(&self, computer_id: &str) -> bool {
        let guard = self
            .connected
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.contains_key(computer_id)
    }

    pub(crate) fn mark_connected(&self, computer_id: &str, connection_id: Uuid) {
        let mut guard = self
            .connected
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.insert(computer_id.to_owned(), connection_id);
    }

    pub(crate) fn mark_disconnected(&self, computer_id: &str, connection_id: Uuid) {
        let mut guard = self
            .connected
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard
            .get(computer_id)
            .is_some_and(|existing| *existing == connection_id)
        {
            guard.remove(computer_id);
        }
    }
}
