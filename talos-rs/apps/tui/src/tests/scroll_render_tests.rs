use super::*;
use crate::render_runtime::common::style::StyledLine;
use crate::render_runtime::transcript::block::{FinalizedTranscriptBlock, TranscriptBlockKind};
use ratatui::{backend::TestBackend, style::Color, Terminal};

fn make_block(kind: TranscriptBlockKind, lines: Vec<StyledLine>) -> FinalizedTranscriptBlock {
    FinalizedTranscriptBlock::new(kind, lines)
}

fn append_transcript_answer(app: &mut TuiApp, user: &str, answer: &str) {
    app.render_runtime.append_user_input(user);
    app.render_runtime.append_history([make_block(
        TranscriptBlockKind::FinalAnswer,
        vec![StyledLine::plain(answer)],
    )]);
}

fn sync_pending_terminal(app: &mut TuiApp) {
    let synced_block_ids = app
        .render_runtime
        .pending_terminal_projection()
        .into_iter()
        .map(|block| block.block_id)
        .collect::<Vec<_>>();
    app.render_runtime
        .mark_terminal_blocks_synced(synced_block_ids);
}

fn rendered_texts(app: &TuiApp) -> Vec<String> {
    app.rendered_chat_lines
        .iter()
        .map(|line| line_plain_text(&line.display))
        .collect()
}

fn rebuild_texts(app: &mut TuiApp, width: u16, height: u16) -> Vec<String> {
    app.rebuild_chat_render_state(Rect::new(0, 0, width, height));
    rendered_texts(app)
}

fn token_usage(input: u32, output: u32, cache_write: u32, cache_read: u32) -> TokenUsage {
    TokenUsage {
        input_tokens: input,
        output_tokens: output,
        reasoning_tokens: None,
        total_tokens: input + output,
        cache_creation_input_tokens: (cache_write > 0).then_some(cache_write),
        cache_read_input_tokens: (cache_read > 0).then_some(cache_read),
    }
}

async fn initialized_app_server_app(model: &str, window: u32) -> TuiApp {
    let mut app = initialized_app().await;
    set_test_model_info(&mut app, model, window);
    app.current_model = model.to_string();
    app.session_id = Some("sess-test".to_string());
    app
}

fn draw_ui_buffer(app: &mut TuiApp, width: u16, height: u16) -> ratatui::buffer::Buffer {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|frame| app.render_ui(frame)).unwrap();
    terminal.backend().buffer().clone()
}

fn draw_ui_lines(app: &mut TuiApp, width: u16, height: u16) -> Vec<String> {
    buffer_lines(&draw_ui_buffer(app, width, height))
}

fn sample_run_metrics(
    model_rounds: u32,
    tool_calls: u32,
    tool_successes: u32,
    tool_errors: u32,
    usage: TokenUsage,
    duration_ms: Option<u64>,
) -> AgentRunMetrics {
    AgentRunMetrics {
        model_rounds,
        tool_calls,
        tool_successes,
        tool_errors,
        usage,
        context: None,
        duration_ms,
    }
}

fn plain_block(kind: TranscriptBlockKind, text: &str) -> FinalizedTranscriptBlock {
    make_block(kind, vec![StyledLine::plain(text)])
}

fn append_notices(app: &mut TuiApp, count: usize) {
    for index in 0..count {
        app.render_runtime
            .append_system_notice(format!("notice {index:03}"));
    }
}

fn pos(lines: &[String], pat: &str) -> usize {
    lines
        .iter()
        .position(|line| line.contains(pat))
        .unwrap_or_else(|| panic!("expected line containing {pat:?}"))
}

async fn mock_app_init_with(
    configure: impl FnOnce(&mut MockGatewayState),
) -> (TuiApp, std::sync::Arc<std::sync::Mutex<MockGatewayState>>) {
    let (mut app, state) = mock_app();
    configure(&mut state.lock().unwrap());
    app.initialize_session().await;
    (app, state)
}

async fn tick_until(app: &mut TuiApp, max_ticks: usize, done: impl Fn(&TuiApp) -> bool) {
    for _ in 0..max_ticks {
        app.on_tick().await;
        tokio::task::yield_now().await;
        if done(app) {
            break;
        }
    }
}

fn has_block_with_line(app: &TuiApp, kind: TranscriptBlockKind, exact: &str) -> bool {
    app.render_runtime.store().blocks().iter().any(|block| {
        block.kind == kind
            && block
                .lines
                .iter()
                .any(|line| line.content.plain_text() == exact)
    })
}

async fn submit_quit(app: &mut TuiApp) -> bool {
    app.input_buffer = "/quit".to_string();
    app.cursor_index = app.input_buffer.chars().count();
    app.submit_input().await.unwrap()
}

fn deliver_session_usage_refresh(
    app: &mut TuiApp,
    session_id: &str,
    session: talos_sdk::SessionInfo,
) {
    if let Some(task) = app.pending_session_usage_refresh_task.take() {
        task.abort();
    }
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    tx.try_send(crate::types::SessionUsageRefresh {
        session_id: session_id.to_string(),
        result: Ok(session),
    })
    .expect("ready session usage refresh should fit in channel");
    app.pending_session_usage_refresh = Some(rx);
}

