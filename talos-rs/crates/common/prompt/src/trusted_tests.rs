use super::*;

#[tokio::test]
async fn trusted_append_reads_only_existing_allowlisted_files_without_kernel_instructions() {
    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("AGENTS.md"), "Workspace guidance").unwrap();
    std::fs::write(root.join(".env"), "DO_NOT_EXPOSE_SECRET").unwrap();
    let result = read_only_trusted_append(TrustedPromptContextParams {
        workspace_dir: root.clone(),
        project_root: None,
        prompt: Default::default(),
        user_workspace_memory: None,
        skills: None,
    })
    .await
    .unwrap();
    assert!(result.contains("Workspace guidance"));
    assert!(!result.contains("DO_NOT_EXPOSE_SECRET"));
    assert!(!result.contains("Expanded tool catalog"));
    assert!(!root.join("IDENTITY.md").exists());
    std::fs::remove_dir_all(root).unwrap();
}
#[tokio::test]
async fn trusted_append_preserves_project_precedence_and_configured_character_limit() {
    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let project = root.join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(root.join("AGENTS.md"), "Workspace fallback").unwrap();
    std::fs::write(
        project.join("AGENTS.md"),
        "PROJECT_GUIDANCE_MUST_BE_TRUNCATED",
    )
    .unwrap();
    let mut prompt = talos_config::AgentKernelPromptConfig::default();
    prompt.bootstrap.max_chars_per_file = 16;
    let result = read_only_trusted_append(TrustedPromptContextParams {
        workspace_dir: root.clone(),
        project_root: Some(project),
        prompt,
        user_workspace_memory: None,
        skills: None,
    })
    .await
    .unwrap();
    assert!(!result.contains("Workspace fallback"));
    assert!(!result.contains("MUST_BE_TRUNCATED"));
    // The existing truncation suffix consumes 14 of the configured 16 characters.
    assert!(result.contains("PR...[truncated]"));
    std::fs::remove_dir_all(root).unwrap();
}
