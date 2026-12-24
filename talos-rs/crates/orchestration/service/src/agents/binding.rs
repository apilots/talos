use std::sync::Arc;
use talos_agent::{AgentFuture, AgentResult};
use talos_agent_provider_acp::{AcpBindingKey, AcpBindingStore};
use talos_store::{NativeBindingKey, SqliteExecutionStore};

/// Durable SQLite-backed implementation of [`AcpBindingStore`] owned by Service.
#[derive(Clone)]
pub(crate) struct SqliteAcpBindingStore(pub(crate) Arc<SqliteExecutionStore>);

fn store_key(key: &AcpBindingKey) -> NativeBindingKey<'_> {
    NativeBindingKey {
        provider_id: &key.provider_id,
        provider_kind: key.provider_kind,
        workspace_id: &key.workspace_id,
        user_id: &key.user_id,
        bound_agent_id: key.bound_agent_id.as_deref(),
        session_id: &key.session_id,
    }
}

impl AcpBindingStore for SqliteAcpBindingStore {
    fn load<'a>(&'a self, key: &'a AcpBindingKey) -> AgentFuture<'a, AgentResult<Option<String>>> {
        Box::pin(async move { self.0.load_native_binding(store_key(key)).await })
    }

    fn save<'a>(
        &'a self,
        key: &'a AcpBindingKey,
        payload_json: String,
    ) -> AgentFuture<'a, AgentResult<()>> {
        Box::pin(async move {
            self.0
                .save_native_binding(store_key(key), &payload_json)
                .await
        })
    }

    fn create<'a>(
        &'a self,
        key: &'a AcpBindingKey,
        payload_json: String,
    ) -> AgentFuture<'a, AgentResult<()>> {
        Box::pin(async move {
            self.0
                .create_native_binding(store_key(key), &payload_json)
                .await
        })
    }

    fn delete<'a>(&'a self, key: &'a AcpBindingKey) -> AgentFuture<'a, AgentResult<()>> {
        Box::pin(async move { self.0.delete_native_binding(store_key(key)).await })
    }
}
