use super::*;
use crate::types::CommandSuggestion;
use talos_sdk::ReasoningEffort;

async fn create_initialized_mock_app() -> (TuiApp, Arc<std::sync::Mutex<MockGatewayState>>) {
    let (mut app, state) = mock_app();
    app.initialize_session().await;
    (app, state)
}

async fn create_in_flight_app() -> TuiApp {
    let mut app = initialized_app().await;
    app.in_flight = true;
    app.session_id = Some("sess-test".to_string());
    app
}

async fn submit_command_and_tick(app: &mut TuiApp, input: &str) -> bool {
    app.input_buffer = input.to_string();
    app.cursor_index = app.input_buffer.chars().count();
    let should_quit = app.submit_input().await.unwrap();
    for _ in 0..10 {
        app.on_tick().await;
        tokio::task::yield_now().await;
        if app.pending_command_update.is_none() {
            break;
        }
    }
    should_quit
}

#[test]
fn test_command_suggestions_expose_sessions_without_history_alias() {
    let commands = CommandSuggestion::all()
        .into_iter()
        .map(|command| command.insert_text)
        .collect::<Vec<_>>();

    assert!(commands.contains(&"/sessions".to_string()));
    assert!(!commands.contains(&"/history".to_string()));
}

#[test]
fn test_model_catalog_uses_explicit_default_instead_of_first_entry() {
    let mut app = create_embedded_app();
    let first = mock_model_info("deepseek-v4-flash", 128_000);
    let default = mock_model_info("qwen3.6-flash", 128_000);

    app.apply_model_catalog(talos_sdk::ModelListResponse {
        permission_modes: talos_sdk::UserPermissionMode::ALL.to_vec(),
        default_permission_mode: Some(talos_sdk::UserPermissionMode::ApproveForMe),
        agent_capabilities: None,
        agent_input: vec![],
        agent_options: vec![],
        models: vec![first, default],
        default_model_selection: talos_sdk::ModelSelection::without_reasoning(
            talos_sdk::ModelRef {
                provider: "mock".to_string(),
                id: "qwen3.6-flash".to_string(),
            },
        ),
    })
    .unwrap();

    assert_eq!(app.current_model, "qwen3.6-flash");
    assert_eq!(app.permission_label(None), "Approve for me");
}

#[test]
fn test_input_cursor_and_backspace() {
    let mut app = create_embedded_app();
    app.insert_char('a');
    app.insert_char('b');
    app.cursor_index = 1;
    app.handle_backspace();
    assert_eq!(app.input_buffer, "b");
    assert_eq!(app.cursor_index, 0);
}

#[test]
fn test_handle_paste_stores_long_multiline_text_as_block() {
    let mut app = create_embedded_app();
    let pasted = format!("{}\n{}", "A".repeat(420), "B".repeat(420));

    app.handle_paste(pasted.clone());

    assert_eq!(app.pasted_blocks.len(), 1);
    assert_eq!(app.pasted_blocks[0].text, pasted);
    assert_eq!(app.input_buffer, app.pasted_blocks[0].marker);
}

#[test]
fn test_handle_paste_stores_long_single_line_text_as_block() {
    let mut app = create_embedded_app();
    let pasted = "A".repeat(801);

    app.handle_paste(pasted.clone());

    assert_eq!(app.pasted_blocks.len(), 1);
    assert_eq!(app.pasted_blocks[0].text, pasted);
    assert_eq!(app.input_buffer, app.pasted_blocks[0].marker);
}

#[test]
fn test_handle_paste_inserts_short_multiline_text_into_draft() {
    let mut app = create_embedded_app();

    app.handle_paste("alpha\nbeta".to_string());

    assert_eq!(app.input_buffer, "alpha\nbeta");
    assert_eq!(app.cursor_index, "alpha\nbeta".chars().count());
    assert!(app.pasted_blocks.is_empty());
    let rendered = app
        .input_lines(80, 5)
        .into_iter()
        .map(|line| line_plain_text(&line))
        .collect::<Vec<_>>();
    assert_eq!(rendered, vec!["❯ alpha", "  beta█"]);
}

#[test]
fn test_short_long_single_line_paste_wraps_inside_draft() {
    let mut app = create_embedded_app();
    let pasted = "A".repeat(120);

    app.handle_paste(pasted);

    assert!(app.pasted_blocks.is_empty());
    assert_eq!(app.draft_input_lines(24).len(), 6);
    let rendered = app
        .input_lines(24, 8)
        .into_iter()
        .map(|line| line_plain_text(&line))
        .collect::<Vec<_>>();
    assert!(rendered.len() > 1);
    let expected_first_line = format!("❯ {}", "A".repeat(22));
    assert_eq!(
        rendered.first().map(String::as_str),
        Some(expected_first_line.as_str())
    );
}

#[tokio::test]
async fn test_tab_reports_inline_tool_details_without_pasted_behavior() {
    let mut app = create_embedded_app();

    let _ = press(&mut app, KeyCode::Tab).await;
    assert!(app
        .status_hint
        .as_ref()
        .map(|(message, _)| message.contains("Tool details are shown inline"))
        .unwrap_or(false));

    let _ = press_with(&mut app, KeyCode::BackTab, KeyModifiers::SHIFT).await;
    assert!(app
        .status_hint
        .as_ref()
        .map(|(message, _)| message.contains("Tool details are shown inline"))
        .unwrap_or(false));
}

