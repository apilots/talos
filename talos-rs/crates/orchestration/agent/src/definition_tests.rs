use talos_config::{AgentConfig, AgentDefinitionConfig, AgentKernelConfig, AgentProviderConfig};

use super::*;

#[test]
fn loader_builds_synthesized_default_definition() {
    let config = WorkerConfig {
        agent: AgentConfig {
            name: "Talos".to_string(),
            ..Default::default()
        },
        ..Default::default()
    };

    let definitions = AgentDefinitionLoader::load(&config).expect("definitions should load");

    assert_eq!(definitions.len(), 1);
    let definition = &definitions[0];
    assert_eq!(definition.id, "default");
    assert_eq!(definition.name, "Talos");
}

#[test]
fn loader_resolves_explicit_agent_definition() {
    let kernel = AgentKernelConfig::default();
    let config = WorkerConfig {
        agent: AgentConfig {
            kernel: kernel.clone(),
            ..Default::default()
        },
        agents: vec![AgentDefinitionConfig {
            revision: 1,
            workspace_scope: Default::default(),
            conversation_session_id: None,
            id: "reviewer".to_string(),
            name: "Reviewer".to_string(),
            enabled: true,
            description: None,
            provider: Some(AgentProviderConfig::Kernel { kernel }),
        }],
        ..Default::default()
    };

    let definitions = AgentDefinitionLoader::load(&config).expect("definitions should load");

    assert_eq!(definitions.len(), 1);
    let definition = &definitions[0];
    assert_eq!(definition.id, "reviewer");
    assert_eq!(definition.name, "Reviewer");
    assert!(definition.description.is_empty());
}

#[test]
fn loader_rejects_duplicate_agent_ids() {
    let config = WorkerConfig {
        agents: vec![
            AgentDefinitionConfig {
                revision: 1,
                workspace_scope: Default::default(),
                conversation_session_id: None,
                id: "duplicate".to_string(),
                name: "First".to_string(),
                enabled: true,
                description: None,
                provider: None,
            },
            AgentDefinitionConfig {
                revision: 1,
                workspace_scope: Default::default(),
                conversation_session_id: None,
                id: "duplicate".to_string(),
                name: "Second".to_string(),
                enabled: true,
                description: None,
                provider: None,
            },
        ],
        ..Default::default()
    };

    let error = AgentDefinitionLoader::load(&config).expect_err("duplicate id should fail");

    assert!(error.to_string().contains("duplicate"));
}

#[test]
fn managed_personal_definition_keeps_implicit_default_dynamic() {
    let mut config = WorkerConfig {
        agent: AgentConfig {
            name: "Configured name".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    config.agent.kernel.prompt.agent_name = Some("Configured prompt".into());
    config.agents.push(AgentDefinitionConfig {
        id: "personal".into(),
        name: "Personal".into(),
        workspace_scope: talos_config::AgentWorkspaceScope::Agent,
        conversation_session_id: Some("bound-session".into()),
        ..Default::default()
    });

    let definitions = AgentDefinitionLoader::load(&config).unwrap();
    let default = definitions
        .iter()
        .find(|definition| definition.id == "default")
        .unwrap();

    assert_eq!(definitions[0].id, "default");
    assert_eq!(default.name, "Configured name");
    assert!(matches!(
        &default.provider,
        AgentProviderConfig::Kernel { kernel }
            if kernel.prompt.agent_name == config.agent.kernel.prompt.agent_name
    ));
}

#[test]
fn legacy_static_definition_keeps_its_explicit_list_when_personal_agents_exist() {
    let config = WorkerConfig {
        agents: vec![
            AgentDefinitionConfig {
                id: "legacy".into(),
                name: "Legacy".into(),
                ..Default::default()
            },
            AgentDefinitionConfig {
                id: "personal".into(),
                name: "Personal".into(),
                workspace_scope: talos_config::AgentWorkspaceScope::Agent,
                conversation_session_id: Some("bound-session".into()),
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let definitions = AgentDefinitionLoader::load(&config).unwrap();

    assert_eq!(definitions.len(), 2);
    assert!(!definitions
        .iter()
        .any(|definition| definition.id == "default"));
}