#[test]
fn test_input_status_line_uses_dynamic_token_left_percent() {
    let mut app = create_embedded_app();
    set_test_model_info(&mut app, "kimi-k2.5", 32_768);
    app.available_model_info[0].model.reasoning = true;
    app.available_model_info[0].selection_capabilities =
        app.available_model_info[0].model.selection_capabilities();
    app.current_model = "kimi-k2.5".to_string();
    app.reasoning_effort_override = Some(talos_sdk::ReasoningEffort::High);
    app.session_usage = TokenUsage {
        input_tokens: 964,
        output_tokens: 16,
        total_tokens: 980,
        ..TokenUsage::default()
    };
    app.session_context_usage = talos_sdk::ContextUsage::new(980, 32_768, 30_000, 1);

    let text = line_plain_text(&app.input_status_line(120));

    assert!(text.contains("kimi-k2.5 high"));
    assert!(text.contains("97% left"));
}

#[tokio::test]
async fn test_turn_completed_updates_session_usage_without_inferring_context_usage() {
    let client = std::sync::Arc::new(MockGatewayClient::new());
    let gateway_client: std::sync::Arc<dyn GatewayClient> = client.clone();
    let mut app = TuiApp::new_with_gateway_client(gateway_client);
    app.initialize_session().await;
    set_test_model_info(&mut app, "kimi-k2.5", 32_768);
    app.current_model = "kimi-k2.5".to_string();
    app.in_flight = true;
    app.received_output_delta = false;
    app.session_id = Some("sess-test".to_string());
    app.session_context_usage = talos_sdk::ContextUsage::new(400, 32_768, 30_000, 1);
    {
        let mut state = client.state.lock().unwrap();
        state.session_usage = token_usage(1_100, 45, 7, 13);
        state.session_context_usage = talos_sdk::ContextUsage::new(1_020, 32_768, 30_000, 2);
        state.current_project_root = Some(std::path::PathBuf::from("/tmp/bound-worktree"));
    }

    app.handle_stream_event(metrics_updated_event(
        "sess-test",
        1,
        AgentRunMetrics {
            usage: token_usage(964, 16, 7, 13),
            ..AgentRunMetrics::default()
        },
    ));
    app.handle_stream_event(turn_completed_event("sess-test", 2));

    assert_eq!(app.session_usage.total_tokens, 980);
    assert_eq!(app.session_usage.cache_creation_input_tokens, Some(7));
    assert_eq!(app.session_usage.cache_read_input_tokens, Some(13));
    assert_eq!(app.token_left_percent(), None);

    let refreshed_session = client
        .get_session("sess-test")
        .await
        .expect("mock session refresh should succeed");
    deliver_session_usage_refresh(&mut app, "sess-test", refreshed_session.clone());
    app.session_id = Some("sess-other".to_string());
    app.poll_session_usage_refresh();
    assert_eq!(app.session_usage.total_tokens, 980);
    assert_eq!(app.session_context_usage, None);

    assert!(!line_plain_text(&app.input_status_line(120)).contains("/tmp/bound-worktree"));

    app.session_id = Some("sess-test".to_string());
    deliver_session_usage_refresh(&mut app, "sess-test", refreshed_session);
    app.poll_session_usage_refresh();
    assert!(line_plain_text(&app.input_status_line(120)).contains("/tmp/bound-worktree"));
    assert_eq!(app.session_usage.total_tokens, 1_145);
    assert_eq!(
        app.session_context_usage
            .as_ref()
            .map(|usage| usage.used_tokens),
        Some(1_020)
    );
}

#[tokio::test]
async fn test_live_metrics_do_not_overwrite_session_usage_before_turn_completed() {
    let mut app = initialized_app_server_app("kimi-k2.5", 1_000).await;
    app.session_usage = token_usage(80, 20, 3, 5);

    let turn_usage = token_usage(30, 10, 2, 4);
    let live_metrics = sample_run_metrics(2, 3, 2, 1, turn_usage.clone(), Some(1_250));
    let final_metrics = AgentRunMetrics {
        duration_ms: Some(1_500),
        ..live_metrics.clone()
    };

    app.in_flight = true;
    app.active_message = Some("Inspect live metrics".to_string());
    app.handle_stream_event(metrics_updated_event("sess-test", 1, live_metrics.clone()));

    assert_eq!(app.session_usage.total_tokens, 100);
    assert_eq!(app.turn_metrics, Some(live_metrics));
    assert!(app.turn_metrics_live);
    assert_eq!(app.displayed_usage().total_tokens, 140);
    assert_eq!(app.displayed_usage().cache_creation_input_tokens, Some(5));
    assert_eq!(app.displayed_usage().cache_read_input_tokens, Some(9));
    assert_eq!(app.token_left_percent(), None);
    let live_metrics_line = app
        .turn_metrics_status_line(180)
        .map(|line| line_plain_text(&line))
        .unwrap();
    assert!(
        live_metrics_line.contains("live · 2 rounds · 3 tools · 2 ok · 1 err · 40 tokens · 1.2s")
    );
    assert!(!live_metrics_line.contains("Brewing"));
    let input_status = line_plain_text(&app.input_status_line(180));
    assert!(!input_status.contains('%'));
    assert!(!input_status.contains("Brewing"));

    app.handle_stream_event(metrics_updated_event("sess-test", 2, final_metrics.clone()));
    app.handle_stream_event(turn_completed_event("sess-test", 3));

    assert_eq!(app.session_usage.total_tokens, 140);
    assert_eq!(app.session_usage.cache_creation_input_tokens, Some(5));
    assert_eq!(app.session_usage.cache_read_input_tokens, Some(9));
    assert_eq!(app.turn_metrics, Some(final_metrics));
    assert!(!app.turn_metrics_live);
    assert_eq!(app.token_left_percent(), None);
    let final_metrics_line = app
        .turn_metrics_status_line(180)
        .map(|line| line_plain_text(&line))
        .unwrap();
    assert!(
        final_metrics_line.contains("last · 2 rounds · 3 tools · 2 ok · 1 err · 40 tokens · 1.5s")
    );
    assert!(!final_metrics_line.contains("Brewing"));
}

