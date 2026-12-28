use super::*;
use talos_error::ErrorCode;

fn paths() -> crate::TalosPaths {
    crate::TalosPaths::from_home(PathBuf::from("/tmp/talos-home"))
}

#[test]
fn default_config_resolves_required_workspace_for_user() {
    let config = WorkspaceConfig::default();

    let workspace = config
        .resolve(
            &paths(),
            DEFAULT_WORKSPACE_ID,
            "user_0123456789abcdef0123456789abcdef",
        )
        .expect("cloud user id should resolve");

    assert_eq!(
        workspace,
        EffectiveWorkspace {
            workspace_id: DEFAULT_WORKSPACE_ID.to_string(),
            user_id: "user_0123456789abcdef0123456789abcdef".to_string(),
            root: PathBuf::from("/tmp/talos-home/workspace-talos")
                .join("user_0123456789abcdef0123456789abcdef"),
        }
    );
}

#[test]
fn resolves_anonymous_as_a_regular_persistent_user_scope() {
    let workspace = WorkspaceConfig::default()
        .resolve(&paths(), DEFAULT_WORKSPACE_ID, "anonymous")
        .expect("anonymous should resolve");

    assert_eq!(
        workspace.root,
        PathBuf::from("/tmp/talos-home/workspace-talos/anonymous")
    );
}

#[test]
fn agent_binds_complete_workspace_below_the_user_container() {
    let mut config = crate::Config::default().with_runtime_paths(paths());
    let admitted = config
        .resolve_scoped_agent_workspace(
            DEFAULT_WORKSPACE_ID,
            "alice",
            "reviewer",
            crate::AgentWorkspaceScope::Agent,
        )
        .unwrap();
    assert_eq!(
        admitted,
        EffectiveWorkspace {
            workspace_id: DEFAULT_WORKSPACE_ID.into(),
            user_id: "alice".into(),
            root: PathBuf::from("/tmp/talos-home/workspace-talos/alice/agents/reviewer"),
        }
    );

    config.workspaces.definitions[0].root_prefix = "moved".into();
    config.agent.agents = vec![crate::AgentDefinitionConfig {
        id: "reviewer".into(),
        workspace_scope: crate::AgentWorkspaceScope::Agent,
        ..Default::default()
    }];
    let current = config
        .resolve_bound_workspace(&admitted, Some("reviewer"))
        .unwrap();
    assert_eq!(
        current.root,
        paths().talos_home.join("moved/alice/agents/reviewer")
    );
    config.agent.agents.clear();
    assert!(config
        .resolve_bound_workspace(&admitted, Some("reviewer"))
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
}

#[test]
fn existing_default_agent_retains_the_user_workspace_binding() {
    let mut config = crate::Config::default().with_runtime_paths(paths());
    config.agent.agents = vec![crate::AgentDefinitionConfig {
        id: "default".into(),
        ..Default::default()
    }];
    let user = config
        .resolve_workspace(DEFAULT_WORKSPACE_ID, "alice")
        .unwrap();
    assert_eq!(
        config
            .resolve_bound_workspace(&user, Some("default"))
            .unwrap(),
        user
    );
}

#[test]
fn resolves_non_default_configured_workspace() {
    let config = WorkspaceConfig {
        default_workspace_id: "team".to_string(),
        definitions: vec![WorkspaceDefinition::new("team", "workspace-team")],
    };

    let workspace = config.resolve(&paths(), "team", "alice").unwrap();

    assert_eq!(workspace.workspace_id, "team");
    assert_eq!(
        workspace.root,
        PathBuf::from("/tmp/talos-home/workspace-team/alice")
    );
}

#[test]
fn rejects_unsupported_workspace_id() {
    let error = WorkspaceConfig::default()
        .resolve(&paths(), "other", "alice")
        .expect_err("unsupported workspace should fail");

    assert!(error.is_code(ErrorCode::InvalidRequest));
}

#[test]
fn rejects_unsafe_user_id() {
    let error = WorkspaceConfig::default()
        .resolve(&paths(), DEFAULT_WORKSPACE_ID, "../alice")
        .expect_err("unsafe user id should fail");

    assert!(error.is_code(ErrorCode::InvalidRequest));
}

#[test]
fn rejects_duplicate_workspace_ids() {
    let config = WorkspaceConfig {
        default_workspace_id: "default".to_string(),
        definitions: vec![
            WorkspaceDefinition::new("default", "workspace-a"),
            WorkspaceDefinition::new("default", "workspace-b"),
        ],
    };

    let error = config.validate(&paths()).unwrap_err();

    assert!(error.to_string().contains("duplicate"));
}

#[test]
fn rejects_missing_default_definition() {
    let config = WorkspaceConfig {
        default_workspace_id: "missing".to_string(),
        definitions: vec![WorkspaceDefinition::new("default", "workspace-talos")],
    };

    let error = config.validate(&paths()).unwrap_err();

    assert!(error.to_string().contains("is not defined"));
}

#[test]
fn rejects_unsafe_or_overlapping_workspace_roots() {
    let unsafe_config = WorkspaceConfig {
        default_workspace_id: "default".to_string(),
        definitions: vec![WorkspaceDefinition::new("default", "../workspace")],
    };
    assert!(unsafe_config.validate(&paths()).is_err());

    let overlapping_config = WorkspaceConfig {
        default_workspace_id: "default".to_string(),
        definitions: vec![
            WorkspaceDefinition::new("default", "workspace-talos"),
            WorkspaceDefinition::new("child", "workspace-talos/child"),
        ],
    };
    assert!(overlapping_config.validate(&paths()).is_err());
}

#[test]
fn rejects_inconsistent_session_user() {
    let error = validate_session_workspace_user("user_1", "user_2")
        .expect_err("session user mismatch should fail");

    assert!(error.is_internal());
}
