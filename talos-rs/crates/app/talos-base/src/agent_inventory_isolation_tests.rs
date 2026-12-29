use std::path::{Path, PathBuf};

use talos_config::{Config, ProviderModelConfig, TalosPaths};
use talos_error::SessionOwnerKind;
use talos_service::Actor;
use talos_types::{
    AgentAvatar, AgentAvatarColor, AgentAvatarShape, AgentCreateRequest, AgentDeleteRequest,
    AgentProviderKind, AgentReadRequest, AgentRef, ModelRef, ModelSelection, LOCAL_COMPUTER_ID,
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
        material: Some(talos_types::AgentAvatarMaterial::Plush),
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