#[tokio::test]
async fn test_completed_without_final_metrics_preserves_last_live_metrics() {
    let mut app = initialized_app_server_app("kimi-k2.5", 1_000).await;

    let turn_usage = token_usage(30, 10, 0, 0);
    let live_metrics = sample_run_metrics(2, 3, 2, 1, turn_usage.clone(), Some(1_250));

    app.handle_stream_event(metrics_updated_event("sess-test", 1, live_metrics.clone()));
    app.handle_stream_event(turn_completed_event("sess-test", 2));

    assert_eq!(app.turn_metrics, Some(live_metrics));
    assert!(!app.turn_metrics_live);
    let final_metrics_line = app
        .turn_metrics_status_line(180)
        .map(|line| line_plain_text(&line))
        .unwrap();
    assert!(final_metrics_line.contains("last · 2 rounds · 3 tools · 2 ok · 1 err"));
}

#[test]
fn test_metrics_line_renders_above_input_without_border() {
    let mut app = create_embedded_app();
    set_test_model_info(&mut app, "kimi-k2.5", 128_000);
    app.current_model = "kimi-k2.5".to_string();
    app.turn_metrics = Some(sample_run_metrics(
        2,
        3,
        2,
        1,
        TokenUsage {
            total_tokens: 4_200,
            ..TokenUsage::default()
        },
        Some(12_300),
    ));
    app.turn_metrics_live = true;
    app.in_flight = true;
    app.active_message = Some("Ask Talos".to_string());
    app.input_buffer = "Ask Talos".to_string();
    app.cursor_index = app.input_buffer.chars().count();

    let buffer = draw_ui_buffer(&mut app, 110, 28);
    let lines = buffer_lines(&buffer);
    let metrics_index = pos(
        &lines,
        "live · 2 rounds · 3 tools · 2 ok · 1 err · 4.2k tokens · 12.3s",
    );
    let brewing_index = pos(&lines, "✻ Brewing...");
    let input_index = pos(&lines, "❯ Ask Talos");
    let status_index = lines
        .iter()
        .position(|line| line.contains("kimi-k2.5") && line.contains("left"))
        .unwrap();

    assert!(brewing_index < metrics_index);
    assert!(!lines[metrics_index].contains("Brewing"));
    assert!(metrics_index < input_index);
    assert!(input_index < status_index);
    let inner_metrics = lines[metrics_index].trim_matches('│');
    assert!(inner_metrics.trim_end().ends_with("12.3s"));
    assert_eq!(buffer[(0, metrics_index as u16)].bg, Color::Reset);
    assert_eq!(buffer[(0, status_index as u16)].bg, Color::Reset);
}

#[test]
fn test_status_block_renders_without_system_header_or_round_footer() {
    let mut app = create_embedded_app();
    app.render_runtime.append_command_input("/status");
    app.render_runtime
        .append_system_notice("┌────┐\n│ Model:            qwen-plus │\n└────┘");

    let rendered = rebuild_texts(&mut app, 100, 20).join("\n");
    assert_eq!(rendered.matches("/status").count(), 1);
    assert!(rendered.contains("Model:"));
    assert!(!rendered.contains("System"));
}

fn buffer_lines(buffer: &ratatui::buffer::Buffer) -> Vec<String> {
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect()
}

#[test]
fn test_synced_long_transcript_stays_out_of_inline_viewport() {
    let mut app = create_embedded_app();
    append_notices(&mut app, 200);
    sync_pending_terminal(&mut app);

    let rendered = draw_ui_lines(&mut app, 100, 30).join("\n");

    assert!(!rendered.contains("notice 000"));
    assert_eq!(app.inline_viewport_height(100, 30), 7);
}

#[test]
fn test_empty_inline_viewport_does_not_paint_full_background() {
    let mut app = create_embedded_app();
    app.current_model = "qwen-test".to_string();
    let buffer = draw_ui_buffer(&mut app, 80, 24);
    let lines = buffer_lines(&buffer);
    let rendered = lines.join("\n");
    assert!(rendered.contains("❯"));
    assert!(!rendered.contains("Talos TUI"));
    assert_eq!(buffer[(79, 0)].bg, Color::Reset);
}

