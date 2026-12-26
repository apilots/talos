use super::{Actor, ResourceAccessService};
use crate::test_support::{counting_storage::CountingStorage, test_session_record};
use std::sync::Arc;
use talos_storage::Storage;
use talos_store::project::SqliteProjectStore;
use talos_store::session::{SessionRecord, SessionStore, SqliteSessionStore};
use talos_types::talos::{SessionSourceProvider, SessionSourceType};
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
    Arc<SqliteSessionStore>,
) {
    let storage = CountingStorage::in_memory().await;
    let store = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let mut config = TalosConfig::default();
    config.llm.model = "default".into();
    config.llm.anthropic.models = vec![talos_config::ProviderModelConfig {
        name: "Default test model".into(),
        context_window: 32_768,
        ..talos_config::ProviderModelConfig::new("default")
    }];
    let project_store = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
    let (capabilities, _dir, _) =
        crate::test_support::test_environment_capabilities(config.clone()).await;
    let sessions = Arc::new(crate::sessions::SessionService::new(
        store.clone(),
        project_store.clone(),
        None,
        &capabilities,
    ));
    for record in records {
        store.insert_session_record(&record).await.unwrap();
    }
    (
        ResourceAccessService::with_services(sessions, project_store, None),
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
async fn resolving_a_binding_loads_saved_settings_and_rejects_a_replaced_owner() {
    let mut saved = record_for("owner", "resume");
    saved.conf.model_selection.as_mut().unwrap().model_ref.id = "custom".into();
    saved.conf.user_permission_mode = Some(talos_types::UserPermissionMode::AskForApproval);
    saved.environment = Some(talos_types::talos::TalosSessionEnvironment {
        directory: "/workspace".into(),
        connection_mode: talos_types::talos::TalosConnectionMode::Remote,
    });
    saved.current_directory = Some("/workspace/project".into());
    let (access, storage) = access_service([saved.clone()]).await;
    let actor = Actor::regular("owner");
    let binding = access
        .load_session_binding(&actor, &saved.id)
        .await
        .unwrap();
    let actual = access
        .sessions
        .resolve_settings(binding.clone())
        .await
        .unwrap();
    assert_eq!(actual.conf, saved.conf);
    assert_eq!(actual.environment, saved.environment);
    assert_eq!(actual.current_directory, saved.current_directory);
    storage
        .execute(
            "UPDATE sessions SET user_id = 'other' WHERE session_key = ?",
            &[&saved.id],
        )
        .await
        .unwrap();
    assert!(access.sessions.resolve_settings(binding).await.is_err());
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
    assert_eq!(access.load_session(&local, "old").await.unwrap().id, "old");
    let remote = local.with_request_origin(talos_auth::RequestOrigin::Remote);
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
    let mut legacy = record_for("owner", "legacy-read-only");
    legacy.conf.model_selection = None;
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
    let hydrated = access
        .load_session(&local, "persisted-read-only")
        .await
        .expect("persisted read-only local session should hydrate");
    let info = access.sessions.session_info(&hydrated).await.unwrap();
    assert_eq!(info.id, "persisted-read-only");
    assert_eq!(info.title, talos_types::DEFAULT_SESSION_TITLE);
    assert_eq!(info.model_selection, expected_selection);

    assert!(store
        .load_hydrated_session("legacy-read-only")
        .await
        .unwrap()
        .unwrap()
        .conf
        .model_selection
        .is_none());
    let fallback = access
        .load_session(&local, "legacy-read-only")
        .await
        .expect("read-only local session without display should fall back cleanly");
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

    let remote = local.with_request_origin(talos_auth::RequestOrigin::Remote);
    for id in ["persisted-read-only", "legacy-read-only"] {
        assert!(access
            .load_session(&remote, id)
            .await
            .unwrap_err()
            .is_code(talos_error::ErrorCode::ResourceNotFound));
    }
}

#[tokio::test]
async fn session_list_respects_selected_computer_even_without_a_request_filter() {
    let (access, _) = access_service([record_for("owner", "local-session")]).await;
    let mut actor = Actor::regular("owner");
    actor.selected_computer = Some(talos_types::LOCAL_COMPUTER_ID.into());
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
