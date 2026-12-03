use super::*;
use crate::{AgentWorkspaceScope, ConfigStore};

#[test]
fn durable_definition_edits_preserve_other_yaml_and_reject_stale_writers() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("talos.yaml");
    std::fs::write(
        &path,
        "gateway:\n  port: 8081\nagent:\n  name: Talos\nllm:\n  model: ${MODEL}\n",
    )
    .unwrap();
    let store = YamlConfigStore::new(path.clone());
    let definition = AgentDefinitionConfig {
        id: "personal-id".into(),
        name: "Reviewer".into(),
        instructions: "Review changes".into(),
        workspace_scope: AgentWorkspaceScope::Agent,
        ..Default::default()
    };
    store
        .save_agent_definitions(&[], std::slice::from_ref(&definition))
        .unwrap();
    let reloaded = YamlConfigStore::new(path.clone())
        .load_agent_definitions_raw()
        .unwrap();
    assert_eq!(
        value(&reloaded).unwrap(),
        value(std::slice::from_ref(&definition)).unwrap()
    );
    let mut updated = definition;
    updated.name = "New name".into();
    updated.revision = 2;
    store
        .save_agent_definitions(&reloaded, std::slice::from_ref(&updated))
        .unwrap();
    assert!(store
        .save_agent_definitions(&reloaded, &[])
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    let root: Value = serde_yaml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(
        (
            root["gateway"]["port"].as_u64(),
            root["llm"]["model"].as_str()
        ),
        (Some(8081), Some("${MODEL}"))
    );
    store.save_agent_definitions(&[updated], &[]).unwrap();
    assert!(store.load_agent_definitions_raw().unwrap().is_empty());
}