#[test]
fn test_synced_history_without_live_content_keeps_input_below_idle_gap() {
    let mut app = create_embedded_app();
    app.sync_session_header();
    sync_pending_terminal(&mut app);

    let lines = draw_ui_lines(&mut app, 80, 24);
    let input_index = lines
        .iter()
        .position(|line| line.contains("❯"))
        .expect("input prompt should render");
    let input_area = app.input_area.expect("composer should record input area");
    let centered_prompt_row = input_area.y + (input_area.height.saturating_sub(1) / 2);

    assert_eq!(input_index, centered_prompt_row as usize);
}

#[test]
fn test_session_header_remains_top_after_first_round() {
    let mut app = create_embedded_app();
    app.current_model = "qwen-test".to_string();
    app.current_project_root = Some(PathBuf::from("/tmp/talos-workspace"));
    app.sync_session_header();
    append_transcript_answer(&mut app, "你好", "你好！有什么需要帮忙的？");

    app.rebuild_chat_render_state(Rect::new(0, 0, 100, 16));

    let rendered = app
        .visible_chat_window()
        .lines
        .iter()
        .map(line_plain_text)
        .collect::<Vec<_>>();
    assert!(rendered[0].contains("╭──────────────────────────────────────────────────╮"));
    assert!(rendered.iter().any(|line| line.contains("Talos TUI")));
    assert!(rendered.iter().any(|line| line.contains("● 你好")));
    assert!(rendered
        .iter()
        .any(|line| line.contains("你好！有什么需要帮忙的？")));
}

#[test]
fn test_live_round_is_separated_from_synced_history() {
    let mut app = create_embedded_app();
    append_transcript_answer(&mut app, "history user", "history answer");
    sync_pending_terminal(&mut app);
    start_live_text(
        &mut app.render_runtime,
        "item-live",
        crate::render_runtime::render::live::LiveTextKind::FinalAnswer,
        "live answer\n\nSecond paragraph",
    );
    app.in_flight = true;

    let viewport_height = app.inline_viewport_height(60, 30);
    let texts = draw_ui_lines(&mut app, 60, viewport_height);

    assert!(texts[0].trim().is_empty());
    assert!(texts[1].contains("● live answer"));
    assert!(texts[2].trim().is_empty());
    assert!(texts[3].contains("  Second paragraph"));
}

#[test]
fn test_session_header_enters_terminal_projection() {
    let mut app = create_embedded_app();
    app.current_model = "qwen-test".to_string();
    app.current_project_root = Some(PathBuf::from("/tmp/talos-workspace"));

    app.sync_session_header();

    let pending = app.render_runtime.pending_terminal_projection();
    let text = pending
        .iter()
        .flat_map(|block| block.lines.iter())
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("Talos TUI"));
    assert!(text.contains("qwen-test"));
    assert!(text.contains(
        " Tip: Type a message, Ctrl+V an image, or use /help /model /permissions /sessions"
    ));
}

#[test]
fn test_exit_snapshot_renders_transcript_without_interaction_controls() {
    let mut app = create_embedded_app();
    app.current_model = "qwen-test".to_string();
    app.turn_metrics = Some(sample_run_metrics(
        1,
        1,
        1,
        0,
        TokenUsage::default(),
        Some(1000),
    ));
    app.input_buffer = "draft should not render".to_string();
    app.should_exit = true;
    append_transcript_answer(&mut app, "exit user", "exit answer");

    let rendered = draw_ui_lines(&mut app, 80, 12).join("\n");
    assert!(rendered.contains("exit user"));
    assert!(rendered.contains("exit answer"));
    assert!(!rendered.contains("draft should not render"));
    assert!(!rendered.contains("qwen-test"));
    assert!(!rendered.contains("last ·"));
}

#[test]
fn test_rebuild_chat_render_state_renders_round_footer() {
    let mut app = create_embedded_app();
    append_transcript_answer(&mut app, "First", "Second");
    let texts = rebuild_texts(&mut app, 40, 12);
    let footer_text = texts
        .iter()
        .find(|line| line.contains("✻ Brewed"))
        .expect("footer should exist");
    assert!(footer_text.contains("✻ Brewed for a moment"));
}

#[test]
fn test_rebuild_chat_render_state_hides_round_footer_while_turn_is_in_flight() {
    let mut app = create_embedded_app();
    app.in_flight = true;
    app.render_runtime.append_user_input("running user");
    app.render_runtime.append_history([
        plain_block(TranscriptBlockKind::Thinking, "still thinking"),
        plain_block(TranscriptBlockKind::Tool, "● Bash(running)"),
    ]);

    let joined = rebuild_texts(&mut app, 80, 12).join("\n");
    assert!(joined.contains("running user"));
    assert!(joined.contains("Brewing"));
    assert!(!joined.contains("Brewed"));
}

#[test]
fn test_rebuild_chat_render_state_uses_completed_turn_duration_in_footer() {
    let mut app = create_embedded_app();
    append_transcript_answer(&mut app, "Timed", "Done");
    app.turn_metrics = Some(sample_run_metrics(
        1,
        0,
        0,
        0,
        TokenUsage::default(),
        Some(12_300),
    ));

    let joined = rebuild_texts(&mut app, 80, 12).join("\n");
    assert!(joined.contains("✻ Brewed for 12s"));
    assert!(!joined.contains("✻ Brewed for a moment"));
}

