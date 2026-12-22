use super::{Actor, CreateSessionRequest, ResourceAccessService};
use crate::test_support::{
    counting_storage::CountingStorage, test_session_record, NoopAgentCoordinator,
};
use std::sync::Arc;
use talos_storage::Storage;
use talos_store::project::StorageProjectStore;
use talos_store::session::{DatabaseSessionStore, SessionRecord, SessionStore};
use talos_types::talos::{SessionSource, SessionSourceProvider, SessionSourceType};
use talos_types::{ModelRef, ModelSelection, SessionConf, SessionListRequest, TalosConfig};

async fn access_service(
    records: impl IntoIterator<Item = SessionRecord>,
) -> (ResourceAccessService, Arc<CountingStorage>) {
    let (access, storage, _) = access_service_with_store(records).await;
    (access, storage)
}

async fn access_service_with_store(
    records: impl IntoIterator<Item = SessionRecord>,
) -> (
    ResourceAccessService,
    Arc<CountingStorage>,
    Arc<DatabaseSessionStore>,
) {
    let storage = CountingStorage::in_memory().await;
    let store = Arc::new(DatabaseSessionStore::new(storage.clone()).await.unwrap());
    let mut config = TalosConfig::default();
    config.llm.model = "default".into();
    config.llm.anthropic.models = vec![talos_config::ProviderModelConfig {
        name: "Default test model".into(),
        context_window: 32_768,
        ..talos_config::ProviderModelConfig::new("default")
    }];
    let project_store = Arc::new(StorageProjectStore::new(storage.clone()).await.unwrap());
    let coordinator =
        crate::test_support::with_environment(Arc::new(NoopAgentCoordinator), config.clone()).await;
    let sessions = Arc::new(crate::session::SessionService::new(
        store.clone(),
        project_store.clone(),
        coordinator.clone(),
    ));
    for record in records {
        sessions
            .save_initial_settings(&record, &record.user_id)
            .await
            .unwrap();
        store.insert_session_record(&record).await.unwrap();
    }
    let projects = Arc::new(crate::project::ProjectService::new(project_store));
    (
        ResourceAccessService::with_services(coordinator, sessions, projects, false, None),
        storage,
        store,
    )
}

fn record_for(user_id: &str, session_id: &str) -> SessionRecord {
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
        created_at: 0,
        last_activity: 0,
        conf,
        ..test_session_record(session_id)
    }
}

#[tokio::test]
async fn list_sessions_scopes_query_to_actor() {
    let (access, storage) = access_service([
        record_for("member-user", "session-1"),
        SessionRecord {
            last_activity: 10,
            ..record_for("other-user", "session-2")
        },
    ])
    .await;

    let sessions = access
        .list_sessions(
            &Actor::regular("member-user"),
            SessionListRequest {
                limit: Some(1),
                ..Default::default()
            },
        )
        .await
        .expect("list_sessions should succeed");

    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].session.user_id, "member-user");
    assert_eq!(
        storage.session_list_user.lock().unwrap().as_deref(),
        Some("member-user")
    );
}

#[tokio::test]
async fn regular_actor_cannot_load_another_users_session() {
    let (access, _) = access_service([record_for("other-user", "session-1")]).await;

    let error = access
        .load_session(&Actor::regular("member-user"), "session-1")
        .await
        .expect_err("other user session should be hidden");
    assert!(error.is_code(talos_error::ErrorCode::ResourceNotFound));
}

#[tokio::test]
async fn retired_talo_history_uses_the_owners_current_cloud_access() {
    let mut session = record_for("owner", "archive");
    session.session_kind = talos_types::SessionKind::Talo;
    session.execution_node_id = "retired-worker".into();
    let (access, _) = access_service([session]).await;
    let actor = Actor::regular("owner");
    assert!(access
        .load_session(&actor, "archive")
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::PermissionDenied));
    let actor = actor.with_user_type(talos_auth::UserType::Max);
    assert_eq!(
        access
            .load_history_session(&actor, "archive")
            .await
            .unwrap()
            .id,
        "archive"
    );
    // Cloud access allows the binding, but does not create a remote authority.
    assert!(access
        .load_session(&actor, "archive")
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::PermissionDenied));
}

#[tokio::test]
async fn child_session_rejects_ordinary_external_access() {
    let mut child = record_for("member-user", "child-1");
    child.tree_root_session_id = Some("parent-1".to_string());
    let root = record_for("member-user", "parent-1");
    let (access, _) = access_service([root, child]).await;
    let actor = Actor::regular("member-user");

    assert_eq!(
        access
            .load_history_session(&actor, "child-1")
            .await
            .unwrap()
            .id,
        "child-1"
    );
    assert!(access
        .load_history_session(&Actor::regular("stranger"), "child-1")
        .await
        .is_err());
    assert!(access
        .load_session(&actor, "child-1")
        .await
        .is_err_and(|error| error.is_code(talos_error::ErrorCode::InvalidRequest)));
}