#[tokio::test]
async fn test_backspace_at_empty_input_removes_last_pasted_block() {
    let mut app = create_embedded_app();
    app.handle_paste(format!("{}\n{}", "A".repeat(420), "B".repeat(420)));
    app.handle_paste(format!("{}\n{}", "X".repeat(420), "Y".repeat(420)));
    app.input_buffer = app.pasted_blocks[0].marker.clone();
    app.cursor_index = app.input_buffer.chars().count();

    let _ = press(&mut app, KeyCode::Backspace).await;

    assert_eq!(app.pasted_blocks.len(), 2);
    assert_eq!(
        app.input_buffer,
        app.pasted_blocks[0]
            .marker
            .chars()
            .take(
                app.pasted_blocks[0]
                    .marker
                    .chars()
                    .count()
                    .saturating_sub(1)
            )
            .collect::<String>()
    );
}

#[tokio::test]
async fn test_escape_without_in_flight_clears_pasted_block_selection_only() {
    let (mut app, state) = mock_app();
    app.selected_pasted_block = Some(0);

    let _ = press(&mut app, KeyCode::Esc).await;

    assert!(app.selected_pasted_block.is_none());
    assert!(state.lock().unwrap().cancelled_sessions.is_empty());
}

#[test]
fn test_finish_active_stream_clears_live_turn_metrics() {
    let mut app = create_embedded_app();
    app.in_flight = true;
    app.turn_metrics_live = true;

    app.finish_active_stream("stream disconnected", true, false);

    assert!(!app.in_flight);
    assert!(!app.turn_metrics_live);
}

