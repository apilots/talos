use super::*;

#[tokio::test]

async fn test_execute_general_turn_loop_reports_model_output_limit() {
    let provider = Arc::new(length_finish_provider());
    let tool_registry = Arc::new(ToolRegistry::new());
    let prepared = PreparedGeneralTurn {
        selected_model: "length-finish".to_string(),
        max_output_tokens: Some(16),
        ..prepared_general_turn("s1", "i1", Vec::new(), "s1", None)
    };

    let result = execute_general_turn_loop(
        prepared,
        provider,
        tool_registry.clone(),
        &AgentKernelConfig::default(),
    )
    .await
    .expect("general turn should complete");

    assert_eq!(result.stop_reason, StopReason::ModelOutputLimit);
    assert_eq!(result.output_text, "partial answer");
}

#[tokio::test]
async fn test_run_general_turn_streams_prompt_warning_event() {
    let provider = Arc::new(NoopLlmProvider);
    let tool_registry = Arc::new(ToolRegistry::new());
    let workspace_dir = test_workspace_dir();
    std::fs::write(
        workspace_dir.join("SOUL.md"),
        "# SOUL\n\n- Keep the run grounded in repo evidence.\n",
    )
    .expect("soul file should exist");
    let memory_store = Arc::new(TestMemoryStore::new());
    seed_recent_user_message(memory_store.as_ref()).await;
    let mut config = AgentKernelConfig::default();
    config.prompt.bootstrap.auto_create_missing_files = false;
    config.workspace_dir = workspace_dir.to_string_lossy().to_string();
    configure_test_skill_root(&mut config, &workspace_dir);
    let (tx, mut rx) = mpsc::channel(16);
    let mut ctx = build_ctx_with_stream(Some(tx));

    let _ = run_general_turn(
        &mut ctx,
        "talos",
        "assistant",
        "hello",
        provider,
        tool_registry.clone(),
        tool_registry,
        memory_store,
        &config,
        skill_options_from_config(&workspace_dir, &config),
    )
    .await
    .expect("general turn should succeed");

    let mut saw_prompt_warning = false;
    while let Ok(event) = rx.try_recv() {
        if matches!(event.payload, AgentKernelEventPayload::PromptWarning(_)) {
            saw_prompt_warning = true;
            break;
        }
    }
    assert!(saw_prompt_warning, "stream should include prompt.warning");
}