#[test]
fn test_completed_footer_is_separated_from_next_round() {
    let mut app = create_embedded_app();
    append_transcript_answer(&mut app, "First", "Second");
    append_transcript_answer(&mut app, "Third", "Fourth");

    let texts = rebuild_texts(&mut app, 80, 20);
    let footer_index = pos(&texts, "✻ Brewed");
    let next_round_index = texts.iter().position(|line| line == "● Third").unwrap();

    assert_eq!(texts[footer_index + 1], "");
    assert_eq!(next_round_index, footer_index + 2);
}

#[test]
fn test_completed_footer_does_not_leave_trailing_blank_line() {
    let mut app = create_embedded_app();
    append_transcript_answer(&mut app, "First", "Second");
    let texts = rebuild_texts(&mut app, 80, 12);
    assert!(texts.last().is_some_and(|line| line.contains("✻ Brewed")));
}

#[test]
fn test_rebuild_chat_render_state_inserts_spacing_between_blocks() {
    let mut app = create_embedded_app();
    append_transcript_answer(&mut app, "Execution summary", "Final answer");
    let texts = rebuild_texts(&mut app, 60, 12);
    assert_eq!(texts[0], "● Execution summary");
    assert_eq!(texts[1], "");
    assert_eq!(texts[2], "● Final answer");
}

#[test]
fn test_command_input_renders_without_message_bullet() {
    let mut app = create_embedded_app();
    app.render_runtime.append_command_input("/quit");
    let texts = rebuild_texts(&mut app, 60, 12);
    assert!(texts.iter().any(|line| line == "/quit"));
    assert!(!texts.iter().any(|line| line == "● /quit"));
}

#[test]
fn test_command_input_separates_model_rounds() {
    let mut app = create_embedded_app();
    append_transcript_answer(&mut app, "First", "Second");
    app.render_runtime.append_command_input("/status");
    append_transcript_answer(&mut app, "Third", "Fourth");

    let texts = rebuild_texts(&mut app, 80, 24);
    let first_footer_index = pos(&texts, "✻ Brewed");
    let command_index = texts.iter().position(|line| line == "/status").unwrap();
    let next_round_index = texts.iter().position(|line| line == "● Third").unwrap();

    assert!(first_footer_index < command_index);
    assert_eq!(texts[first_footer_index + 1], "");
    assert_eq!(command_index, first_footer_index + 2);
    assert!(command_index < next_round_index);
}

#[test]
fn test_rebuild_chat_render_state_cache_invalidates_on_content_change() {
    let mut app = create_embedded_app();
    app.render_runtime.append_system_notice("Before");
    let rect = Rect::new(0, 0, 60, 12);

    app.rebuild_chat_render_state(rect);
    let first_key = app.rendered_chat_cache_key;
    app.render_runtime.append_system_notice("After");
    app.rebuild_chat_render_state(rect);

    assert_ne!(app.rendered_chat_cache_key, first_key);
    assert!(rendered_texts(&app).join("\n").contains("After"));
}

#[test]
fn test_visible_chat_window_is_capped_by_viewport_and_overscan() {
    let mut app = create_embedded_app();
    append_notices(&mut app, 200);
    app.rebuild_chat_render_state(Rect::new(0, 0, 80, 10));
    assert!(app.rendered_chat_lines.len() > 300);

    let window = app.visible_chat_window_with_overscan(120, 10, 2);

    assert_eq!(window.lines.len(), 14);
    assert_eq!(window.local_scroll, 2);
    assert_eq!(
        line_plain_text(&window.lines[0]),
        line_plain_text(&app.rendered_chat_lines[118].display)
    );
    assert_eq!(
        line_plain_text(&window.lines[2]),
        line_plain_text(&app.rendered_chat_lines[120].display)
    );
    assert_eq!(
        line_plain_text(&window.lines[13]),
        line_plain_text(&app.rendered_chat_lines[131].display)
    );
}

#[test]
fn test_rebuild_chat_render_state_uses_transcript_projection() {
    let mut app = create_embedded_app();
    append_transcript_answer(&mut app, "transcript user", "transcript answer");

    let joined = rebuild_texts(&mut app, 60, 12).join("\n");
    assert!(joined.contains("transcript user"));
    assert!(joined.contains("transcript answer"));
    assert!(joined.contains("✻ Brewed for a moment"));
}

#[test]
fn test_final_answer_preserves_newlines_with_message_bullet() {
    let mut app = create_embedded_app();
    app.render_runtime.append_user_input("summarize");
    app.render_runtime.append_history([make_block(
        TranscriptBlockKind::FinalAnswer,
        StyledLine::plain_lines(
            "# Title\r\n\r\nParagraph.\r\n\r\n- first\r\n- second\r\n\r\n```rust\r\nfn main() {\r\n\r\n    run();\r\n}\r\n```",
        ),
    )]);

    let texts = rebuild_texts(&mut app, 80, 20);
    let expected = [
        "● summarize",
        "",
        "● # Title",
        "  ",
        "  Paragraph.",
        "  ",
        "  - first",
        "  - second",
        "  ",
        "  ```rust",
        "  fn main() {",
        "  ",
        "      run();",
        "  }",
        "  ```",
        "",
        "✻ Brewed for a moment",
    ];
    assert_eq!(texts, expected);
}