#[tokio::test]
async fn test_submit_input_composes_pasted_blocks_into_plain_text_message() {
    let mut app = initialized_app().await;
    let pasted = format!("{}\n{}", "A".repeat(420), "B".repeat(420));
    app.input_buffer = "Explain this log\n\n".to_string();
    app.cursor_index = app.input_buffer.chars().count();
    app.handle_paste(pasted.clone());
    app.cursor_index = app.input_buffer.chars().count();

    let should_quit = app.submit_input().await.unwrap();

    assert!(!should_quit);
    assert!(interactive_transcript_text(&app).contains(&format!("Explain this log\n\n{}", pasted)));
    tokio::time::timeout(Duration::from_secs(2), async {
        while app.pending_stream_connect.is_some() {
            app.poll_stream_connect().await;
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(app.pasted_blocks.is_empty());
    assert!(app.input_buffer.is_empty());
}

#[tokio::test]
async fn test_submit_input_sends_structured_skill_selection() {
    let (mut app, state) = create_initialized_mock_app().await;
    app.session_id = Some("sess-test".to_string());
    app.input_buffer = "please use $web-design-guidelines".to_string();
    app.selected_skills = vec![SkillSuggestion {
        name: "web-design-guidelines".to_string(),
        description: "Review web UI against design guidelines.".to_string(),
        short_description: None,
        root: PathBuf::from("/tmp/skills/web-design-guidelines"),
        path: PathBuf::from("/tmp/skills/web-design-guidelines/SKILL.md"),
        scope: talos_sdk::SkillScope::External,
        source_plugin: None,
        source_install: None,
        metadata: None,
    }];

    let should_quit = app.submit_input().await.unwrap();
    for _ in 0..10 {
        app.on_tick().await;
        tokio::task::yield_now().await;
        if !state.lock().unwrap().sent_requests.is_empty() {
            break;
        }
    }

    assert!(!should_quit);
    let state = state.lock().unwrap();
    let request = state.sent_requests.last().expect("expected sent request");
    assert_eq!(request.input.content.len(), 2);
    assert!(matches!(
        &request.input.content[0],
        AgentUserContent::Text { text } if text == "please use $web-design-guidelines"
    ));
    assert!(matches!(
        &request.input.content[1],
        AgentUserContent::SkillSelection { name, path }
            if name == "web-design-guidelines"
                && path == "/tmp/skills/web-design-guidelines/SKILL.md"
    ));
}

#[tokio::test]
async fn test_submit_input_sends_model_and_directory_after_first_turn() {
    let (mut app, state) = create_initialized_mock_app().await;
    app.session_id = Some("sess-test".to_string());
    app.current_model = "qwen-plus".to_string();
    app.startup_directory = PathBuf::from("/tmp/talos-tui");
    app.input_buffer = "check current weather".to_string();
    app.cursor_index = app.input_buffer.chars().count();

    let should_quit = app.submit_input().await.unwrap();
    for _ in 0..10 {
        app.on_tick().await;
        tokio::task::yield_now().await;
        if !state.lock().unwrap().sent_requests.is_empty() {
            break;
        }
    }

    assert!(!should_quit);
    let state = state.lock().unwrap();
    let request = state.sent_requests.last().expect("expected sent request");
    assert_eq!(
        request.model_selection.as_ref().map(|selection| {
            (
                selection.model_ref.provider.as_str(),
                selection.model_ref.id.as_str(),
            )
        }),
        Some(("mock", "qwen-plus"))
    );
    assert_eq!(
        request.current_directory.as_deref(),
        Some(std::path::Path::new("/tmp/talos-tui"))
    );
}

#[tokio::test]
async fn resumed_session_reads_permissions_from_its_worker() {
    let client = Arc::new(MockGatewayClient::new());
    let mut app = TuiApp::new_with_gateway_client(client.clone());
    let mut session = client.get_session("sess-test").await.unwrap();
    session.agent_id = Some("reviewer".into());
    session.node_id = "other".into();
    app.default_permission_mode = Some(talos_sdk::UserPermissionMode::ApproveForMe);
    app.load_session_history(session.clone());
    assert_eq!(app.permission_label(None), "Unknown");
    app.pending_command_task.take().unwrap().await.unwrap();
    app.poll_command_updates();
    assert_eq!(app.permission_label(None), "Ask for approval");
    session.agent_id = None;
    app.apply_session_snapshot(&session);
    assert_eq!(app.model_request.agent_id.as_deref(), Some("reviewer"));
    assert_eq!(
        client.state.lock().unwrap().last_model_request,
        Some(talos_sdk::ModelListRequest {
            agent_id: Some("reviewer".into()),
            node_id: Some("other".into()),
            provider_kind: None,
        })
    );
}

#[tokio::test]
async fn resumed_session_inherits_its_workspace_and_model() {
    let client = Arc::new(MockGatewayClient::new());
    let mut app = TuiApp::new_with_gateway_client(client.clone());
    app.initialize_session().await;
    let mut session = client.get_session("sess-test").await.unwrap();
    session.agent_id = Some("reviewer".into());
    session.model_selection.agent_options = Some(Default::default());
    app.current_project_id = Some("unrelated".into());
    app.load_session_history(session);
    app.pending_command_task.take().unwrap().await.unwrap();
    app.poll_command_updates();
    assert_eq!(
        client.state.lock().unwrap().last_model_request,
        Some(Default::default())
    );
    assert!(app.welcome_card().contains("Agent managed"));
    assert!(!app.welcome_card().contains("/permissions"));
    app.input_buffer = "/permissions".into();
    app.submit_input().await.unwrap();
    assert!(app.permission_picker.is_none());
    app.input_buffer = "/model".into();
    app.submit_input().await.unwrap();
    assert!(app.model_picker.is_none());
    app.input_buffer = "continue".into();
    app.submit_input().await.unwrap();
    tokio::task::yield_now().await;

    let state = client.state.lock().unwrap();
    let request = state.sent_requests.last().unwrap();
    assert_eq!(request.session_id, state.session_id);
    assert_eq!(request.current_directory, None);
    assert_eq!(request.project_id, None);
    assert_eq!(request.model_selection, None);
}

#[tokio::test]
async fn worktree_request_is_submitted_to_shared_turn_admission() {
    let client = Arc::new(MockGatewayClient::new());
    let mut app = TuiApp::new_with_gateway_client(client.clone());
    app.initialize_session().await;
    let message = "Bind existing worktree /tmp/linked-checkout";
    app.input_buffer = message.to_string();
    app.cursor_index = message.len();

    app.submit_input().await.unwrap();
    for _ in 0..10 {
        app.on_tick().await;
        tokio::task::yield_now().await;
        if !client.state.lock().unwrap().sent_requests.is_empty() {
            break;
        }
    }

    let state = client.state.lock().unwrap();
    let request = state.sent_requests.last().expect("expected a Turn request");
    assert!(request
        .input
        .content
        .iter()
        .any(|item| matches!(item, talos_sdk::AgentUserContent::Text { text } if text == message)));
}

#[test]
fn test_compose_user_input_text_expands_pasted_blocks_without_markers() {
    let mut app = create_embedded_app();
    let marker = "[Pasted text #1 · 2 lines]".to_string();
    app.input_buffer = format!("Explain this log\n\n{}", marker);
    app.cursor_index = app.input_buffer.chars().count();
    app.pasted_blocks
        .push(PastedTextBlock::new(marker, "line1\nline2".to_string()));

    let composed = app.compose_user_input_text().expect("compose input");

    assert_eq!(composed, "Explain this log\n\nline1\nline2");
}

#[tokio::test]
async fn test_submit_input_restores_pasted_blocks_when_queue_is_full() {
    let mut app = initialized_app().await;

    assert!(app.send_user_message("m1".to_string()).await.unwrap());
    for index in 2..=11 {
        assert!(app.send_user_message(format!("m{index}")).await.unwrap());
    }
    assert_eq!(app.message_queue.messages.len(), 10);

    let pasted = format!("{}\n{}", "A".repeat(420), "B".repeat(420));
    app.input_buffer = "overflow\n\n".to_string();
    app.cursor_index = app.input_buffer.chars().count();
    app.handle_paste(pasted.clone());
    app.cursor_index = app.input_buffer.chars().count();

    let should_quit = app.submit_input().await.unwrap();

    assert!(!should_quit);
    assert!(app.input_buffer.starts_with("overflow\n\n[Pasted text #1"));
    assert_eq!(app.pasted_blocks.len(), 1);
    assert_eq!(app.pasted_blocks[0].text, pasted);
}

#[tokio::test]
async fn test_app_server_initialize_loads_models_without_session() {
    let client = Arc::new(MockGatewayClient::new());
    {
        let mut state = client.state.lock().unwrap();
        state.models[0].model.reasoning = true;
        state.models[0].model.reasoning_effort = ReasoningEffort::Medium;
    }
    let gateway_client: Arc<dyn GatewayClient> = client.clone();
    let mut app = TuiApp::new_with_gateway_client(gateway_client);
    app.initialize_session().await;
    assert_eq!(app.session_id.as_deref(), None);
    assert!(app.available_models.iter().any(|m| m == "mock:qwen-plus"));
    assert_eq!(app.connection_status, "connected");
    assert_eq!(app.reasoning_effort_override, Some(ReasoningEffort::Medium));

    client.state.lock().unwrap().models[0]
        .model
        .reasoning_effort = ReasoningEffort::High;
    app.refresh_models_from_gateway().await.unwrap();

    assert_eq!(app.reasoning_effort_override, Some(ReasoningEffort::Medium));
    assert_eq!(
        app.current_model_selection().unwrap().reasoning_effort,
        Some(ReasoningEffort::Medium)
    );
    assert_eq!(app.current_model_status_label(), "qwen-plus medium");
}

#[tokio::test]
async fn test_app_server_initialize_retries_model_loading_before_succeeding() {
    let (mut app, state) = mock_app();
    state.lock().unwrap().list_models_failures_remaining = 3;

    app.initialize_session().await;

    assert_eq!(app.session_id.as_deref(), None);
    assert_eq!(app.connection_status, "connected");
    assert!(app
        .right_panel_events
        .iter()
        .any(|event| event.contains("model load retry 4/4")));
}

#[tokio::test]
async fn test_app_server_initialize_does_not_create_session() {
    let mut app = create_app_server_app();

    app.initialize_session().await;

    assert_eq!(app.session_id.as_deref(), None);
    assert_eq!(app.connection_status, "connected");
    assert!(app
        .right_panel_events
        .iter()
        .any(|event| event.contains("draft chat ready")));
}

#[tokio::test]
async fn test_model_command_updates_app_server_session_model() {
    let mut app = initialized_app().await;
    app.input_buffer = "/model mock:gpt-5.3 medium".to_string();
    app.cursor_index = app.input_buffer.chars().count();
    let should_quit = app.submit_input().await.unwrap();
    for _ in 0..10 {
        app.on_tick().await;
        tokio::task::yield_now().await;
        if app.pending_command_update.is_none() {
            break;
        }
    }
    assert!(!should_quit);
    assert_eq!(app.current_model, "gpt-5.3 medium");
    let transcript = interactive_transcript_text(&app);
    assert!(transcript.contains("/model mock:gpt-5.3 medium"));
    assert!(transcript.contains("Model changed to gpt-5.3 medium"));
}

#[tokio::test]
async fn test_compact_command_triggers_session_compaction() {
    let (mut app, state) = mock_app();
    app.initialize_session().await;
    app.session_id = Some("sess-test".to_string());
    let should_quit = submit_command_and_tick(&mut app, "/compact").await;

    assert!(!should_quit);
    assert_eq!(state.lock().unwrap().compact_calls, 1);
    let transcript = interactive_transcript_text(&app);
    assert!(transcript.contains("/compact"));
    assert!(transcript.contains("Session compaction completed"));
}

#[tokio::test]
async fn test_clear_command_resets_local_chat_and_session_usage() {
    let (mut app, state) = create_initialized_mock_app().await;
    app.session_id = Some("sess-test".to_string());
    app.session_usage = TokenUsage {
        input_tokens: 20,
        output_tokens: 10,
        reasoning_tokens: None,
        total_tokens: 30,
        cache_creation_input_tokens: Some(4),
        cache_read_input_tokens: Some(6),
    };
    app.render_runtime.append_system_notice("old answer");
    let should_quit = submit_command_and_tick(&mut app, "/clear").await;

    assert!(!should_quit);
    assert_eq!(state.lock().unwrap().clear_calls, 1);
    assert_eq!(app.session_usage, TokenUsage::default());
    let transcript = interactive_transcript_text(&app);
    assert!(!transcript.contains("old answer"));
    assert!(transcript.contains("Session context cleared"));
}

#[tokio::test]
async fn test_help_command_writes_transcript() {
    let mut app = create_embedded_app();
    app.input_buffer = "/help".to_string();
    app.cursor_index = app.input_buffer.chars().count();

    let should_quit = app.submit_input().await.unwrap();

    assert!(!should_quit);
    let transcript = interactive_transcript_text(&app);
    assert!(transcript.contains("/help"));
    assert!(transcript.contains("Commands: /help /model /models /permissions /sessions"));
}

#[tokio::test]
async fn test_status_command_displays_cache_usage_metrics() {
    let client = Arc::new(MockGatewayClient::new());
    client.state.lock().unwrap().session_usage = TokenUsage {
        input_tokens: 120,
        output_tokens: 45,
        reasoning_tokens: None,
        total_tokens: 165,
        cache_creation_input_tokens: Some(9),
        cache_read_input_tokens: Some(21),
    };
    let gateway_client: Arc<dyn GatewayClient> = client;
    let mut app = TuiApp::new_with_gateway_client(gateway_client);
    app.initialize_session().await;
    app.session_id = Some("sess-test".to_string());
    app.session_usage = TokenUsage {
        input_tokens: 12,
        output_tokens: 5,
        reasoning_tokens: None,
        total_tokens: 17,
        cache_creation_input_tokens: Some(2),
        cache_read_input_tokens: Some(3),
    };
    let should_quit = submit_command_and_tick(&mut app, "/status").await;

    assert!(!should_quit);
    let status_text = interactive_transcript_text(&app);
    assert_eq!(
        status_text
            .lines()
            .filter(|line| *line == "/status")
            .count(),
        1
    );
    assert!(status_text.contains("Talos TUI"));
    assert!(
        status_text.contains("Model:            qwen-plus (mock, reasoning off, summaries auto)")
    );
    assert!(status_text.contains("Account:          talos@example.com"));
    assert!(status_text.contains("Session:          sess-test"));
    assert!(status_text.contains("Runtime:          embedded ● connected"));
    assert!(status_text.contains("165 tokens · cache read 21"));
}

#[tokio::test]
async fn test_start_turn_stream_updates_final_answer_block() {
    let mut app = initialized_app().await;
    assert!(app.send_user_message("hello".to_string()).await.unwrap());

    for _ in 0..40 {
        app.on_tick().await;
        tokio::task::yield_now().await;
        if !app.in_flight && app.message_queue.messages.is_empty() {
            break;
        }
    }

    let final_answer = interactive_transcript_text(&app);
    assert!(final_answer.contains("# Title"));
    assert!(final_answer.contains("- item"));
    assert!(final_answer.contains("hello"));
}

#[tokio::test]
async fn test_thinking_block_is_not_created_before_first_delta() {
    let mut app = initialized_app().await;
    assert!(app.send_user_message("hello".to_string()).await.unwrap());

    assert!(app.in_flight);
    assert!(!app.received_output_delta);
    assert!(interactive_transcript_text(&app).contains("hello"));
    assert!(app.is_agent_working());
}

#[tokio::test]
async fn test_reasoning_delta_renders_plain_text_and_preserves_paragraphs() {
    let mut app = initialized_app().await;
    app.session_id = Some("sess-test".to_string());

    app.handle_stream_event(reasoning_block_started_event(
        "msg-think",
        "sess-test",
        1,
        "First line",
    ));
    app.handle_stream_event(reasoning_block_started_event(
        "msg-think",
        "sess-test",
        2,
        "\n\n",
    ));
    app.handle_stream_event(reasoning_block_started_event(
        "msg-think",
        "sess-test",
        3,
        "Second paragraph",
    ));

    let thinking = interactive_transcript_text(&app);

    assert!(thinking.ends_with("First line\n\nSecond paragraph"));
}

#[test]
fn test_history_replay_feeds_transcript_projection() {
    let mut app = create_embedded_app();
    let snapshot = completed_history_response(
        vec![
            completed_text_message(
                "message-user",
                talos_sdk::AgentMessageRole::User,
                "history question",
            ),
            completed_text_message(
                "message-agent",
                talos_sdk::AgentMessageRole::Agent,
                "history answer",
            ),
        ],
        Some(12_300),
    );

    let item_count = app.replay_history_snapshot(snapshot);

    assert_eq!(item_count, 2);
    let pending_text = app
        .render_runtime
        .store()
        .pending_terminal_projection()
        .into_iter()
        .flat_map(|block| block.lines)
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(pending_text.contains("history answer"));
    app.rebuild_chat_render_state(ratatui::layout::Rect::new(0, 0, 80, 20));
    let rendered_text = app
        .rendered_chat_lines
        .iter()
        .map(|line| line_plain_text(&line.display))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered_text.contains("✻ Brewed for 12s"));
}

#[test]
fn test_history_replay_feeds_input_history() {
    let mut app = create_embedded_app();
    let snapshot = completed_history_response(
        vec![completed_text_message(
            "message-user",
            talos_sdk::AgentMessageRole::User,
            "previous question",
        )],
        None,
    );

    app.replay_history_snapshot(snapshot);
    app.navigate_message_history(-1);

    assert_eq!(app.input_buffer, "previous question");
}

#[test]
fn test_stream_events_feed_transcript_projection() {
    let mut app = create_embedded_app();
    app.session_id = Some("sess-test".to_string());

    app.handle_stream_event(assistant_block_started_event(
        "msg-transcript",
        "sess-test",
        1,
    ));
    app.handle_stream_event(assistant_text_delta_event(
        "msg-transcript",
        "sess-test",
        2,
        "hello",
    ));
    app.handle_stream_event(assistant_phase_delta_event(
        "msg-transcript",
        "sess-test",
        3,
        talos_sdk::AgentAssistantTextPhase::FinalAnswer,
    ));
    app.handle_stream_event(assistant_block_completed_event(
        "msg-transcript",
        "sess-test",
        4,
        "hello",
    ));

    let pending_text = app
        .render_runtime
        .store()
        .pending_terminal_projection()
        .into_iter()
        .flat_map(|block| block.lines)
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(pending_text.contains("hello"));
}

#[tokio::test]
async fn test_modes_alias_works_as_models() {
    let client = Arc::new(MockGatewayClient::new());
    {
        let mut state = client.state.lock().unwrap();
        state.models[0].model.reasoning = true;
        state.models[0].model.reasoning_effort = ReasoningEffort::Medium;
    }
    let gateway_client: Arc<dyn GatewayClient> = client.clone();
    let mut app = TuiApp::new_with_gateway_client(gateway_client);
    app.initialize_session().await;
    app.reasoning_effort_override = Some(ReasoningEffort::High);
    client.state.lock().unwrap().models[0]
        .model
        .reasoning_effort = ReasoningEffort::Light;
    let _ = submit_command_and_tick(&mut app, "/modes").await;
    assert!(interactive_transcript_text(&app).contains("Available models"));
    assert_eq!(app.reasoning_effort_override, Some(ReasoningEffort::High));
    assert_eq!(
        app.current_model_selection().unwrap().reasoning_effort,
        Some(ReasoningEffort::High)
    );
}

#[tokio::test]
async fn test_queued_messages_do_not_add_system_noise_blocks() {
    let mut app = initialized_app().await;

    assert!(app.send_user_message("m1".to_string()).await.unwrap());
    let before = app.render_runtime.store().blocks().len();
    assert!(app.send_user_message("m2".to_string()).await.unwrap());
    assert_eq!(app.render_runtime.store().blocks().len(), before);
}

#[tokio::test]
async fn test_submit_input_queues_without_adding_user_block() {
    let mut app = initialized_app().await;

    app.input_buffer = "m1".to_string();
    app.cursor_index = app.input_buffer.chars().count();
    let _ = app.submit_input().await.unwrap();

    app.input_buffer = "m2".to_string();
    app.cursor_index = app.input_buffer.chars().count();
    let before = app.render_runtime.store().blocks().len();
    let _ = app.submit_input().await.unwrap();

    assert_eq!(app.render_runtime.store().blocks().len(), before);
    assert_eq!(app.message_queue.messages.len(), 1);
    assert_eq!(
        app.message_queue
            .messages
            .first()
            .map(crate::message_queue::queued_message_text),
        Some("m2".to_string())
    );
    let transcript = interactive_transcript_text(&app);
    assert!(transcript.contains("m1"));
    assert!(!transcript.contains("m2"));
}

#[tokio::test]
async fn test_submit_input_keeps_text_when_queue_is_full() {
    let mut app = initialized_app().await;

    assert!(app.send_user_message("m1".to_string()).await.unwrap());
    for index in 2..=11 {
        assert!(app.send_user_message(format!("m{index}")).await.unwrap());
    }
    assert_eq!(app.message_queue.messages.len(), 10);

    let before_blocks = app.render_runtime.store().blocks().len();
    app.input_buffer = "overflow".to_string();
    app.cursor_index = app.input_buffer.chars().count();

    let should_quit = app.submit_input().await.unwrap();
    assert!(!should_quit);
    assert_eq!(app.render_runtime.store().blocks().len(), before_blocks);
    assert_eq!(app.input_buffer, "overflow");
    assert_eq!(app.message_queue.messages.len(), 10);
    assert!(app
        .status_hint
        .as_ref()
        .map(|(msg, _)| msg.contains("Queue is full"))
        .unwrap_or(false));
}

#[tokio::test]
async fn test_timeout_uses_status_hint_not_chat_block() {
    let mut app = initialized_app().await;
    app.in_flight = true;
    app.last_stream_event_at =
        Some(Instant::now() - STREAM_STALL_TIMEOUT - Duration::from_millis(1));

    let before_transcript = interactive_transcript_text(&app);
    app.on_tick().await;

    assert_eq!(interactive_transcript_text(&app), before_transcript);
    assert!(app
        .status_hint
        .as_ref()
        .map(|(msg, _)| msg.contains("timed out"))
        .unwrap_or(false));
}

#[tokio::test]
async fn test_stale_timeline_events_are_ignored() {
    let mut app = initialized_app().await;
    app.in_flight = true;
    app.active_stream_turn_id = Some("turn-test".to_string());
    app.last_stream_sequence = Some(3);
    let mut stale_event = assistant_text_delta_event("msg-stale", "sess-test", 4, "stale");
    if let talos_sdk::TimelineEventPayload::Agent(event) = &mut stale_event.event {
        event.identity.turn_id = "turn-stale".to_string();
    }
    app.handle_stream_event(stale_event);

    assert!(!interactive_transcript_text(&app).contains("stale"));
    assert!(app
        .right_panel_events
        .iter()
        .any(|line| line.contains("ignored stale event")));
}

#[tokio::test]
async fn test_duplicate_stream_sequence_is_ignored() {
    let mut app = initialized_app().await;
    app.in_flight = true;
    app.session_id = Some("sess-test".to_string());
    app.active_stream_turn_id = Some("turn-test".to_string());
    app.last_stream_sequence = Some(3);
    app.last_stream_event_id = Some("ev_3".to_string());
    let before = interactive_transcript_text(&app);

    app.handle_stream_event(assistant_text_delta_event(
        "msg-current",
        "sess-test",
        3,
        " duplicate",
    ));

    assert_eq!(interactive_transcript_text(&app), before);
    assert_eq!(app.last_stream_sequence, Some(3));
    assert_eq!(app.last_stream_event_id.as_deref(), Some("ev_3"));
}

#[tokio::test]
async fn test_stale_tool_event_does_not_advance_sequence_or_block_valid_output() {
    let mut app = create_in_flight_app().await;
    app.active_stream_turn_id = Some("turn-test".to_string());
    app.last_stream_sequence = Some(3);

    let mut stale_event = tool_result_block_completed_event(
        "msg-stale",
        "sess-test",
        99,
        "call-current",
        "bash",
        "stale",
        false,
    );
    if let talos_sdk::TimelineEventPayload::Agent(event) = &mut stale_event.event {
        event.identity.turn_id = "turn-stale".to_string();
    }
    app.handle_stream_event(stale_event);

    assert_eq!(app.last_stream_sequence, Some(3));

    app.handle_stream_event(assistant_block_started_event("msg-current", "sess-test", 4));
    app.handle_stream_event(assistant_text_delta_event(
        "msg-current".to_string(),
        "sess-test",
        5,
        "final answer",
    ));
    app.handle_stream_event(assistant_block_completed_event(
        "msg-current",
        "sess-test",
        6,
        "final answer",
    ));

    assert!(interactive_transcript_text(&app).contains("final answer"));
}

#[tokio::test]
async fn test_tool_result_updates_the_call_linked_by_call_id() {
    let mut app = create_in_flight_app().await;
    app.render_runtime.append_user_input("Fetch asset size");

    app.handle_stream_event(tool_call_block_started_event(
        "msg-tool-merge",
        "sess-test",
        1,
        "call-start",
        "bash",
        serde_json::json!({"cmd": "curl -sL https://talos.love/assets/index.css | wc -c"}),
    ));

    app.handle_stream_event(tool_result_block_completed_event(
        "msg-tool-merge",
        "sess-test",
        2,
        "call-start",
        "bash",
        "17576",
        false,
    ));

    let transcript = interactive_transcript_text(&app);
    assert!(transcript.contains("● Bash(curl -sL https://talos.love/assets/index.css | wc -c)"));
    assert!(transcript
        .contains("● Bash(curl -sL https://talos.love/assets/index.css | wc -c) completed"));
    assert!(transcript.contains("17576"));
}

#[tokio::test]
async fn test_tool_progress_updates_transcript_projection() {
    let mut app = create_in_flight_app().await;

    app.handle_stream_event(tool_call_block_started_event(
        "msg-tool-progress",
        "sess-test",
        1,
        "call-bash",
        "bash",
        serde_json::json!({"cmd": "printf 'first\\nsecond\\n'"}),
    ));
    app.handle_stream_event(tool_progress_event(
        "msg-tool-progress",
        "sess-test",
        2,
        "call-bash",
        talos_sdk::AgentToolProgress {
            kind: talos_sdk::TalosToolProgressKind::Stdout,
            text: "first\n".to_string(),
            occurred_at: 2,
        },
    ));
    app.handle_stream_event(tool_progress_event(
        "msg-tool-progress",
        "sess-test",
        3,
        "call-bash",
        talos_sdk::AgentToolProgress {
            kind: talos_sdk::TalosToolProgressKind::Stdout,
            text: "sec".to_string(),
            occurred_at: 3,
        },
    ));
    app.handle_stream_event(tool_progress_event(
        "msg-tool-progress",
        "sess-test",
        4,
        "call-bash",
        talos_sdk::AgentToolProgress {
            kind: talos_sdk::TalosToolProgressKind::Stdout,
            text: "ond\n".to_string(),
            occurred_at: 4,
        },
    ));

    let transcript = interactive_transcript_text(&app);
    assert!(transcript.contains("● Bash(printf 'first\\nsecond\\n')"));
    assert!(transcript.contains("  ⎿ second"));
    assert!(!transcript.contains("  ⎿ ond"));
}

#[tokio::test]
async fn test_turn_completed_finishes_stream_without_output_delta() {
    let mut app = initialized_app().await;
    app.in_flight = true;
    app.received_output_delta = false;
    app.session_id = Some("sess-test".to_string());

    app.handle_stream_event(turn_completed_event("sess-test", 1));

    assert!(!app.in_flight);
    assert!(!app.received_output_delta);
}

#[tokio::test]
async fn test_execution_summary_stays_in_right_panel_not_transcript() {
    let mut app = create_in_flight_app().await;

    app.handle_stream_event(execution_summary_completed_event(
        "msg-summary",
        "sess-test",
        1,
        "Kernel summary: executed 1 tool call(s).",
    ));

    assert!(!interactive_transcript_text(&app).contains("Kernel summary"));
    assert!(app
        .right_panel_events
        .iter()
        .any(|line| line.contains("execution summary: Kernel summary: executed 1 tool call(s).")));
}
struct StreamDriver<'a> {
    app: &'a mut TuiApp,
    session_id: &'a str,
    message_id: &'a str,
    next_seq: u64,
}

impl<'a> StreamDriver<'a> {
    fn new(app: &'a mut TuiApp, message_id: &'a str) -> Self {
        Self {
            app,
            session_id: "sess-test",
            message_id,
            next_seq: 1,
        }
    }

    fn seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        seq
    }

    fn app(&self) -> &TuiApp {
        self.app
    }

    fn push(&mut self, event: TimelineEvent) {
        self.app.handle_stream_event(event);
    }

    fn commentary_start(&mut self) {
        let seq = self.seq();
        self.push(commentary_block_started_event(
            self.message_id,
            self.session_id,
            seq,
        ));
    }

    fn commentary_delta(&mut self, delta: &str) {
        let seq = self.seq();
        self.push(commentary_delta_event(
            self.message_id,
            self.session_id,
            seq,
            delta,
        ));
    }

    fn pending_start(&mut self) {
        let seq = self.seq();
        self.push(pending_assistant_block_started_event(
            self.message_id,
            self.session_id,
            seq,
        ));
    }

    fn pending_delta(&mut self, delta: &str) {
        let seq = self.seq();
        self.push(pending_assistant_text_delta_event(
            self.message_id,
            self.session_id,
            seq,
            delta,
        ));
    }

    fn phase_delta(&mut self, phase: AgentAssistantTextPhase) {
        let seq = self.seq();
        self.push(assistant_phase_delta_event(
            self.message_id,
            self.session_id,
            seq,
            phase,
        ));
    }

    fn block_start(&mut self, block_id: &str, phase: AgentAssistantTextPhase) {
        let seq = self.seq();
        self.push(assistant_block_started_event_with_phase(
            self.message_id,
            self.session_id,
            seq,
            block_id,
            phase,
            "",
        ));
    }

    fn block_delta(&mut self, block_id: &str, delta: &str) {
        let seq = self.seq();
        self.push(block_text_delta_event(
            self.message_id,
            self.session_id,
            seq,
            block_id,
            delta,
        ));
    }

    fn block_phase(&mut self, block_id: &str, phase: AgentAssistantTextPhase) {
        let seq = self.seq();
        self.push(assistant_phase_delta_event_for_block(
            self.message_id,
            self.session_id,
            seq,
            block_id,
            phase,
        ));
    }

    fn block_completed(&mut self, block_id: &str, text: &str) {
        let seq = self.seq();
        self.push(assistant_block_completed_event_for_block(
            self.message_id,
            self.session_id,
            seq,
            block_id,
            text,
        ));
    }

    fn assistant_start(&mut self) {
        let seq = self.seq();
        self.push(assistant_block_started_event(
            self.message_id,
            self.session_id,
            seq,
        ));
    }

    fn assistant_delta(&mut self, delta: &str) {
        let seq = self.seq();
        self.push(assistant_text_delta_event(
            self.message_id,
            self.session_id,
            seq,
            delta,
        ));
    }

    fn assistant_completed(&mut self, text: &str) {
        let seq = self.seq();
        self.push(assistant_block_completed_event(
            self.message_id,
            self.session_id,
            seq,
            text,
        ));
    }

    fn tool_start(&mut self, call_id: &str, name: &str, args: serde_json::Value) {
        let seq = self.seq();
        self.push(tool_call_block_started_event(
            self.message_id,
            self.session_id,
            seq,
            call_id,
            name,
            args,
        ));
    }

    fn turn_done(&mut self) {
        let seq = self.seq();
        self.push(turn_completed_event(self.session_id, seq));
    }
}

