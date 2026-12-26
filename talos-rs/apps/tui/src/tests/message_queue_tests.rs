use super::*;

fn text_input(text: &str) -> AgentUserInput {
    AgentUserInput {
        content: vec![AgentUserContent::Text {
            text: text.to_string(),
        }],
    }
}

fn app_with_client() -> (TuiApp, Arc<MockGatewayClient>) {
    let client = Arc::new(MockGatewayClient::new());
    let gateway_client: Arc<dyn GatewayClient> = client.clone();
    (TuiApp::new_with_gateway_client(gateway_client), client)
}

async fn connected_app() -> (TuiApp, Arc<MockGatewayClient>) {
    let (mut app, client) = app_with_client();
    app.initialize_session().await;
    app.session_id = Some("sess-test".to_string());
    app.ensure_session_subscription().await;
    (app, client)
}

#[tokio::test]
async fn session_held_during_queue_read_does_not_disable_the_next_turn() {
    let (mut app, client) = app_with_client();
    app.initialize_session().await;
    app.session_id = Some("sess-test".into());
    client.state.lock().unwrap().next_queue_list_error = Some(talos_error::TalosError::new(
        talos_error::ErrorCode::SessionHeld,
        "Session held",
    ));
    app.ensure_session_subscription().await;
    assert!(app.session_subscription.is_none());
    assert!(app.message_queue_retry_at.is_some());

    app.message_queue_retry_at = Some(std::time::Instant::now());
    app.ensure_session_subscription().await;
    assert!(app.session_subscription.is_some());
    assert!(app.send_user_message("next".into()).await.unwrap());
    assert!(app.in_flight);
}

#[tokio::test]
async fn native_slash_input_sends_one_literal_turn_even_for_completion_prefixes() {
    for text in [
        "/xxx",
        "/review  a   b",
        "/compact",
        "/compact now",
        "/sta",
        "/jump",
        "/kill",
    ] {
        let (mut app, client) = connected_app().await;
        app.native_session = true;
        for c in text.chars() {
            press(&mut app, KeyCode::Char(c)).await;
        }
        press(&mut app, KeyCode::Enter).await;
        let _stream = app
            .pending_stream_connect
            .take()
            .expect(text)
            .recv()
            .await
            .unwrap()
            .unwrap();
        let state = client.state.lock().unwrap();
        assert_eq!(state.sent_requests.len(), 1);
        assert_eq!(state.sent_requests[0].input, text_input(text));
    }
}

#[tokio::test]
async fn slash_completion_keeps_arrow_navigation_and_only_maps_jk_outside_native_sessions() {
    for native in [false, true] {
        let mut app = initialized_app().await;
        app.native_session = native;
        press(&mut app, KeyCode::Char('/')).await;
        assert!(app.show_command_autocomplete);
        press(&mut app, KeyCode::Down).await;
        assert_eq!(app.command_autocomplete_selected, 1);
        press(&mut app, KeyCode::Up).await;
        assert_eq!(app.command_autocomplete_selected, 0);
        if native {
            for c in "jobs".chars() {
                press(&mut app, KeyCode::Char(c)).await;
            }
            assert_eq!(app.input_buffer, "/jobs");
            assert!(app.is_command_input());
        } else {
            press(&mut app, KeyCode::Char('j')).await;
            assert_eq!(app.command_autocomplete_selected, 1);
            press(&mut app, KeyCode::Char('k')).await;
            assert_eq!(app.command_autocomplete_selected, 0);
            assert_eq!(app.input_buffer, "/");
        }
    }
}

#[tokio::test]
async fn native_reservations_include_aliases_but_not_compact() {
    let mut app = initialized_app().await;
    for native in [false, true] {
        app.native_session = native;
        app.update_command_suggestions();
        assert_eq!(
            app.command_suggestions
                .iter()
                .any(|cmd| cmd.name == "compact"),
            !native
        );
        for text in ["/s", "/modes", "/help", "/status", "/jobs list", "/quit"] {
            app.input_buffer = text.into();
            assert!(app.is_command_input(), "{text}");
        }
        for text in ["/compact", "/unknown args", "/status-more"] {
            app.input_buffer = text.into();
            assert_eq!(app.is_command_input(), !native, "{text}");
        }
    }
}

