use super::*;
use crate::session::{DatabaseSessionStore, SessionRecord};
use crate::sqlite_helpers::file_backed_session_store;
use crate::test_support::test_session_record;

#[path = "agent_execution_idempotency_tests.rs"]
mod idempotency_tests;

struct TestStore {
    store: DatabaseSessionStore,
    _directory: tempfile::TempDir,
}

impl std::ops::Deref for TestStore {
    type Target = DatabaseSessionStore;
    fn deref(&self) -> &Self::Target {
        &self.store
    }
}

async fn store() -> TestStore {
    let record: SessionRecord = test_session_record("session-1");
    let (store, _, directory) = file_backed_session_store("agent-execution.db", &record).await;
    TestStore {
        store,
        _directory: directory,
    }
}