#[tokio::test]
async fn test_commentary_stream_does_not_update_final_answer_block() {
    let mut app = create_in_flight_app().await;
    let mut stream = StreamDriver::new(&mut app, "msg-commentary");
    stream.commentary_start();
    stream.commentary_delta("I will inspect the workspace.");

    assert!(interactive_transcript_text(&app).contains("I will inspect the workspace."));
    assert!(!app.received_output_delta);
}

#[tokio::test]
async fn test_unknown_stream_moves_to_final_answer_when_committed_final() {
    for (phase, expects_output_delta, delta_text) in [
        (
            AgentAssistantTextPhase::FinalAnswer,
            true,
            "Final answer text.",
        ),
        (
            AgentAssistantTextPhase::Commentary,
            false,
            "I will inspect the workspace.",
        ),
    ] {
        let mut app = create_in_flight_app().await;
        let mut stream = StreamDriver::new(&mut app, "msg-unknown");
        stream.pending_start();
        stream.pending_delta(delta_text);
        assert!(interactive_transcript_text(stream.app()).contains(delta_text));
        stream.phase_delta(phase);
        assert!(interactive_transcript_text(stream.app()).contains(delta_text));
        assert_eq!(stream.app().received_output_delta, expects_output_delta);
    }
}

#[tokio::test]
async fn test_interleaved_unknown_items_do_not_share_live_blocks() {
    let mut app = create_in_flight_app().await;
    let mut stream = StreamDriver::new(&mut app, "msg-unknown");
    stream.block_start("unknown-a", AgentAssistantTextPhase::Pending);
    stream.block_delta("unknown-a", "First commentary. ");
    stream.block_start("unknown-b", AgentAssistantTextPhase::Pending);
    stream.block_delta("unknown-b", "Final candidate.");
    stream.block_phase("unknown-b", AgentAssistantTextPhase::FinalAnswer);

    let transcript = interactive_transcript_text(&app);
    assert!(transcript.contains("First commentary."));
    assert!(transcript.contains("Final candidate."));
    assert!(app.received_output_delta);
}