#[tokio::test]
async fn queue_uses_server_capacity_and_preserves_fifo() {
    let mut app = initialized_app().await;

    assert!(app.send_user_message("m1".to_string()).await.unwrap());
    for index in 2..=11 {
        assert!(app.send_user_message(format!("m{index}")).await.unwrap());
    }
    assert!(!app.send_user_message("m12".to_string()).await.unwrap());

    assert_eq!(app.message_queue.messages.len(), 10);
    assert!(app.in_flight);
    let queued_text = app
        .message_queue
        .messages
        .iter()
        .map(crate::message_queue::queued_message_text)
        .collect::<Vec<_>>();
    assert_eq!(
        queued_text,
        (2..=11)
            .map(|index| format!("m{index}"))
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn queue_selection_updates_reorders_and_deletes_server_messages() {
    let (mut app, _) = connected_app().await;
    app.in_flight = true;
    app.active_message = Some("active turn".to_string());
    assert!(
        app.enqueue_message("first".to_string(), Vec::new(), vec!["file-1".to_string()])
            .await
    );
    assert!(
        app.enqueue_message("second".to_string(), Vec::new(), Vec::new())
            .await
    );

    press_with(&mut app, KeyCode::Char('q'), KeyModifiers::CONTROL).await;
    press_with(&mut app, KeyCode::Down, KeyModifiers::CONTROL).await;
    press(&mut app, KeyCode::Char('e')).await;
    app.input_buffer = "updated".to_string();
    app.cursor_index = app.input_buffer.chars().count();
    press(&mut app, KeyCode::Enter).await;

    assert_eq!(
        app.message_queue.messages,
        vec![
            QueuedMessage {
                source: talos_sdk::QueuedMessageSource::User,
                id: "q2".to_string(),
                input: text_input("second"),
            },
            QueuedMessage {
                source: talos_sdk::QueuedMessageSource::User,
                id: "q1".to_string(),
                input: AgentUserInput {
                    content: vec![
                        AgentUserContent::Text {
                            text: "updated".to_string(),
                        },
                        AgentUserContent::File {
                            file_id: "file-1".to_string(),
                        },
                    ]
                },
            },
        ]
    );

    press_with(&mut app, KeyCode::Char('q'), KeyModifiers::CONTROL).await;
    press(&mut app, KeyCode::Delete).await;
    assert_eq!(
        app.message_queue.messages,
        vec![QueuedMessage {
            source: talos_sdk::QueuedMessageSource::User,
            id: "q1".to_string(),
            input: AgentUserInput {
                content: vec![
                    AgentUserContent::Text {
                        text: "updated".to_string(),
                    },
                    AgentUserContent::File {
                        file_id: "file-1".to_string(),
                    },
                ]
            },
        }]
    );
}

#[tokio::test]
async fn native_session_keeps_messages_queued_without_dynamic_input_support() {
    let (mut app, client) = connected_app().await;
    let mut session = client.get_session("sess-test").await.unwrap();
    session.bound_agent_id = Some("reviewer".into());
    session.model_selection.agent_options = Some(Default::default());
    app.load_session_history(session);
    app.in_flight = true;
    client.state.lock().unwrap().active_turn_id = Some("turn-active".into());
    assert!(
        app.enqueue_message("later".into(), Vec::new(), Vec::new())
            .await
    );
    app.select_message_queue();
    app.start_or_steer_selected_queued_message().await;
    assert_eq!(app.message_queue.messages.len(), 1);
    assert!(client
        .state
        .lock()
        .unwrap()
        .submitted_turn_inputs
        .is_empty());
}

#[tokio::test]
async fn steer_rejects_skill_and_interrupt_keeps_the_queue() {
    let (mut app, client) = connected_app().await;
    app.in_flight = true;
    client.state.lock().unwrap().active_turn_id = Some("turn-active".to_string());
    assert!(
        app.enqueue_message("steer me".to_string(), Vec::new(), Vec::new())
            .await
    );
    assert!(
        app.enqueue_message(
            "skill later".to_string(),
            vec![SkillSuggestion {
                name: "review".to_string(),
                description: "Review changes".to_string(),
                short_description: None,
                root: PathBuf::from("/skills/review"),
                path: PathBuf::from("/skills/review/SKILL.md"),
                scope: talos_sdk::SkillScope::External,
                source_plugin: None,
                source_install: None,
                metadata: None,
            }],
            Vec::new(),
        )
        .await
    );

    app.select_message_queue();
    app.start_or_steer_selected_queued_message().await;
    app.select_message_queue();
    app.start_or_steer_selected_queued_message().await;
    app.selected_queue_message = None;
    app.cancel_active_turn();
    tokio::task::yield_now().await;
    app.poll_interrupt().await;

    assert_eq!(
        app.message_queue.messages,
        vec![QueuedMessage {
            source: talos_sdk::QueuedMessageSource::User,
            id: "q2".to_string(),
            input: AgentUserInput {
                content: vec![
                    AgentUserContent::Text {
                        text: "skill later".to_string(),
                    },
                    AgentUserContent::SkillSelection {
                        name: "review".to_string(),
                        path: "/skills/review/SKILL.md".to_string(),
                    },
                ]
            },
        }]
    );
}

#[tokio::test]
async fn start_removes_only_the_selected_server_message() {
    let (mut app, client) = connected_app().await;
    assert!(
        app.enqueue_message("first".to_string(), Vec::new(), Vec::new())
            .await
    );
    assert!(
        app.enqueue_message("second".to_string(), Vec::new(), Vec::new())
            .await
    );
    client.state.lock().unwrap().reconnect_events = vec![turn_started_event("msg-queued", 1)];

    app.select_message_queue();
    app.move_message_queue_selection(1);
    app.start_or_steer_selected_queued_message().await;

    assert_eq!(
        app.message_queue.messages,
        vec![QueuedMessage {
            source: talos_sdk::QueuedMessageSource::User,
            id: "q1".to_string(),
            input: text_input("first"),
        }]
    );
    assert!(app.in_flight);
}

#[tokio::test]
async fn changed_refreshes_and_disconnect_clears_the_projection() {
    let (mut app, client) = connected_app().await;
    client
        .add_queued_message(talos_sdk::MessageQueueAddRequest {
            session_id: "sess-test".to_string(),
            input: text_input("from web"),
        })
        .await
        .unwrap();

    app.poll_session_events().await;
    assert_eq!(app.message_queue.revision, 1);
    assert_eq!(app.message_queue.messages.len(), 1);

    client
        .state
        .lock()
        .unwrap()
        .message_queue_subscribers
        .clear();
    app.poll_session_events().await;
    assert_eq!(
        app.message_queue,
        MessageQueue {
            revision: 0,
            max_messages: 0,
            messages: Vec::new(),
        }
    );
}

#[tokio::test]
async fn auto_dispatched_queue_change_connects_the_new_turn_stream() {
    let (mut app, client) = connected_app().await;
    assert!(
        app.enqueue_message("first".to_string(), Vec::new(), Vec::new())
            .await
    );
    assert!(
        app.enqueue_message("second".to_string(), Vec::new(), Vec::new())
            .await
    );
    app.in_flight = true;
    app.finish_active_stream("stream completed", false, false);
    {
        let mut state = client.state.lock().unwrap();
        state.active_turn_id = Some("turn-auto".to_string());
        state.reconnect_events = vec![turn_started_event("msg-auto", 1)];
    }
    client
        .delete_queued_message(talos_sdk::MessageQueueDeleteRequest {
            session_id: "sess-test".to_string(),
            message_id: "q1".to_string(),
        })
        .await
        .unwrap();

    app.poll_session_events().await;

    assert_eq!(
        (
            app.in_flight,
            app.message_queue.messages,
            client
                .state
                .lock()
                .unwrap()
                .reconnect_since_event_ids
                .clone(),
        ),
        (
            true,
            vec![QueuedMessage {
                source: talos_sdk::QueuedMessageSource::User,
                id: "q2".to_string(),
                input: text_input("second"),
            }],
            vec![None],
        )
    );
}

#[tokio::test]
async fn idle_view_displays_a_peer_turn_that_already_finished() {
    let (mut app, client) = connected_app().await;
    {
        let mut state = client.state.lock().unwrap();
        state.session_history_turns = completed_history_response(
            vec![completed_text_message(
                "reply",
                AgentMessageRole::Agent,
                "answer from peer",
            )],
            None,
        )
        .data;
        state.next_history_error = Some(talos_error::TalosError::internal("retry later"));
        state.session_history_turns[0].completed_event_seq = 13;
        state.message_queue_subscribers[0]
            .try_send(crate::client::SessionEvent::TurnChanged {
                terminal: true,
                event_seq: 12,
                event_id: "ev_12".into(),
            })
            .unwrap();
    }

    app.session_event_cursor = Some("ev_5".into());
    app.poll_session_events().await;
    app.poll_session_events().await;
    assert_eq!(app.session_event_cursor.as_deref(), Some("ev_5"));
    assert!(app.message_queue_retry_at.is_some());
    app.message_queue_retry_at = Some(std::time::Instant::now());
    app.poll_session_events().await;
    app.session_subscription = None;
    app.ensure_session_subscription().await;
    assert_eq!(
        client.state.lock().unwrap().subscription_cursor.as_deref(),
        Some("ev_13")
    );
    assert!(app
        .render_runtime
        .store()
        .pending_terminal_projection()
        .iter()
        .flat_map(|block| &block.lines)
        .any(|line| line.plain_text().contains("answer from peer")));
}

#[tokio::test]
async fn reconnect_renders_completed_peer_before_observing_next_turn() {
    let (mut app, client) = connected_app().await;
    {
        let mut state = client.state.lock().unwrap();
        state.session_history_turns = completed_history_response(
            vec![completed_text_message(
                "reply",
                AgentMessageRole::Agent,
                "previous answer",
            )],
            None,
        )
        .data;
        state.session_history_turns[0].completed_event_seq = 13;
        state.active_turn_id = Some("turn-test".into());
        state.reconnect_events = vec![turn_started_event("sess-test", 1)];
        for (event_seq, terminal) in [(13, true), (14, false)] {
            state.message_queue_subscribers[0]
                .try_send(crate::client::SessionEvent::TurnChanged {
                    event_seq,
                    terminal,
                    event_id: format!("ev_{event_seq}"),
                })
                .unwrap();
        }
    }
    app.poll_session_events().await;
    assert_eq!(app.active_stream_turn_id.as_deref(), Some("turn-test"));
    assert_eq!(app.session_event_cursor.as_deref(), Some("ev_13"));
    assert!(interactive_transcript_text(&app).contains("previous answer"));
}

#[tokio::test]
async fn expired_session_cursor_reloads_history_before_subscribing() {
    let (mut app, client) = connected_app().await;
    app.session_subscription = None;
    app.session_event_cursor = Some("ev_5".into());
    {
        let mut state = client.state.lock().unwrap();
        state.next_subscription_error = Some(talos_error::TalosError::new(
            talos_error::ErrorCode::EventCursorExpired,
            "old generation",
        ));
        state.session_history_turns = completed_history_response(
            vec![completed_text_message(
                "reply",
                AgentMessageRole::Agent,
                "new generation",
            )],
            None,
        )
        .data;
    }
    app.ensure_session_subscription().await;
    assert!(app.session_event_cursor.is_none());
    assert!(app.message_queue_retry_at.is_some());
    app.message_queue_retry_at = Some(std::time::Instant::now());
    app.ensure_session_subscription().await;
    assert_eq!(
        client.state.lock().unwrap().subscription_cursor.as_deref(),
        Some("ev_9")
    );
    assert!(app.session_subscription.is_some());
    assert!(interactive_transcript_text(&app).contains("new generation"));
}

#[tokio::test]
async fn fast_queue_turn_reconciles_history_after_the_previous_stream_finishes() {
    let (mut app, client) = connected_app().await;
    assert!(
        app.enqueue_message("first".to_string(), Vec::new(), Vec::new())
            .await
    );
    assert!(
        app.enqueue_message("second".to_string(), Vec::new(), Vec::new())
            .await
    );
    app.in_flight = true;
    client.state.lock().unwrap().session_history_turns = completed_history_response(
        vec![completed_text_message(
            "message-agent",
            AgentMessageRole::Agent,
            "fast queued answer",
        )],
        None,
    )
    .data;
    client
        .delete_queued_message(talos_sdk::MessageQueueDeleteRequest {
            session_id: "sess-test".to_string(),
            message_id: "q1".to_string(),
        })
        .await
        .unwrap();

    app.poll_session_events().await;
    assert!(app.message_queue_turn_reconcile_pending);

    app.finish_active_stream("stream completed", false, false);
    app.poll_session_events().await;

    let transcript = app
        .render_runtime
        .store()
        .pending_terminal_projection()
        .into_iter()
        .flat_map(|block| block.lines)
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!app.message_queue_turn_reconcile_pending);
    assert!(!app.in_flight);
    assert!(transcript.contains("fast queued answer"));
}

fn app_with_rendered_queue(input: AgentUserInput) -> TuiApp {
    let mut app = create_embedded_app();
    app.message_queue = MessageQueue {
        revision: 2,
        max_messages: 10,
        messages: vec![QueuedMessage {
            source: talos_sdk::QueuedMessageSource::User,
            id: "q1".to_string(),
            input,
        }],
    };
    app
}

#[test]
fn waiting_messages_default_state_has_no_action_hint() {
    let app = app_with_rendered_queue(text_input("Review the current patch"));

    assert_eq!(
        app.queue_panel_lines(4)
            .iter()
            .map(line_plain_text)
            .collect::<Vec<_>>(),
        vec![
            "Waiting messages 1/10".to_string(),
            "  1. Review the current patch".to_string(),
        ]
    );
}

#[test]
fn waiting_messages_active_selection_shows_steer_keys() {
    let mut app = app_with_rendered_queue(text_input("Review the current patch"));
    app.in_flight = true;
    app.selected_queue_message = Some(0);

    assert_eq!(
        app.queue_panel_lines(4)
            .iter()
            .map(line_plain_text)
            .collect::<Vec<_>>(),
        vec![
            "Waiting messages 1/10".to_string(),
            "❯ 1. Review the current patch".to_string(),
            "Enter Steer  e Edit  d Delete  Ctrl+Up/Down Move  Esc Close".to_string(),
        ]
    );
}

#[test]
fn waiting_messages_idle_selection_shows_start_keys() {
    let mut app = app_with_rendered_queue(text_input("Continue from the queue"));
    app.selected_queue_message = Some(0);

    assert_eq!(
        app.queue_panel_lines(4)
            .iter()
            .map(line_plain_text)
            .collect::<Vec<_>>(),
        vec![
            "Waiting messages 1/10".to_string(),
            "❯ 1. Continue from the queue".to_string(),
            "Enter Start  e Edit  d Delete  Ctrl+Up/Down Move  Esc Close".to_string(),
        ]
    );
}

#[test]
fn waiting_messages_skill_selection_omits_steer_key() {
    let mut app = app_with_rendered_queue(AgentUserInput {
        content: vec![
            AgentUserContent::Text {
                text: "Run the review skill".to_string(),
            },
            AgentUserContent::SkillSelection {
                name: "review".to_string(),
                path: "/skills/review/SKILL.md".to_string(),
            },
        ],
    });
    app.in_flight = true;
    app.selected_queue_message = Some(0);

    assert_eq!(
        app.queue_panel_lines(4)
            .iter()
            .map(line_plain_text)
            .collect::<Vec<_>>(),
        vec![
            "Waiting messages 1/10".to_string(),
            "❯ 1. Run the review skill".to_string(),
            "e Edit  d Delete  Ctrl+Up/Down Move  Esc Close".to_string(),
        ]
    );
}