#[test]
fn test_completed_commentary_preserves_authoritative_kind() {
    let mut app = create_embedded_app();
    app.render_runtime.append_user_input("summarize");
    app.render_runtime.append_history([
        plain_block(
            TranscriptBlockKind::Commentary,
            "I will inspect the workspace.",
        ),
        make_block(
            TranscriptBlockKind::Commentary,
            StyledLine::plain_lines("# Summary\n\n- first\n- second"),
        ),
    ]);

    let texts = rebuild_texts(&mut app, 80, 20);
    assert!(app.render_runtime.store().blocks()[1..]
        .iter()
        .all(|block| block.kind == TranscriptBlockKind::Commentary));
    assert!(texts
        .iter()
        .any(|line| line == "● I will inspect the workspace."));
    assert!(texts
        .windows(4)
        .any(|lines| lines == ["● # Summary", "  ", "  - first", "  - second"]));
}

#[test]
fn test_completed_round_preserves_thinking_before_final_answer() {
    let mut app = create_embedded_app();
    app.render_runtime.append_user_input("analyze");
    app.render_runtime.append_history([
        plain_block(TranscriptBlockKind::Thinking, "reasoning preview"),
        plain_block(TranscriptBlockKind::FinalAnswer, "final response"),
    ]);

    let texts = rebuild_texts(&mut app, 80, 20);
    let thinking_index = pos(&texts, "Thinking: reasoning preview");
    let answer_index = texts
        .iter()
        .position(|line| line == "● final response")
        .unwrap();

    assert!(thinking_index < answer_index);
}

#[test]
fn test_terminal_synced_transcript_is_not_duplicated_in_tui_viewport() {
    let mut app = create_embedded_app();
    append_transcript_answer(&mut app, "synced user", "synced answer");
    sync_pending_terminal(&mut app);
    append_transcript_answer(&mut app, "visible user", "visible answer");

    let non_empty_lines = rebuild_texts(&mut app, 60, 12)
        .into_iter()
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    assert_eq!(
        non_empty_lines,
        vec![
            "● visible user".to_string(),
            "● visible answer".to_string(),
            "✻ Brewed for a moment".to_string(),
        ]
    );
}

#[test]
fn test_rebuild_chat_render_state_uses_status_projection() {
    let mut app = create_embedded_app();
    app.render_runtime.append_system_notice("transcript status");
    assert!(rebuild_texts(&mut app, 60, 12)
        .join("\n")
        .contains("transcript status"));
}

#[test]
fn test_rebuild_chat_render_state_uses_live_tail_when_available() {
    let mut app = create_embedded_app();
    app.render_runtime.append_user_input("transcript user");
    start_live_text(
        &mut app.render_runtime,
        "item-live",
        crate::render_runtime::render::live::LiveTextKind::FinalAnswer,
        "live answer",
    );
    app.in_flight = true;

    let joined = rebuild_texts(&mut app, 60, 12).join("\n");
    assert!(joined.contains("transcript user"));
    assert!(joined.contains("live answer"));
    assert!(joined.contains("Brewing"));
    assert!(!joined.contains("Brewed"));
}

#[test]
fn test_live_activity_line_is_separated_from_live_tail() {
    let mut app = create_embedded_app();
    start_live_text(
        &mut app.render_runtime,
        "item-live",
        crate::render_runtime::render::live::LiveTextKind::FinalAnswer,
        "live answer",
    );
    app.in_flight = true;

    let texts = rebuild_texts(&mut app, 60, 12);
    let live_index = texts
        .iter()
        .position(|line| line == "● live answer")
        .unwrap();
    let brewing_index = pos(&texts, "Brewing");

    assert_eq!(texts[live_index + 1], "");
    assert_eq!(brewing_index, live_index + 2);
}

#[test]
fn test_live_model_feedback_preserves_kind_specific_rendering() {
    let mut app = create_embedded_app();
    start_live_text(
        &mut app.render_runtime,
        "thinking-live",
        crate::render_runtime::render::live::LiveTextKind::Thinking,
        "inspect files",
    );
    start_live_text(
        &mut app.render_runtime,
        "commentary-live",
        crate::render_runtime::render::live::LiveTextKind::Commentary,
        "Reading project",
    );
    app.in_flight = true;

    let texts = rebuild_texts(&mut app, 80, 12);
    let joined = texts.join("\n");
    assert!(joined.contains("∴ Thinking: inspect files (ctrl+o to expand)"));
    assert!(joined.contains("● Reading project"));
    assert!(joined.contains("Brewing"));
    assert!(!joined.contains("Brewed"));
    let thinking_index = pos(&texts, "Thinking: inspect files");
    let commentary_index = texts
        .iter()
        .position(|line| line == "● Reading project")
        .unwrap();
    assert_eq!(texts[thinking_index + 1], "");
    assert_eq!(commentary_index, thinking_index + 2);
}

