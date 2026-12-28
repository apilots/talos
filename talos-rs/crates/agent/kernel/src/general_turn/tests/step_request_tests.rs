use super::*;
use talos_llm_provider::{ChatMessage, ModelSpeed, ReasoningEffort};

#[tokio::test]
async fn test_build_general_turn_step_request() {
    let mut prepared = PreparedGeneralTurn {
        selected_model: "model".to_string(),
        max_output_tokens: Some(2_048),
        reasoning_effort: Some(ReasoningEffort::Medium),
        speed: ModelSpeed::Fast,
        ..prepared_general_turn(
            "s1",
            "i1",
            vec![ChatMessage::user("current user input")],
            "s1",
            None,
        )
    };
    let mut state = GeneralTurnLoopState::new(Box::default());

    let sequential_request =
        build_general_turn_step_request(&prepared, &state, Vec::new(), false, 4, 2_000);
    assert!(!sequential_request.parallel_tool_calls);
    assert_eq!(sequential_request.messages.len(), 1);
    assert_eq!(sequential_request.messages[0].content, "current user input");
    let sequential_chat_request = sequential_request.into_chat_request();
    assert_eq!(sequential_chat_request.max_tokens, Some(2_048));
    assert_eq!(
        sequential_chat_request.reasoning_effort,
        Some(ReasoningEffort::Medium)
    );
    assert_eq!(sequential_chat_request.speed, Some(ModelSpeed::Fast));

    let parallel_request =
        build_general_turn_step_request(&prepared, &state, Vec::new(), true, 4, 2_000);
    assert!(parallel_request.parallel_tool_calls);
    assert_eq!(parallel_request.speed, ModelSpeed::Fast);
    state
        .context
        .retrieved_memories
        .push(talos_types::MemoryInfo {
            memory_id: "mem-1".to_string(),
            title: "Tea preference".to_string(),
            body: "The user prefers tea.".to_string(),
            kind: talos_types::MemoryKind::Preference,
            importance: talos_types::MemoryImportance::High,
            occurred_at: 1,
            source: talos_types::MemorySourceInfo {
                project_id: Some("project-a".to_string()),
                expires_at: None,
                date: "2026-07-20".to_string(),
                session_id: None,
                from_seq: None,
                until_seq: None,
            },
        });

    let request = build_general_turn_step_request(&prepared, &state, Vec::new(), false, 4, 2_000);

    assert!(request.messages.iter().any(|message| {
        message.content.contains("retrieved_memories")
            && message.content.contains("[project: project-a]")
            && message.content.contains("The user prefers tea.")
    }));

    state.context.retrieved_memories[0].source.expires_at = Some(2);
    let after_expiry =
        build_general_turn_step_request(&prepared, &state, Vec::new(), false, 4, 2_000);
    assert!(!after_expiry
        .messages
        .iter()
        .any(|message| message.content.contains("The user prefers tea.")));

    let tool_output = ChatMessage::tool("lookup", "WebFetch", "Verified dates");
    state.context.entries.push(tool_output.clone().into());
    let short = build_general_turn_step_request(&prepared, &state, Vec::new(), false, 0, 0);
    assert_eq!(short.messages.last().unwrap().content, "Verified dates");

    state.started_at -= std::time::Duration::from_secs(31);
    let long = build_general_turn_step_request(&prepared, &state, Vec::new(), false, 0, 0);
    assert_eq!(long.messages.len(), short.messages.len() + 1);
    assert!(long
        .messages
        .last()
        .unwrap()
        .content
        .contains("user-visible progress update"));
    assert_eq!(state.context.messages().count(), 1);

    prepared.prompt_diagnostics.window_usage.window_resolved = true;
    prepared
        .prompt_diagnostics
        .window_usage
        .effective_prompt_budget = 32;
    let budgeted = build_general_turn_step_request(&prepared, &state, Vec::new(), false, 0, 0);
    assert_eq!(budgeted.messages.last().unwrap().content, "Verified dates");
    prepared.prompt_diagnostics.window_usage.window_resolved = false;

    state
        .context
        .entries
        .insert(0, ChatMessage::assistant("The dates are confirmed.").into());
    let reported = build_general_turn_step_request(&prepared, &state, Vec::new(), false, 0, 0);
    assert_eq!(
        reported.messages.last().unwrap().content,
        tool_output.content
    );
}
