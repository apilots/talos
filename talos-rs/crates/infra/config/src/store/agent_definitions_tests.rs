use super::*;
use crate::AgentWorkspaceScope;

#[test]
fn durable_definition_edits_preserve_comments_and_reject_stale_writers() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("talos.yaml");
    let prefix =
        "# Keep header\nllm:\n  model: ${MODEL} # Keep placeholder\nagent:\n  name: Talos\n";
    let suffix = "\n# Keep suffix\ngateway:\n  port: 8081\n";
    std::fs::write(&path, format!("{prefix}  agents: []\n{suffix}")).unwrap();
    let store = YamlConfigStore::new(path.clone());
    let definition = AgentDefinitionConfig {
        id: "personal-id".into(),
        name: "Reviewer".into(),
        workspace_scope: AgentWorkspaceScope::Agent,
        ..Default::default()
    };
    store
        .save_agent_definition(&[], 0, Some(&definition))
        .unwrap();
    let reloaded = store.load_agent_definitions_raw().unwrap();
    assert_eq!(
        value(&reloaded).unwrap(),
        value(std::slice::from_ref(&definition)).unwrap()
    );
    let created = std::fs::read_to_string(&path).unwrap();
    assert!(created.starts_with(prefix));
    assert!(created.ends_with(suffix));
    assert!(created.contains("  agents:\n"));
    for omitted in ["revision:", "description:", "provider:"] {
        assert!(!created.contains(omitted), "{created}");
    }

    let created = created.replace("name: Reviewer", "name: Reviewer # Preserve comment");
    std::fs::write(&path, &created).unwrap();
    let mut updated = definition;
    updated.name = "New name".into();
    updated.description = Some("Edited: description\n  Across lines\n".into());
    store
        .save_agent_definition(&reloaded, 0, Some(&updated))
        .unwrap();
    assert!(store
        .save_agent_definition(&reloaded, 0, None)
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    let edited = std::fs::read_to_string(&path).unwrap();
    assert!(
        edited.contains("name: New name # Preserve comment"),
        "{edited}"
    );
    assert!(edited.starts_with(prefix));
    assert!(edited.ends_with(suffix));

    store.save_agent_definition(&[updated], 0, None).unwrap();
    assert!(store.load_agent_definitions_raw().unwrap().is_empty());
    let deleted = std::fs::read_to_string(path).unwrap();
    assert!(deleted.starts_with(prefix));
    assert!(deleted.ends_with(suffix));
}

#[test]
fn edit_preserves_handwritten_agent_and_unmodified_fields_byte_for_byte() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("talos.yaml");
    let initial = "# Runtime config\nagent:\n  agents:\n    - id: manual\n      name: 'My agent' # My name\n      description: |- # My detailed instructions\n        Original\n        With lines\n    - id: second\n      name: \"Another agent\" # Second name\n";
    std::fs::write(&path, initial).unwrap();
    let store = YamlConfigStore::new(path.clone());
    let previous = store.load_agent_definitions_raw().unwrap();
    let mut updated = previous[0].clone();
    updated.name = "New name".into();
    store
        .save_agent_definition(&previous, 0, Some(&updated))
        .unwrap();
    let actual = std::fs::read_to_string(path).unwrap();
    assert_eq!(actual, initial.replace("'My agent'", "New name"));
}

#[test]
fn create_in_development_template_changes_only_the_empty_agent_list() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("talos.yaml");
    let original = include_str!("../../../../../../conf/talos-dev.yaml");
    std::fs::write(&path, original).unwrap();
    let store = YamlConfigStore::new(path.clone());
    let definition = AgentDefinitionConfig {
        id: "personal-id".into(),
        name: "Reviewer".into(),
        workspace_scope: AgentWorkspaceScope::Agent,
        ..Default::default()
    };
    store
        .save_agent_definition(&[], 0, Some(&definition))
        .unwrap();
    let updated = std::fs::read_to_string(path).unwrap();
    let (before_list, after_list) = original.split_once("  agents: []\n").unwrap();
    assert!(updated.starts_with(before_list));
    assert!(updated.ends_with(after_list));
    assert!(updated[before_list.len()..updated.len() - after_list.len()].starts_with("  agents:\n"));
}

#[test]
fn content_revision_ignores_yaml_format_and_explicit_defaults() {
    let compact: AgentDefinitionConfig = serde_yaml::from_str(
        "id: reviewer\nconversation_session_id: session\ndescription: Review\n",
    )
    .unwrap();
    let handwritten: AgentDefinitionConfig = serde_yaml::from_str(
        "id: 'reviewer' # Existing hand-written entry\nconversation_session_id: \"session\"\nenabled: true\nprovider: null\ndescription: 'Review'\n",
    ).unwrap();
    let revision = compact.content_revision().unwrap();
    assert!((1..=(1 << 53) - 1).contains(&revision));
    assert_eq!(handwritten.content_revision().unwrap(), revision);
    let mut edited = handwritten;
    edited.description = Some("Inspect".into());
    assert_ne!(edited.content_revision().unwrap(), revision);
}

#[test]
fn runtime_rejects_persisted_agent_revision_without_rewriting_yaml() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("talos.yaml");
    let original = "agent:\n  agents:\n    - id: reviewer\n      revision: 92\n";
    std::fs::write(&path, original).unwrap();
    let store = YamlConfigStore::new(path.clone());
    assert!(store.load_agent_definitions_raw().is_err());
    assert_eq!(std::fs::read_to_string(path).unwrap(), original);
}