#[tokio::test]
async fn open_mode_actor_only_sees_anonymous_sessions() {
    let (access, _) = access_service([
        record_for("anonymous", "session-anonymous"),
        record_for("member-user", "session-member"),
    ])
    .await;

    let sessions = access
        .list_sessions(&Actor::regular("anonymous"), SessionListRequest::default())
        .await
        .expect("list should succeed");

    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].session.id, "session-anonymous");
}

#[tokio::test]
async fn creating_session_uses_actor_user_id() {
    let (access, _) = access_service([]).await;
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
    let saved = access
        .sessions
        .load_record(&session.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.user_id, "member-user");
}

#[tokio::test]
async fn read_only_history_is_local_only_even_for_the_same_authenticated_owner() {
    let (access, storage) = access_service([record_for("owner", "old")]).await;
    storage
        .execute(
            "UPDATE sessions SET read_only = 1 WHERE session_key = ?",
            &["old"],
        )
        .await
        .unwrap();
    let local = Actor::regular("owner");
    assert_eq!(
        access.load_session(&local, "old").await.unwrap().1.id,
        "old"
    );
    let remote = local.with_request_origin(talos_auth::ProductRequestOrigin::RemoteProduct);
    assert!(access
        .load_session(&remote, "old")
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));
}

#[tokio::test]
async fn read_only_local_session_hydrates_persisted_display_and_falls_back_cleanly() {
    let mut persisted = record_for("owner", "persisted-read-only");
    persisted.conf.model_selection = Some(ModelSelection::without_reasoning(ModelRef {
        provider: "anthropic".to_string(),
        id: "claude-archive".to_string(),
    }));
    let expected_selection = persisted.conf.model_selection.clone().unwrap();

    let (access, storage, store) = access_service_with_store([persisted]).await;
    let legacy = record_for("owner", "legacy-read-only");
    store.insert_session_record(&legacy).await.unwrap();
    for id in ["persisted-read-only", "legacy-read-only"] {
        storage
            .execute(
                "UPDATE sessions SET read_only = 1 WHERE session_key = ?",
                &[id],
            )
            .await
            .unwrap();
    }

    let local = Actor::regular("owner");
    let (admission, hydrated) = access
        .load_session_for_read(&local, "persisted-read-only", false)
        .await
        .expect("persisted read-only local session should hydrate");
    assert!(admission.is_none());
    let info = access.sessions.session_info(&hydrated).await.unwrap();
    assert_eq!(info.id, "persisted-read-only");
    assert_eq!(info.title, talos_types::DEFAULT_SESSION_TITLE);
    assert_eq!(info.model_selection, expected_selection);

    let (admission, fallback) = access
        .load_session_for_read(&local, "legacy-read-only", false)
        .await
        .expect("read-only local session without display should fall back cleanly");
    assert!(admission.is_none());
    let fallback_info = access.sessions.session_info(&fallback).await.unwrap();
    assert_eq!(fallback_info.id, "legacy-read-only");
    assert_eq!(fallback_info.title, talos_types::DEFAULT_SESSION_TITLE);
    assert_eq!(
        fallback_info.model_selection,
        ModelSelection::without_reasoning(ModelRef {
            provider: "anthropic".to_string(),
            id: "default".to_string(),
        })
    );

    let remote = local.with_request_origin(talos_auth::ProductRequestOrigin::RemoteProduct);
    for id in ["persisted-read-only", "legacy-read-only"] {
        assert!(access
            .load_session_for_read(&remote, id, false)
            .await
            .unwrap_err()
            .is_code(talos_error::ErrorCode::ResourceNotFound));
    }
}

#[tokio::test]
async fn session_list_respects_selected_computer_even_without_a_request_filter() {
    let mut remote = record_for("owner", "remote-session");
    remote.execution_node_id = "remote".into();
    let (access, _) = access_service([record_for("owner", "local-session"), remote]).await;
    let mut actor = Actor::regular("owner");
    actor.selected_computer = Some("embedded".into());
    let entries = access
        .list_sessions(&actor, Default::default())
        .await
        .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].session.id, "local-session");
    let foreign = SessionListRequest {
        node_id: Some("remote".into()),
        ..Default::default()
    };
    assert!(access
        .list_sessions(&actor, foreign)
        .await
        .unwrap()
        .is_empty());
}
