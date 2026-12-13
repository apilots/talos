use super::*;

async fn assert_final_response(
    provider_name: &'static str,
    empty_rounds: usize,
    expected: &'static str,
    check_tool_context: bool,
) {
    let workspace_dir = test_workspace_dir();
    std::fs::write(workspace_dir.join("Cargo.toml"), "[workspace]\n")
        .expect("fixture should exist");

    let dir_path = workspace_dir.to_string_lossy().into_owned();
    let checked = Arc::new(AtomicBool::new(false));
    let checked_context = checked.clone();
    let provider = Arc::new(ScriptedProvider::new(
        provider_name,
        move |round, request| {
            if round == 0 {
                return Ok(tool_response(
                    request.model,
                    "Inspect the project root first.",
                    ReasoningOutput::default(),
                    vec![FunctionCall::new(
                        "call_list",
                        "Glob",
                        json!({
                            "path": dir_path, "pattern": "**/*", "limit": 50,
                        }),
                    )],
                ));
            }
            if round <= empty_rounds {
                return Ok(stop_response(request.model, ""));
            }
            if check_tool_context {
                let has_tool_result = request
                    .messages
                    .iter()
                    .any(|message| message.role == talos_llm_provider::Role::Tool);
                assert!(
                    has_tool_result,
                    "forced finalization should retain tool results as evidence"
                );
                checked_context.store(has_tool_result, Ordering::SeqCst);
            }
            Ok(stop_response(request.model, expected))
        },
    ));
    let registry = Arc::new(ToolRegistry::new());
    register_core_local_tools(&registry);
    let mut config = workspace_kernel_config(&workspace_dir);
    config.prompt.bootstrap.enabled = false;

    let result = run_general_turn(
        &mut build_ctx_with_stream(None),
        "talos",
        "assistant",
        "Analyze the project architecture from code.",
        provider.clone(),
        registry.clone(),
        registry,
        Arc::new(TestMemoryStore::new()),
        &config,
        skill_options_from_config(&workspace_dir, &config),
    )
    .await
    .expect("general turn should succeed");
    std::fs::remove_dir_all(workspace_dir).expect("test workspace should be removed");
    assert_eq!(result.output_text(), expected);
    assert!(
        !result.output_text().contains("Tool execution completed."),
        "final answer should replace placeholder fallback"
    );
    assert_eq!(
        result.metrics().model_rounds,
        provider.round.load(Ordering::SeqCst) as u32
    );
    if check_tool_context {
        assert!(
            checked.load(Ordering::SeqCst),
            "forced summary should be grounded in prior tool results"
        );
    }
}

#[tokio::test]
async fn test_run_general_turn_forces_summary_when_final_response_is_empty_after_tools() {
    assert_final_response(
        "empty-final-after-tools",
        1,
        "Final architecture summary based on verified tool results.",
        true,
    )
    .await;
}

#[tokio::test]
async fn test_run_general_turn_uses_salvage_call_when_forced_summary_is_still_empty() {
    assert_final_response(
        "salvage-after-empty-final",
        2,
        "Salvaged final answer from verified tool results.",
        false,
    )
    .await;
}