#[test]
fn test_rebuild_chat_render_state_uses_active_tool_snapshot_when_available() {
    let mut app = create_embedded_app();
    app.render_runtime.append_user_input("transcript user");
    start_live_tool(
        &mut app.render_runtime,
        "tool-1",
        "call-1",
        "Read",
        r#"{"file_path":"/tmp/demo.rs"}"#,
    );
    append_live_tool_progress(&mut app.render_runtime, "tool-1", "Read 12 lines");
    app.in_flight = true;

    let joined = rebuild_texts(&mut app, 60, 12).join("\n");
    assert!(joined.contains("transcript user"));
    assert!(joined.contains("✻ Read(/tmp/demo.rs)"));
    assert!(joined.contains("  ⎿ Read 12 lines"));
    assert!(joined.contains("Brewing"));
    assert!(!joined.contains("Brewed"));
}

#[test]
fn test_completed_tool_rendering_is_collapsed_by_default() {
    let mut app = create_embedded_app();
    app.render_runtime.append_user_input("find prompts");
    app.render_runtime.append_history([
        make_block(
            TranscriptBlockKind::Tool,
            vec![
                StyledLine::plain("● Glob(**/*.rs) completed"),
                StyledLine::plain("  ⎿ Found 28 matches"),
                StyledLine::plain(
                    "    common/prompt/src/assembler.rs:1 common/prompt/src/assembler.rs",
                ),
                StyledLine::plain(
                    "    common/prompt/src/bootstrap.rs:1 common/prompt/src/bootstrap.rs",
                ),
            ],
        ),
        plain_block(TranscriptBlockKind::FinalAnswer, "done"),
    ]);

    let joined = rebuild_texts(&mut app, 100, 16).join("\n");
    assert!(joined.contains("● Glob(**/*.rs) completed"));
    assert!(joined.contains("⎿ Found 28 matches (ctrl+o to expand)"));
    assert!(!joined.contains("common/prompt/src/assembler.rs"));
    assert!(!joined.contains("common/prompt/src/bootstrap.rs"));
}

#[test]
fn test_completed_diff_tool_rendering_is_expanded_by_default() {
    let mut app = create_embedded_app();
    app.render_runtime.append_user_input("edit file");
    app.render_runtime.append_history([
        crate::render_runtime::render::tool_projection::tool_completed_block(
            "Edit",
            "call-edit",
            r#"{"file_path":"/tmp/demo.rs"}"#,
            false,
            &[talos_sdk::TalosContentItem::Diff {
                files: vec![talos_types::talos::TalosToolFileDiff {
                    path: "/tmp/demo.rs".to_string(),
                    old_path: None,
                    hunks: vec![talos_types::talos::TalosToolDiffHunk {
                        old_start: Some(1),
                        old_lines: Some(2),
                        new_start: Some(1),
                        new_lines: Some(2),
                        lines: vec![
                            talos_types::talos::TalosToolDiffLine::Context {
                                text: "fn main() {".to_string(),
                            },
                            talos_types::talos::TalosToolDiffLine::Removed {
                                text: "    old();".to_string(),
                            },
                            talos_types::talos::TalosToolDiffLine::Added {
                                text: "    new();".to_string(),
                            },
                        ],
                    }],
                    truncated: false,
                }],
            }],
        ),
        plain_block(TranscriptBlockKind::FinalAnswer, "done"),
    ]);

    let joined = rebuild_texts(&mut app, 100, 20).join("\n");
    assert!(joined.contains("● Edited 1 files (+1 -1)"));
    assert!(joined.contains("/tmp/demo.rs (+1 -1)"));
    assert!(joined.contains("@@ -1,2 +1,2 @@"));
    assert!(joined.contains("-    old();"));
    assert!(joined.contains("+    new();"));
    assert!(!joined.contains("ctrl+o to expand"));
}

#[test]
fn test_rebuild_chat_render_state_skips_footer_for_non_user_blocks() {
    let mut app = create_embedded_app();
    app.render_runtime
        .append_system_notice("Talos TUI (v0.1.5)");
    app.rebuild_chat_render_state(Rect::new(0, 0, 40, 12));
}

#[tokio::test]
async fn test_multiple_questions_keep_server_queue_order() {
    let mut app = initialized_app().await;
    for q in ["q1", "q2", "q3", "q4"] {
        assert!(app.send_user_message(q.to_string()).await.unwrap());
    }
    let queued_text = app
        .message_queue
        .messages
        .iter()
        .map(crate::message_queue::queued_message_text)
        .collect::<Vec<_>>();
    assert_eq!(queued_text, ["q2", "q3", "q4"]);
}

#[tokio::test]
async fn test_send_is_non_blocking_when_stream_connect_is_slow() {
    let (mut app, _state) = mock_app_init_with(|s| s.connect_delay_ms = 500).await;

    let started = Instant::now();
    assert!(app.send_user_message("slow-1".to_string()).await.unwrap());
    assert!(started.elapsed() < Duration::from_millis(150));
    assert!(app.in_flight && app.pending_stream_connect.is_some());

    assert!(app.send_user_message("slow-2".to_string()).await.unwrap());
    assert_eq!(app.message_queue.messages.len(), 1);
}

