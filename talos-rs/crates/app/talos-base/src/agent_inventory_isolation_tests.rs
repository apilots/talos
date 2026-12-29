use std::path::{Path, PathBuf};

use talos_config::{Config, ProviderModelConfig, TalosPaths};
use talos_error::{ErrorCode, SessionOwnerKind};
use talos_service::Actor;
use talos_types::{
    AgentAvatar, AgentAvatarColor, AgentAvatarShape, AgentCreateRequest, AgentDeleteRequest,
    AgentListRequest, AgentProviderKind, AgentReadRequest, AgentRef, AgentUpdateRequest, ModelRef,
    ModelSelection, LOCAL_COMPUTER_ID,
};

use crate::application_runtime::build_application_runtime_with_policy;
use crate::{ComputerRegistration, LocalProduct, SessionOwnershipPolicy, TalosApplicationRuntime};

fn test_migrations_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite")
}

fn isolated_home_config(home_dir: &Path) -> Config {
    let paths = TalosPaths::from_home(home_dir.to_path_buf());
    paths.ensure_base_dirs().unwrap();
    let mut config = Config::default().with_runtime_paths(paths);
    config.apply_derived_paths();
    config.gateway.auth = false;
    config.llm.anthropic.models = vec![ProviderModelConfig {
        name: config.llm.model.clone(),
        context_window: 32768,
        ..ProviderModelConfig::new(config.llm.model.clone())
    }];
    crate::tests::persist_fixture_config(&config);
    config.reload().unwrap()
}

async fn open_desktop_runtime(config: Config) -> TalosApplicationRuntime {
    let runtime = build_application_runtime_with_policy(
        config,
        Some(&test_migrations_dir()),
        SessionOwnershipPolicy {
            kind: SessionOwnerKind::Desktop,
        },
        LocalProduct::Desktop,
        ComputerRegistration::Enabled,
    )
    .await
    .unwrap();
    *runtime.host.local_owner.write().unwrap() = Some("alice".into());
    runtime
}