#[tokio::test]
async fn test_completed_final_content_updates_committed_unknown_final() {
    let mut app = create_in_flight_app().await;
    let mut stream = StreamDriver::new(&mut app, "msg-final");
    stream.block_start("unknown-final", AgentAssistantTextPhase::Pending);
    stream.block_delta("unknown-final", "Partial final");
    stream.block_phase("unknown-final", AgentAssistantTextPhase::FinalAnswer);
    stream.block_completed("unknown-final", "Partial final with canonical suffix.");

    assert!(interactive_transcript_text(&app).contains("Partial final with canonical suffix."));
}

#[tokio::test]
async fn test_tool_using_stream_projects_final_answer_during_tool_activity() {
    let mut app = create_in_flight_app().await;
    let mut stream = StreamDriver::new(&mut app, "msg-tools");
    stream.assistant_start();
    stream.assistant_delta("Draft summary");
    assert!(interactive_transcript_text(stream.app()).contains("Draft summary"));
    assert!(stream.app().received_output_delta);

    stream.tool_start(
        "call-buffer",
        "read",
        serde_json::json!({"path":"/tmp/example.txt"}),
    );
    stream.assistant_delta("\nFinal answer");
    assert!(interactive_transcript_text(stream.app()).contains("Draft summary\nFinal answer"));
    assert!(stream.app().received_output_delta);

    stream.assistant_completed("Draft summary\nFinal answer");
    stream.turn_done();
    assert!(interactive_transcript_text(stream.app()).contains("Draft summary\nFinal answer"));
    assert!(stream.app().received_output_delta);
}

#[tokio::test]
async fn test_completed_final_text_renders_when_no_delta_arrived() {
    let mut app = create_in_flight_app().await;
    let mut stream = StreamDriver::new(&mut app, "msg-final");
    stream.assistant_start();
    stream.assistant_completed("Final summary from completed content.");

    assert!(interactive_transcript_text(&app).contains("Final summary from completed content."));
    assert!(app.received_output_delta);
}

#[tokio::test]
async fn test_stream_event_updates_live_projection() {
    let mut app = create_in_flight_app().await;
    let mut stream = StreamDriver::new(&mut app, "msg-follow");
    stream.assistant_start();
    stream.assistant_delta("hello");

    assert!(interactive_transcript_text(&app).contains("hello"));
}
