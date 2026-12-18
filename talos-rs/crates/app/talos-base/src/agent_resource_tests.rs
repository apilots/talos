//! Local resource scope uses the product owner's persisted Session binding.
use super::*;

use talos_store::session::{DatabaseSessionStore, SessionTreeIdentity};
use talos_types::talos::{SessionSourceProvider, SessionSourceType};
use talos_types::{SessionConf, SessionUsage};

#[tokio::test]
async fn local_resource_scope_is_bound_to_the_persisted_session() {
    let storage = talos_store::in_memory_storage().await.unwrap();
    let sessions = DatabaseSessionStore::new(storage).await.unwrap();
    let mut record = session_record();
    record.execution_node_id = "embedded".into();
    sessions.insert_session_record(&record).await.unwrap();
    let context = agent_protocol::AgentSessionContext {
        definition: None,
        agent_id: record.agent_id.clone(),
        session_id: record.id.clone(),
        workspace: talos_config::Config::default()
            .resolve_workspace("default", "user-1")
            .unwrap(),
    };
    authorize_local_session(&sessions, &context).await.unwrap();
    let mut forged = context.clone();
    forged.workspace.user_id = "different-user".into();
    assert!(authorize_local_session(&sessions, &forged)
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    let mut unrelated = context;
    unrelated.session_id = "unrelated-session".into();
    assert!(authorize_local_session(&sessions, &unrelated)
        .await
        .is_err());
}

pub(crate) fn session_record() -> SessionRecord {
    SessionRecord {
        session_kind: talos_types::SessionKind::Standard,
        id: "session-1".into(),
        agent_id: "talos".into(),
        execution_node_id: "laptop-1".into(),
        tree_identity: SessionTreeIdentity::Primary,
        workspace_id: "default".into(),
        title: "Session".into(),
        user_id: "user-1".into(),
        source_type: SessionSourceType::System,
        source_provider: SessionSourceProvider::System,
        channel_id: None,
        thread_id: None,
        environment: None,
        created_at: 1,
        last_activity: 1,
        message_count: 0,
        latest_turn_seq: 0,
        memory_processed_until_event_seq: 0,
        usage: SessionUsage::default(),
        conf: SessionConf::default(),
        project_id: None,
        current_directory: None,
        pinned: false,
    }
}