async fn open_tui_runtime(config: Config, kind: SessionOwnerKind) -> TalosApplicationRuntime {
    build_application_runtime_with_policy(
        config,
        Some(&test_migrations_dir()),
        SessionOwnershipPolicy { kind },
        LocalProduct::Tui,
        ComputerRegistration::LocalOnly,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn stale_tui_snapshot_never_hides_or_overwrites_newly_published_desktop_agent() {
    let home = tempfile::tempdir().unwrap();
    let config = isolated_home_config(home.path());
    let desktop = open_desktop_runtime(config.clone()).await;
    let alice = Actor::regular("alice").with_access_token("alice");
    let reviewer_ref = AgentRef {
        node_id: LOCAL_COMPUTER_ID.into(),
        agent_id: "reviewer".into(),
    };
    let custom_avatar = AgentAvatar::Preset {
        shape: AgentAvatarShape::Hex,
        color: AgentAvatarColor::Mint,
    };
    let model_selection = ModelSelection {
        model_ref: ModelRef {
            provider: "anthropic".into(),
            id: config.llm.model.clone(),
        },
        reasoning_effort: None,
        agent_options: None,
    };

    // Start TUI (`Tui`) with the initial snapshot BEFORE Desktop publishes `reviewer`.
    let tui = open_tui_runtime(config.clone(), SessionOwnerKind::Tui).await;

    let created = desktop
        .service
        .create_agent(
            &alice,
            AgentCreateRequest {
                agent_ref: reviewer_ref.clone(),
                name: "Reviewer".into(),
                enabled: true,
                description: "Initial".into(),
                provider_kind: AgentProviderKind::Kernel,
                avatar: AgentAvatar::Preset {
                    shape: AgentAvatarShape::Orbit,
                    color: AgentAvatarColor::Blue,
                },
                model_selection: None,
                team_id: None,
            },
        )
        .await
        .unwrap();
    let updated = desktop
        .service
        .update_agent(
            &alice,
            AgentUpdateRequest {
                agent_ref: reviewer_ref.clone(),
                expected_definition_revision: created.definition.definition_revision,
                expected_metadata_revision: created
                    .summary
                    .metadata
                    .as_ref()
                    .map(|m| m.metadata_revision),
                name: "Reviewer".into(),
                enabled: true,
                description: "Published".into(),
                avatar: custom_avatar.clone(),
                model_selection: Some(model_selection.clone()),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        updated.summary.metadata.as_ref().unwrap().metadata_revision,
        2
    );

    // Replay a stale TUI snapshot omitting `reviewer` (using a separate stale config pointing at the same DB)
    // and exercise read-only discovery on the live TUI runtime against the shared home.
    tui.execution
        .as_ref()
        .unwrap()
        .environment()
        .list_agent_definitions(agent_protocol::EnvironmentContext {
            user_id: alice.user_id.clone(),
            username: None,
            workspace_id: None,
        })
        .await
        .unwrap();
    let stale_home = tempfile::tempdir().unwrap();
    let mut stale_config = isolated_home_config(stale_home.path());
    stale_config.storage = config.storage.clone();
    let stale_tui = open_tui_runtime(stale_config, SessionOwnerKind::Cli).await;
    stale_tui
        .execution
        .as_ref()
        .unwrap()
        .environment()
        .list_agent_definitions(agent_protocol::EnvironmentContext {
            user_id: alice.user_id.clone(),
            username: None,
            workspace_id: None,
        })
        .await
        .unwrap();

    // Agent remains visible to its owner throughout with unchanged owner, avatar, model_selection, and revision.
    let listed = desktop
        .service
        .list_agents(
            &alice,
            AgentListRequest {
                node_id: Some(LOCAL_COMPUTER_ID.into()),
                agent_id: None,
                team_id: None,
                query: None,
                cursor: None,
                limit: Some(50),
            },
        )
        .await
        .unwrap();
    assert!(listed
        .data
        .iter()
        .any(|agent| agent.agent_ref.agent_id == "reviewer"));
    let read_back = desktop
        .service
        .read_agent(
            &alice,
            AgentReadRequest {
                agent_ref: reviewer_ref,
            },
        )
        .await
        .unwrap();
    let metadata = read_back.summary.metadata.unwrap();
    assert_eq!(metadata.avatar, custom_avatar);
    assert_eq!(metadata.model_selection, Some(model_selection));
    assert_eq!(metadata.metadata_revision, 2);

    let row = desktop
        .host
        .stores
        .storage
        .query(
            "SELECT user_id, retired, revision FROM agents WHERE agent_id = 'reviewer'",
            &[],
        )
        .await
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(row.get_string("user_id").unwrap(), "alice");
    assert_eq!(row.get_i64("retired").unwrap(), 0);
    assert_eq!(row.get_i64("revision").unwrap(), 2);

    stale_tui.shutdown().await.unwrap();
    tui.shutdown().await.unwrap();
    desktop.shutdown().await.unwrap();
}

#[tokio::test]
async fn desktop_restart_restores_definitions_and_preserves_deletions() {
    let home = tempfile::tempdir().unwrap();
    let config = isolated_home_config(home.path());
    let alice = Actor::regular("alice").with_access_token("alice");
    let draft_ref = AgentRef {
        node_id: LOCAL_COMPUTER_ID.into(),
        agent_id: "draft-bot".into(),
    };
    let deleted_ref = AgentRef {
        node_id: LOCAL_COMPUTER_ID.into(),
        agent_id: "retired-bot".into(),
    };
    let updated_avatar = AgentAvatar::Preset {
        shape: AgentAvatarShape::Hex,
        color: AgentAvatarColor::Mint,
    };
    let model_selection = ModelSelection {
        model_ref: ModelRef {
            provider: "anthropic".into(),
            id: config.llm.model.clone(),
        },
        reasoning_effort: None,
        agent_options: None,
    };

    let draft = {
        let desktop = open_desktop_runtime(config.clone()).await;
        let created_deleted = desktop
            .service
            .create_agent(
                &alice,
                AgentCreateRequest {
                    agent_ref: deleted_ref.clone(),
                    name: "Retired Bot".into(),
                    enabled: true,
                    description: String::new(),
                    provider_kind: AgentProviderKind::Kernel,
                    avatar: updated_avatar.clone(),
                    model_selection: Some(model_selection.clone()),
                    team_id: None,
                },
            )
            .await
            .unwrap();
        desktop
            .service
            .delete_agent(
                &alice,
                AgentDeleteRequest {
                    agent_ref: deleted_ref.clone(),
                    expected_definition_revision: created_deleted.definition.definition_revision,
                },
            )
            .await
            .unwrap();

        let path = config.source_path();
        let original = std::fs::read(&path).unwrap();
        let draft = desktop
            .service
            .create_agent(
                &alice,
                AgentCreateRequest {
                    agent_ref: draft_ref.clone(),
                    name: "Draft Bot".into(),
                    enabled: true,
                    description: "Draft notes".into(),
                    provider_kind: AgentProviderKind::Kernel,
                    avatar: updated_avatar.clone(),
                    model_selection: Some(model_selection.clone()),
                    team_id: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), original);
        desktop.shutdown().await.unwrap();
        draft
    };
    let restarted = open_desktop_runtime(config.reload().unwrap()).await;
    let draft_after = restarted
        .service
        .read_agent(
            &alice,
            AgentReadRequest {
                agent_ref: draft_ref,
            },
        )
        .await
        .unwrap();
    assert_eq!(draft_after.definition, draft.definition);
    assert_eq!(draft_after.summary.metadata, draft.summary.metadata);
    assert_eq!(draft_after.summary.team_id, draft.summary.team_id);
    assert_eq!(draft_after.summary.role, draft.summary.role);
    // Explicit deletion stays retired and cleared after management restart.
    let retired_row = restarted
        .host
        .stores
        .storage
        .query(
            "SELECT retired, user_id, revision FROM agents WHERE agent_id = 'retired-bot'",
            &[],
        )
        .await
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(retired_row.get_i64("retired").unwrap(), 1);
    assert_eq!(retired_row.get_string("user_id").unwrap(), "");
    assert_eq!(retired_row.get_i64("revision").unwrap(), 0);
    assert!(restarted
        .service
        .read_agent(
            &alice,
            AgentReadRequest {
                agent_ref: deleted_ref,
            },
        )
        .await
        .is_err());

    restarted.shutdown().await.unwrap();
}

#[tokio::test]
async fn fresh_tui_cannot_persist_an_unpublished_agent_conversation() {
    use talos_config::{AgentDefinitionConfig, AgentProviderConfig, AgentWorkspaceScope};
    use talos_store::session::SessionStore;
    use talos_types::{AgentUserContent, AgentUserInput, StartTurnRequest};

    let home = tempfile::tempdir().unwrap();
    let mut config = isolated_home_config(home.path());
    let id = uuid::Uuid::new_v4().to_string();
    config.agent.agents = vec![AgentDefinitionConfig {
        id: "reviewer".into(),
        name: "Reviewer".into(),
        enabled: true,
        conversation_session_id: Some(id.clone()),
        workspace_scope: AgentWorkspaceScope::Agent,
        provider: Some(AgentProviderConfig::Kernel {
            kernel: Box::new(config.agent.kernel.clone()),
        }),
        ..Default::default()
    }];
    crate::tests::persist_fixture_config(&config);
    let runtime = open_tui_runtime(config.reload().unwrap(), SessionOwnerKind::Tui).await;
    let sessions = &runtime.host.stores.sessions;
    assert!(sessions
        .find_agent_conversation(&id)
        .await
        .unwrap()
        .is_none());
    for (provider_kind, node_id, current_directory) in [
        (
            Some(AgentProviderKind::Kernel),
            None,
            Some(home.path().to_owned()),
        ),
        (None, Some(LOCAL_COMPUTER_ID.to_owned()), None),
    ] {
        let request = StartTurnRequest {
            provider_kind,
            node_id,
            session_id: id.clone(),
            input: AgentUserInput {
                content: vec![AgentUserContent::Text {
                    text: "Review".into(),
                }],
            },
            current_directory,
            git_placement: None,
            model_selection: None,
            user_permission_mode: None,
            project_id: None,
            client_request_id: None,
        };
        let error = runtime
            .gateway
            .start_turn(
                &Actor::auth_disabled(),
                talos_types::talos::SessionSource::cli(),
                request,
                None,
            )
            .await
            .unwrap_err();
        assert!(error.is_code(ErrorCode::InvalidRequest), "{error:?}");
        assert!(sessions.get_session_record(&id).await.unwrap().is_none());
        assert!(sessions
            .find_agent_conversation(&id)
            .await
            .unwrap()
            .is_none());
    }
    runtime.shutdown().await.unwrap();
}
