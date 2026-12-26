use std::path::{Path, PathBuf};

use agent_protocol::{AgentDefinitionCreateParams, AgentDefinitionUpdateParams};
use talos_config::{Config, ProviderModelConfig, TalosPaths};
use talos_error::{ErrorCode, SessionOwnerKind};
use talos_service::Actor;
use talos_store::agent::{AgentStore, SqliteAgentStore};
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

async fn pending_claim_count(runtime: &TalosApplicationRuntime) -> i64 {
    let row = runtime
        .host
        .stores
        .storage
        .query(
            "SELECT COUNT(*) AS count FROM agents WHERE pending = 1",
            &[],
        )
        .await
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    row.get_i64("count").unwrap()
}

#[tokio::test]
async fn tui_startup_and_refresh_preserve_desktop_name_reservations_and_reject_case_collision() {
    let home = tempfile::Builder::new()
        .prefix(".talos-s06-claim-")
        .tempdir_in(std::env::var_os("HOME").unwrap())
        .unwrap();
    let config = isolated_home_config(home.path());
    let desktop = open_desktop_runtime(config.clone()).await;
    let alice = Actor::regular("alice").with_access_token("alice");

    // Pause Desktop create after reserving "Reviewer" in SQLite before YAML publication.
    let catalog = SqliteAgentStore::new(desktop.host.stores.storage.clone());
    let reviewer_ref = AgentRef {
        node_id: LOCAL_COMPUTER_ID.into(),
        agent_id: "reviewer".into(),
    };
    catalog
        .reserve_name(&reviewer_ref, "Reviewer")
        .await
        .unwrap();
    assert_eq!(pending_claim_count(&desktop).await, 1);

    // Start TUI (`Cli`) against the same TALOS_HOME and exercise read-only discovery.
    let tui = open_tui_runtime(config, SessionOwnerKind::Cli).await;
    tui.service
        .list_agent_providers(
            &Actor::auth_disabled(),
            talos_types::GetNodeRequest {
                node_id: LOCAL_COMPUTER_ID.into(),
            },
        )
        .await
        .unwrap();
    tui.service
        .list_agents(
            &Actor::auth_disabled(),
            AgentListRequest {
                node_id: Some(LOCAL_COMPUTER_ID.into()),
                agent_id: None,
                query: None,
                cursor: None,
                limit: Some(50),
            },
        )
        .await
        .unwrap();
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

    // TUI must never clear Desktop's pending name reservation.
    assert_eq!(pending_claim_count(&desktop).await, 1);

    // A competing Desktop management request with different casing must be rejected.
    let err = desktop
        .service
        .create_agent(
            &alice,
            AgentCreateRequest {
                agent_ref: AgentRef {
                    node_id: LOCAL_COMPUTER_ID.into(),
                    agent_id: "competing-reviewer".into(),
                },
                name: "REVIEWER".into(),
                enabled: true,
                description: String::new(),
                provider_kind: AgentProviderKind::Kernel,
                avatar: AgentAvatar::Preset {
                    shape: AgentAvatarShape::Orbit,
                    color: AgentAvatarColor::Blue,
                },
                model_selection: None,
            },
        )
        .await
        .unwrap_err();
    assert!(
        err.is_code(ErrorCode::Conflict),
        "expected Conflict, got {err:?}"
    );
    assert_eq!(pending_claim_count(&desktop).await, 1);

    // The original creator can still finish publishing its reserved name.
    let created = desktop
        .service
        .create_agent(
            &alice,
            AgentCreateRequest {
                agent_ref: reviewer_ref,
                name: "Reviewer".into(),
                enabled: true,
                description: "Original owner".into(),
                provider_kind: AgentProviderKind::Kernel,
                avatar: AgentAvatar::Preset {
                    shape: AgentAvatarShape::Orbit,
                    color: AgentAvatarColor::Blue,
                },
                model_selection: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(created.summary.name, "Reviewer");
    assert_eq!(pending_claim_count(&desktop).await, 0);

    tui.shutdown().await.unwrap();
    desktop.shutdown().await.unwrap();
}

#[tokio::test]
async fn stale_tui_snapshot_never_hides_or_overwrites_newly_published_desktop_agent() {
    let home = tempfile::Builder::new()
        .prefix(".talos-s06-stale-")
        .tempdir_in(std::env::var_os("HOME").unwrap())
        .unwrap();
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
    let stale_home = tempfile::Builder::new()
        .prefix(".talos-s06-stale-cfg-")
        .tempdir_in(std::env::var_os("HOME").unwrap())
        .unwrap();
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
            "SELECT user_id, retired, revision FROM agents WHERE agent_id = 'reviewer' AND pending = 0",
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
async fn interrupted_management_writes_recover_across_restart_preserving_deletions() {
    let home = tempfile::Builder::new()
        .prefix(".talos-s06-recovery-")
        .tempdir_in(std::env::var_os("HOME").unwrap())
        .unwrap();
    let config = isolated_home_config(home.path());
    let alice = Actor::regular("alice").with_access_token("alice");
    let reviewer_ref = AgentRef {
        node_id: LOCAL_COMPUTER_ID.into(),
        agent_id: "reviewer".into(),
    };
    let helper_ref = AgentRef {
        node_id: LOCAL_COMPUTER_ID.into(),
        agent_id: "helper".into(),
    };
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

    {
        let desktop = open_desktop_runtime(config.clone()).await;
        let created_reviewer = desktop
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
                },
            )
            .await
            .unwrap();
        let updated_reviewer = desktop
            .service
            .update_agent(
                &alice,
                AgentUpdateRequest {
                    agent_ref: reviewer_ref.clone(),
                    expected_definition_revision: created_reviewer.definition.definition_revision,
                    expected_metadata_revision: created_reviewer
                        .summary
                        .metadata
                        .as_ref()
                        .map(|m| m.metadata_revision),
                    name: "Reviewer".into(),
                    enabled: true,
                    description: "With presentation".into(),
                    avatar: updated_avatar.clone(),
                    model_selection: Some(model_selection.clone()),
                },
            )
            .await
            .unwrap();
        desktop
            .service
            .create_agent(
                &alice,
                AgentCreateRequest {
                    agent_ref: helper_ref.clone(),
                    name: "Helper".into(),
                    enabled: true,
                    description: String::new(),
                    provider_kind: AgentProviderKind::Kernel,
                    avatar: AgentAvatar::Preset {
                        shape: AgentAvatarShape::Orbit,
                        color: AgentAvatarColor::Blue,
                    },
                    model_selection: None,
                },
            )
            .await
            .unwrap();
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

        let catalog = SqliteAgentStore::new(desktop.host.stores.storage.clone());
        let environment = desktop
            .service
            .local_execution_environment(&alice, LOCAL_COMPUTER_ID)
            .await
            .unwrap();
        let ctx = agent_protocol::EnvironmentContext {
            user_id: alice.user_id.clone(),
            username: None,
            workspace_id: None,
        };

        // Simulate crash mid-write before background inventory watcher can reconcile.
        if let Some(task) = desktop.host.agent_inventory.lock().await.take() {
            task.abort();
        }

        // 1. Interrupt AFTER YAML update (rename).
        catalog
            .reserve_name(&reviewer_ref, "Reviewer Renamed")
            .await
            .unwrap();
        environment
            .update_agent_definition(
                ctx.clone(),
                AgentDefinitionUpdateParams {
                    agent_id: reviewer_ref.agent_id.clone(),
                    expected_definition_revision: updated_reviewer.definition.definition_revision,
                    name: "Reviewer Renamed".into(),
                    enabled: true,
                    description: "Renamed in YAML before crash".into(),
                },
            )
            .await
            .unwrap();

        // 2. Interrupt AFTER YAML update (create).
        catalog.reserve_name(&draft_ref, "Draft Bot").await.unwrap();
        environment
            .create_agent_definition(
                ctx,
                AgentDefinitionCreateParams {
                    agent_id: draft_ref.agent_id.clone(),
                    name: "Draft Bot".into(),
                    enabled: true,
                    description: "Created in YAML before crash".into(),
                    provider_kind: AgentProviderKind::Kernel,
                },
            )
            .await
            .unwrap();

        // 3. Interrupt BEFORE YAML update (pre-YAML pending claim).
        catalog
            .reserve_name(&helper_ref, "Abandoned Alias")
            .await
            .unwrap();
        assert_eq!(pending_claim_count(&desktop).await, 3);

        desktop.shutdown().await.unwrap();
    }

    // Restart the management runtime (Desktop); startup reconciles SQLite catalog & recovers writes.
    let reloaded_config = config.reload().unwrap();
    let restarted = open_desktop_runtime(reloaded_config).await;
    assert_eq!(pending_claim_count(&restarted).await, 0);

    let reviewer_after = restarted
        .service
        .read_agent(
            &alice,
            AgentReadRequest {
                agent_ref: reviewer_ref,
            },
        )
        .await
        .unwrap();
    assert_eq!(reviewer_after.summary.name, "Reviewer Renamed");
    let metadata = reviewer_after.summary.metadata.unwrap();
    assert_eq!(metadata.avatar, updated_avatar);
    assert_eq!(metadata.model_selection, Some(model_selection));
    assert_eq!(metadata.metadata_revision, 2);

    // Committed YAML create keeps its name and blocks case-insensitive duplicates.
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
    assert_eq!(draft_after.summary.name, "Draft Bot");
    assert!(restarted
        .service
        .create_agent(
            &alice,
            AgentCreateRequest {
                agent_ref: AgentRef {
                    node_id: LOCAL_COMPUTER_ID.into(),
                    agent_id: "collider".into(),
                },
                name: "draft bot".into(),
                enabled: true,
                description: String::new(),
                provider_kind: AgentProviderKind::Kernel,
                avatar: updated_avatar.clone(),
                model_selection: None,
            },
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));

    // Abandoned pre-YAML claim was released and can be claimed cleanly.
    let reclaimed = restarted
        .service
        .create_agent(
            &alice,
            AgentCreateRequest {
                agent_ref: AgentRef {
                    node_id: LOCAL_COMPUTER_ID.into(),
                    agent_id: "fresh-bot".into(),
                },
                name: "Abandoned Alias".into(),
                enabled: true,
                description: String::new(),
                provider_kind: AgentProviderKind::Kernel,
                avatar: updated_avatar,
                model_selection: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(reclaimed.summary.name, "Abandoned Alias");

    // Explicit deletion stays retired and cleared after management restart.
    let retired_row = restarted
        .host
        .stores
        .storage
        .query(
            "SELECT retired, user_id, revision FROM agents WHERE agent_id = 'retired-bot' AND pending = 0",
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