#[tokio::test]
async fn test_send_is_non_blocking_for_first_draft_turn() {
    let mut app = create_app_server_app();

    let started = Instant::now();
    assert!(app
        .send_user_message("slow-create".to_string())
        .await
        .unwrap());
    assert!(started.elapsed() < Duration::from_millis(150));
    assert_eq!(app.message_queue.messages.len(), 0);
    assert!(app.pending_stream_connect.is_some());
    assert!(interactive_transcript_text(&app).contains("slow-create"));
}

#[tokio::test]
async fn test_failed_active_turn_does_not_drop_queued_message() {
    let (mut app, state) = mock_app_init_with(|s| s.stream_failures_remaining = 2).await;

    assert!(app.send_user_message("drop-me".to_string()).await.unwrap());
    assert!(app.send_user_message("next-one".to_string()).await.unwrap());

    tick_until(&mut app, 120, |app| !app.in_flight).await;

    let state = state.lock().unwrap();
    assert_eq!(state.sent_requests.len(), 2);
    assert!(state.sent_requests[0].client_request_id.is_some());
    assert_eq!(state.sent_requests[0], state.sent_requests[1]);
    assert_eq!(app.message_queue.messages.len(), 1);
    assert_eq!(
        crate::message_queue::queued_message_text(&app.message_queue.messages[0]),
        "next-one"
    );
}

#[tokio::test]
async fn test_quit_enters_shutting_down_state_before_shutdown_finishes() {
    let (mut app, _state) = mock_app_init_with(|s| s.shutdown_delay_ms = 500).await;

    let should_quit = submit_quit(&mut app).await;

    assert!(!should_quit);
    assert!(app.shutdown_in_progress);
    assert!(app.pending_shutdown_update.is_some());
    assert_eq!(app.connection_status, "shutting down");
    assert!(app
        .input_status_line(120)
        .to_string()
        .contains("shutting down"));
    assert!(has_block_with_line(
        &app,
        TranscriptBlockKind::CommandInput,
        "/quit"
    ));
    assert!(!has_block_with_line(
        &app,
        TranscriptBlockKind::UserInput,
        "/quit"
    ));
}

#[tokio::test]
async fn test_quit_exits_after_shutdown_completes() {
    let (mut app, state) = mock_app_init_with(|_| {}).await;

    let should_quit = submit_quit(&mut app).await;
    assert!(!should_quit);

    tick_until(&mut app, 20, |app| app.should_exit).await;

    assert!(app.should_exit && !app.shutdown_in_progress && app.client_shutdown_completed);
    assert_eq!(state.lock().unwrap().shutdown_calls, 1);
    assert!(app
        .right_panel_events
        .iter()
        .any(|line| line.contains("shutdown completed")));
}

#[tokio::test]
async fn quit_closes_the_idle_session_before_shutdown_even_when_close_fails() {
    for fail in [false, true] {
        let (mut app, state) = mock_app_init_with(|s| {
            s.close_error = fail.then(|| talos_error::TalosError::internal("close failed"));
        })
        .await;
        app.session_id = Some("idle".into());
        assert!(!submit_quit(&mut app).await);
        tick_until(&mut app, 20, |app| app.should_exit).await;
        assert!(app.should_exit && app.client_shutdown_completed);
        let state = state.lock().unwrap();
        assert_eq!(state.closed_sessions, ["idle"]);
        assert_eq!(state.shutdown_calls, 1);
        assert_eq!(
            app.right_panel_events
                .iter()
                .any(|line| line.contains("session close failed")),
            fail
        );
    }
}

#[tokio::test]
async fn test_quit_reports_shutdown_failure_without_exiting() {
    let (mut app, state) =
        mock_app_init_with(|s| s.shutdown_error = Some(talos_error::TalosError::internal("boom")))
            .await;

    let should_quit = submit_quit(&mut app).await;
    assert!(!should_quit);

    tick_until(&mut app, 20, |app| !app.shutdown_in_progress).await;

    assert!(!app.should_exit && !app.client_shutdown_completed);
    assert_eq!(state.lock().unwrap().shutdown_calls, 1);
    assert!(app
        .right_panel_events
        .iter()
        .any(|line| line.contains("shutdown failed")));
}

#[tokio::test]
async fn test_slow_quit_reports_progress_before_force_exit_deadline() {
    let (mut app, _state) = mock_app_init_with(|s| s.shutdown_delay_ms = 70_000).await;
    let _ = submit_quit(&mut app).await;

    app.shutdown_started_at =
        Some(Instant::now() - SHUTDOWN_SLOW_NOTICE - Duration::from_millis(1));
    app.on_tick().await;

    assert!(
        app.shutdown_in_progress && app.shutdown_slow_notice_reported && !app.can_force_shutdown()
    );
    assert!(app
        .status_hint
        .as_ref()
        .is_some_and(|(msg, _)| msg.contains("Shutdown is still in progress")));
    assert!(!app
        .right_panel_events
        .iter()
        .any(|line| line.contains("timed out")));

    assert!(!submit_quit(&mut app).await && !app.should_exit);

    app.shutdown_started_at =
        Some(Instant::now() - SHUTDOWN_FORCE_TIMEOUT - Duration::from_millis(1));
    assert!(!submit_quit(&mut app).await && app.should_exit && app.force_exit_without_shutdown);
    assert!(app
        .right_panel_events
        .iter()
        .any(|line| line.contains("shutdown force exit")));
}
