use super::{Actor, CreateSessionRequest, ResourceAccessService};
use crate::test_support::test_session_record;
use std::path::PathBuf;
use std::sync::Arc;
use talos_store::project::StorageProjectStore;
use talos_store::session::SessionRecord;
use talos_types::talos::{SessionSource, SessionSourceProvider, SessionSourceType};
use talos_types::{
    AgentTurnRef, ModelRef, ModelSelection, SessionConf, SessionListRequest, TalosConfig,
};

use crate::test_support::{NoopAgentCoordinator, RecordingSessionStore};

async fn recording_access_service(
    coordinator: Arc<dyn talos_coordinator::AgentCoordinator>,
    store: Arc<RecordingSessionStore>,
) -> ResourceAccessService {
    let mut config = TalosConfig::default();
    config.llm.model = "default".into();
    config.llm.anthropic.models = vec![talos_config::ProviderModelConfig {
        name: "Default test model".into(),
        context_window: 32_768,
        ..talos_config::ProviderModelConfig::new("default")
    }];
    let project_store = Arc::new(StorageProjectStore::in_memory().await.unwrap());
    let sessions = Arc::new(
        crate::test_support::session_service(store, project_store.clone(), config.clone()).await,
    );
    let projects = Arc::new(crate::project::ProjectService::new(project_store));
    ResourceAccessService::with_services(
        crate::test_support::with_environment(coordinator, config).await,
        sessions,
        projects,
        false,
        None,
    )
}

fn record_for(
    user_id: &str,
    session_id: &str,
    project_id: Option<String>,
    current_directory: Option<PathBuf>,
) -> SessionRecord {
    let conf = SessionConf {
        model_selection: Some(ModelSelection::without_reasoning(ModelRef {
            provider: "anthropic".to_string(),
            id: "default".to_string(),
        })),
        ..SessionConf::default()
    };
    SessionRecord {
        user_id: user_id.to_string(),
        source_type: SessionSourceType::Http,
        source_provider: SessionSourceProvider::Http,
        channel_id: Some("web".to_string()),
        created_at: 0,
        last_activity: 0,
        conf,
        project_id,
        current_directory,
        ..test_session_record(session_id)
    }
}

#[tokio::test]
async fn list_sessions_scopes_query_to_actor() {
    let store = Arc::new(RecordingSessionStore::from_records(vec![
        record_for("member-user", "session-1", None, None),
        record_for("other-user", "session-2", None, None),
    ]));
    let access = recording_access_service(Arc::new(NoopAgentCoordinator), store.clone()).await;

    let sessions = access
        .list_sessions(
            &Actor::regular("member-user"),
            SessionListRequest::default(),
        )
        .await
        .expect("list_sessions should succeed");

    assert_eq!(sessions.len(), 1);
    assert_eq!(
        store.listed_queries.lock().unwrap()[0].user_id.as_deref(),
        Some("member-user")
    );
}

#[tokio::test]
async fn regular_actor_cannot_load_another_users_session() {
    let store = Arc::new(RecordingSessionStore::from_records(vec![record_for(
        "other-user",
        "session-1",
        None,
        None,
    )]));
    let access = recording_access_service(Arc::new(NoopAgentCoordinator), store.clone()).await;

    let error = access
        .load_session(&Actor::regular("member-user"), "session-1")
        .await
        .expect_err("other user session should be hidden");
    assert!(error.is_code(talos_error::ErrorCode::ResourceNotFound));
}

#[tokio::test]
async fn retired_talo_history_uses_the_owners_current_cloud_access() {
    let mut session = record_for("owner", "archive", None, None);
    session.session_kind = talos_types::SessionKind::Talo;
    session.execution_node_id = "retired-worker".into();
    let store = Arc::new(RecordingSessionStore::from_records(vec![session]));
    let access = recording_access_service(Arc::new(NoopAgentCoordinator), store).await;
    let actor = Actor::regular("owner");
    assert!(access
        .load_session(&actor, "archive")
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::PermissionDenied));
    let actor = actor.with_user_type(talos_auth::UserType::Max);
    assert_eq!(
        access.load_session(&actor, "archive").await.unwrap().id,
        "archive"
    );
}

#[tokio::test]
async fn child_session_rejects_ordinary_external_access() {
    let mut child = record_for("member-user", "child-1", None, None);
    child.tree_identity = talos_store::session::SessionTreeIdentity::Subagent {
        parent: AgentTurnRef {
            session_id: "parent-1".to_string(),
            turn_id: "turn-parent".to_string(),
        },
        tree_root_session_id: "parent-1".to_string(),
        path: "/root/child_1".parse().unwrap(),
    };
    let store = Arc::new(RecordingSessionStore::from_records(vec![child]));
    let access = recording_access_service(Arc::new(NoopAgentCoordinator), store).await;
    let actor = Actor::regular("member-user");

    assert!(access
        .load_session(&actor, "child-1")
        .await
        .is_err_and(|error| error.is_code(talos_error::ErrorCode::InvalidRequest)));
}

#[tokio::test]
async fn open_mode_actor_only_sees_anonymous_sessions() {
    let store = Arc::new(RecordingSessionStore::from_records(vec![
        record_for("anonymous", "session-anonymous", None, None),
        record_for("member-user", "session-member", None, None),
    ]));
    let access = recording_access_service(Arc::new(NoopAgentCoordinator), store.clone()).await;

    let sessions = access
        .list_sessions(&Actor::regular("anonymous"), SessionListRequest::default())
        .await
        .expect("list should succeed");

    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, "session-anonymous");
}

#[tokio::test]
async fn creating_session_uses_actor_user_id() {
    let store = Arc::new(RecordingSessionStore::default());
    let access = recording_access_service(Arc::new(NoopAgentCoordinator), store.clone()).await;
    let source = SessionSource::http();

    let session = access
        .create_session(
            &Actor::regular("member-user"),
            CreateSessionRequest {
                agent_id: None,
                node_id: None,
                session_id: "session-created".to_string(),
                source,
                model_selection: None,
                user_permission_mode: None,
                project_id: None,
                current_directory: None,
            },
        )
        .await
        .expect("session should be created");

    assert_eq!(session.user_id, "member-user");
    assert_eq!(session.execution_node_id, "embedded");
    assert_eq!(store.records.lock().unwrap()[0].user_id, "member-user");
}

#[tokio::test]
async fn legacy_history_is_local_only_even_for_the_same_authenticated_owner() {
    let store = Arc::new(RecordingSessionStore::from_records(vec![record_for(
        "owner", "old", None, None,
    )]));
    store.legacy_sessions.lock().unwrap().insert("old".into());
    let access = recording_access_service(Arc::new(NoopAgentCoordinator), store).await;
    let local = Actor::regular("owner");
    assert_eq!(access.load_session(&local, "old").await.unwrap().id, "old");
    let remote = local.with_request_origin(talos_auth::ProductRequestOrigin::RemoteProduct);
    assert!(access
        .load_session(&remote, "old")
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));
}
