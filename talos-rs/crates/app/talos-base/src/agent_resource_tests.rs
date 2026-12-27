//! Local resource scope uses the product owner's persisted Session binding.
use opendal::{services::Memory, Operator};
use std::{collections::BTreeMap, sync::Arc};
use talos_error::ErrorCode;
use talos_store::{file::SqliteFileStore, session::SessionStore};

use talos_store::session::{SessionRecord, SqliteSessionStore};
use talos_types::talos::{SessionSourceProvider, SessionSourceType};
use talos_types::{SessionConf, SessionUsage};

#[tokio::test]
async fn local_resource_scope_is_bound_to_the_persisted_session() {
    let storage = talos_store::in_memory_storage().await.unwrap();
    let sessions = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let home = tempfile::tempdir().unwrap();
    let files = Arc::new(
        talos_service::file::FileService::new(
            Arc::new(SqliteFileStore::new(&storage)),
            BTreeMap::from([(
                "local".to_string(),
                Operator::new(Memory::default()).unwrap().finish(),
            )]),
            talos_config::Config::default().storage.files,
            home.path().into(),
        )
        .unwrap(),
    );
    let bind = talos_service::local_session_resources(sessions.clone(), files);
    let record = session_record();
    sessions.insert_session_record(&record).await.unwrap();
    let context = agent_protocol::AgentSessionContext {
        session_kind: record.session_kind,
        definition: None,
        provider_kind: record.provider_kind,
        bound_agent_id: record.bound_agent_id.clone(),
        session_id: record.id.clone(),
        workspace: talos_config::Config::default()
            .resolve_workspace("default", "user-1")
            .unwrap(),
    };
    let resources = bind(context.clone()).await.unwrap();
    assert_eq!(resources.session_owner.as_deref(), Some("user-1"));
    let mut wrong_user = context.clone();
    wrong_user.workspace.user_id = "different-user".into();
    let mut wrong_workspace = context.clone();
    wrong_workspace.workspace.workspace_id = "other-workspace".into();
    let mut wrong_provider = context.clone();
    wrong_provider.provider_kind = talos_types::AgentProviderKind::Codex;
    let mut wrong_agent = context.clone();
    wrong_agent.bound_agent_id = Some("forged".into());
    for forged in [wrong_user, wrong_workspace, wrong_provider, wrong_agent] {
        assert!(matches!(bind(forged).await, Err(e) if e.is_code(ErrorCode::PermissionDenied)));
    }
    let mut unrelated = context;
    unrelated.session_id = "unrelated-session".into();
    assert!(matches!(bind(unrelated).await, Err(e) if e.is_code(ErrorCode::SessionNotFound)));
}

pub(crate) fn session_record() -> SessionRecord {
    SessionRecord {
        session_kind: talos_types::SessionKind::Standard,
        id: "session-1".into(),
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: None,
        tree_root_session_id: None,
        workspace_id: "default".into(),
        title: "Session".into(),
        user_id: "user-1".into(),
        source_type: SessionSourceType::System,
        source_provider: SessionSourceProvider::System,
        environment: None,
        created_at: 1,
        last_activity: 1,
        message_count: 0,
        latest_turn_seq: 0,
        usage: SessionUsage::default(),
        conf: SessionConf::default(),
        project_id: None,
        current_directory: None,
        pinned: false,
    }
}
