use super::*;

async fn start_batch(
    service: &TalosService,
    actor: &Actor,
    gate: &GateTool,
    mode: UserPermissionMode,
) -> AgentTurnRef {
    let started = service
        .start_turn(
            actor,
            SessionSource::http(),
            StartTurnRequest {
                provider_kind: Some(AgentProviderKind::Kernel),
                git_placement: None,
                node_id: None,
                session_id: "session-1".to_string(),
                input: AgentUserInput {
                    content: vec![
                        AgentUserContent::Text {
                            text: "Keep the note private.".to_string(),
                        },
                        AgentUserContent::File {
                            file_id: "original".into(),
                        },
                    ],
                },
                model_selection: None,
                user_permission_mode: Some(mode),
                project_id: None,
                current_directory: None,
                client_request_id: None,
            },
            None,
        )
        .await
        .unwrap();

    if tokio::time::timeout(Duration::from_secs(3), gate.started.notified())
        .await
        .is_err()
    {
        let events = recover_agent_events(service, actor, "session-1").await;
        panic!("gate tool must execute; events={events:#?}");
    }
    AgentTurnRef::new("session-1", &started.turn_id)
}

async fn live_approval_service(
    root: &Path,
    marker: &Path,
) -> (TalosService, Arc<ScriptedResumeLlm>, Arc<GateTool>) {
    let llm = Arc::new(ScriptedResumeLlm {
        batch: [
            (GATE_TOOL, "{}".into()),
            (
                "Bash",
                serde_json::json!({"command": format!("printf x >> '{}'", marker.display())})
                    .to_string(),
            ),
            (GATE_TOOL, "{}".into()),
        ],
        requests: Mutex::new(Vec::new()),
        calls: AtomicU64::new(0),
    });
    let gate = Arc::new(GateTool::default());
    let mut params =
        provider_params_with_llm(root, llm.clone(), Arc::new(FileKernelSessionArtifactStore));
    params.attachment_reader = Arc::new(TestFileReader(AtomicBool::new(true)));
    let registry = ToolRegistry::new_with_sandbox(talos_tools_sandbox::test_sandbox());
    talos_tools::register_core_local_tools(&registry);
    talos_tools::register_subagent_tools(&registry);
    registry.register(Arc::new(talos_tools::tools::session::SessionTool));
    registry.register(gate.clone());
    params.tool_registry = Arc::new(registry);
    params.kernel_config.tool_parallelism = 3;
    let journal = Arc::new(
        SqliteExecutionStore::open(&root.join("execution.sqlite"))
            .await
            .unwrap(),
    );
    params.session_history_reader =
        Arc::new(talos_service::turns::ExecutionHistory(journal.clone()));
    let storage = talos_store::in_memory_storage_with_max_connections(5)
        .await
        .unwrap();
    let service = service_with_journal(
        root,
        KernelAgentProvider::new(params).unwrap(),
        storage,
        journal,
    )
    .await;
    (service, llm, gate)
}

#[tokio::test]
async fn side_chat_observes_a_live_tool_without_answering_its_approval() {
    use talos_types::SessionSideChatRequest;

    let workspace = tempfile::tempdir().unwrap();
    let marker = test_config(workspace.path())
        .resolve_workspace("default", "user-1")
        .unwrap()
        .root
        .join("hidden-argument");
    let (service, llm, gate) = live_approval_service(workspace.path(), &marker).await;
    let actor = Actor::regular("user-1");
    let parent = start_batch(&service, &actor, &gate, UserPermissionMode::AskForApproval).await;
    let action = wait_for_action(&service, &actor, &parent, "call-1", true).await;
    // Give both sessions the same batch, including identical tool call IDs.
    llm.calls.store(0, Ordering::SeqCst);
    let request = SessionSideChatRequest {
        session_id: parent.session_id.clone(),
        side_id: None,
        model_selection: None,
        client_request_id: "observe".into(),
        user_permission_mode: None,
        input: talos_types::AgentUserInput {
            content: vec![
                talos_types::AgentUserContent::Text {
                    text: "What is the current step?".into(),
                },
                AgentUserContent::File {
                    file_id: "side-file".into(),
                },
            ],
        },
    };
    let turn = service.session_side_chat(&actor, request).await.unwrap();
    wait_for_action(&service, &actor, &turn, "call-1", true).await;
    assert_eq!(
        wait_for_action(&service, &actor, &parent, "call-1", true).await,
        action
    );
    {
        let requests = llm.requests.lock().unwrap();
        let parent_req = &requests[0];
        assert!(parent_req
            .tools
            .iter()
            .flatten()
            .any(|tool| tool.name == "spawn_agent"));
        let parent_send = parent_req
            .tools
            .iter()
            .flatten()
            .find(|tool| tool.name == "send_message")
            .unwrap();
        let parent_schema =
            serde_json::to_string(parent_send.parameters.as_ref().unwrap()).unwrap();
        assert!(parent_schema.contains("directChild") && parent_schema.contains("descendant"));

        let side = &requests[1];
        for name in ["Read", "Bash", "Edit", "Write", "send_message"] {
            assert!(side.tools.iter().flatten().any(|tool| tool.name == name));
        }
        for denied in [
            "spawn_agent",
            "followup_task",
            "list_agents",
            "interrupt_agent",
            "wait_agent",
            "automation",
            "session",
        ] {
            assert!(
                !side.tools.iter().flatten().any(|tool| tool.name == denied),
                "Side must not expose `{denied}`"
            );
        }
        let side_send = side
            .tools
            .iter()
            .flatten()
            .find(|tool| tool.name == "send_message")
            .unwrap();
        assert_eq!(
            side_send.description,
            talos_tools::SIDE_SEND_MESSAGE_DESCRIPTION
        );
        let side_params = side_send.parameters.as_ref().unwrap();
        let side_schema = serde_json::to_string(side_params).unwrap();
        assert!(side_schema.contains("\"parent\""));
        assert!(!side_schema.contains("directChild") && !side_schema.contains("descendant"));
        assert_eq!(side_params["additionalProperties"], false);
        assert_eq!(side_params["properties"]["message"]["minLength"], 1);
        assert_eq!(side_params["properties"]["message"]["maxLength"], 32768);
        let required = side_params["required"].as_array().unwrap();
        assert!(required.iter().any(|field| field == "target"));
        assert!(required.iter().any(|field| field == "message"));
        assert!(side
            .messages
            .iter()
            .any(|m| m.content.contains("Only the current Side user")));
        assert!(!side
            .messages
            .iter()
            .any(|m| m.content.contains("requested_tools:")));
        let input = side.messages.last().unwrap();
        assert_eq!(input.content, "What is the current step?");
        assert!(side
            .messages
            .iter()
            .any(|m| m.content.contains("Keep the note private.")));
        assert!(!side
            .messages
            .iter()
            .any(|m| m.content.contains("hidden-argument")));
        assert!(!input.content.contains("hidden-argument"));
        assert_eq!(input.attachments.as_ref().unwrap().len(), 1);
    }
    gate.release.notify_waiters();
    let side_action = wait_for_action(&service, &actor, &turn, "call-1", false).await;
    assert!(!marker.exists());
    service
        .submit_turn_input(
            &actor,
            SubmitTurnInputRequest {
                identity: turn.clone(),
                input: SubmitTurnInput::UserActionResponse {
                    action_id: side_action,
                    response: UserActionResponse::SandboxApproval(
                        talos_types::SandboxApprovalDecision::AllowOnce,
                    ),
                },
                client_request_id: None,
            },
        )
        .await
        .unwrap();
    gate.release.notify_one();
    wait_for_handoff(&service, &actor, &turn.session_id, &turn.turn_id).await;
    let events = recover_agent_events(&service, &actor, &turn.session_id).await;
    for block in completed_messages(&events).flat_map(|message| &message.blocks) {
        if let AgentMessageBlockContent::ToolResult(result) = &block.content {
            assert!(
                !result.is_error,
                "{} failed: {:?}",
                result.tool_name, result.content
            );
        }
    }
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "x");
    assert_eq!(
        wait_for_action(&service, &actor, &parent, "call-1", false).await,
        action
    );
    assert!(!serde_json::to_string(&events)
        .unwrap()
        .contains("Keep the note private."));
    service
        .cancel_active_turn(&actor, &parent.session_id, &parent.turn_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn cancelling_live_approval_stops_the_reader_and_discards_the_queued_tool() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let marker = root.join("approval");
    let (service, llm, gate) = live_approval_service(root, &marker).await;
    let actor = Actor::regular("user-1");
    let identity = start_batch(&service, &actor, &gate, UserPermissionMode::AskForApproval).await;
    let action_id = wait_for_action(&service, &actor, &identity, "call-1", true).await;
    let cancel = UserActionResponse::SandboxApproval(talos_types::SandboxApprovalDecision::Cancel);
    service
        .submit_turn_input(
            &actor,
            SubmitTurnInputRequest {
                identity: identity.clone(),
                input: SubmitTurnInput::UserActionResponse {
                    action_id: action_id.clone(),
                    response: cancel.clone(),
                },
                client_request_id: None,
            },
        )
        .await
        .unwrap();
    wait_for_handoff(&service, &actor, "session-1", &identity.turn_id).await;
    let events = recover_agent_events(&service, &actor, "session-1").await;
    assert!(gate.cancelled.load(Ordering::SeqCst));
    assert_eq!(gate.calls.load(Ordering::SeqCst), 1);
    assert_eq!(llm.calls.load(Ordering::SeqCst), 1);
    assert!(!marker.exists());
    assert!(!events
        .iter()
        .any(|event| matches!(event.payload, AgentEventPayload::WaitingForInput(_))));
    let replies: Vec<_> = completed_messages(&events)
        .filter_map(|message| message.user_action_response())
        .collect();
    assert_eq!(replies, [(action_id.as_str(), &cancel)]);
    let mut closed = Vec::new();
    for block in completed_messages(&events).flat_map(|message| &message.blocks) {
        match &block.content {
            AgentMessageBlockContent::ToolCall(call) if call.call_id != "call-0" => {
                assert_eq!(
                    block.status,
                    talos_agent_api::AgentMessageBlockStatus::Cancelled
                );
                closed.push(call.call_id.as_str());
            }
            AgentMessageBlockContent::ToolResult(result) => assert_eq!(result.call_id, "call-0"),
            _ => {}
        }
    }
    assert_eq!(closed, ["call-1", "call-2"]);
    let mut terminal = events
        .iter()
        .map(|event| &event.payload)
        .filter(|payload| payload.is_terminal());
    assert!(
        matches!(terminal.next(), Some(AgentEventPayload::TurnFailed(failure)) if failure.error.code == ErrorCode::Cancelled)
    );
    assert!(terminal.next().is_none());
}

#[tokio::test]
async fn persisted_input_reaches_model_after_both_questions() {
    exercise_resume(true, false, false).await;
}

#[tokio::test]
async fn reopened_host_keeps_the_initial_request_and_deferred_pdf_across_both_questions() {
    exercise_resume(true, true, false).await;
}

#[tokio::test]
async fn missing_attachment_fails_only_after_the_original_batch() {
    exercise_resume(false, false, false).await;
}

#[tokio::test]
async fn live_question_and_form_resolve_in_order_while_a_parallel_tool_is_running() {
    exercise_resume(true, false, true).await;
}

#[tokio::test]
async fn live_form_keeps_its_identity_through_drain_and_restart() {
    exercise_resume(true, true, true).await;
}

async fn exercise_resume(attachment_available: bool, reopen: bool, live: bool) {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let store = Arc::new(FileKernelSessionArtifactStore);
    let reader = Arc::new(TestFileReader(AtomicBool::new(true)));
    let question_args = serde_json::to_string(&QuestionParams {
        header: "Review".into(),
        question: "Should I review the note?".into(),
        options: [
            ("review", "Review", "Read the note"),
            ("skip", "Skip", "Leave the note unread"),
        ]
        .into_iter()
        .map(|(id, label, description)| QuestionOption {
            id: id.into(),
            label: label.into(),
            description: description.into(),
        })
        .collect(),
    })
    .unwrap();
    let last = if live {
        (
            "AskUserForm",
            serde_json::json!({
                "title": "Review notes",
                "fields": [{"name":"note","label":"Note","kind":{"type":"text"}}]
            })
            .to_string(),
        )
    } else {
        (QUESTION_TOOL, question_args.clone())
    };
    let llm = Arc::new(ScriptedResumeLlm {
        batch: [
            (GATE_TOOL, "{}".into()),
            (QUESTION_TOOL, question_args),
            last,
        ],
        requests: Mutex::new(Vec::new()),
        calls: AtomicU64::new(0),
    });
    let gate = Arc::new(GateTool::default());

    let storage = talos_store::in_memory_storage_with_max_connections(5)
        .await
        .unwrap();
    let open = || {
        let mut params = provider_params_with_llm(root, llm.clone(), store.clone());
        params.attachment_reader = reader.clone();
        let registry = ToolRegistry::new();
        registry.register(gate.clone());
        registry.register(Arc::new(AskUserQuestionTool));
        registry.register(Arc::new(talos_tools::AskUserFormTool));
        params.tool_registry = Arc::new(registry);
        let provider = KernelAgentProvider::new(params).unwrap();

        open_service(root, provider, storage.clone())
    };
    let mut service = open().await;
    let actor = Actor::regular("user-1");
    let identity = start_batch(&service, &actor, &gate, UserPermissionMode::FullAccess).await;
    let turn_id = identity.turn_id.clone();
    let mut steers = vec![vec![
        AgentUserContent::Text {
            text: FOLLOW_UP.into(),
        },
        AgentUserContent::File {
            file_id: "file-1".into(),
        },
    ]];
    if live {
        steers.push(vec![AgentUserContent::Text {
            text: "Keep the summary short.".into(),
        }]);
    }
    for content in steers {
        service
            .submit_turn_input(
                &actor,
                SubmitTurnInputRequest {
                    identity: identity.clone(),
                    input: SubmitTurnInput::Message {
                        input: AgentUserInput { content },
                    },
                    client_request_id: None,
                },
            )
            .await
            .unwrap();
    }
    if !live {
        gate.release.notify_one();
    }

    let action_1 = wait_for_action(&service, &actor, &identity, "call-1", live).await;
    reader.0.store(false, Ordering::Relaxed);
    let initial = llm.requests.lock().unwrap().pop().unwrap();
    if reopen && !live {
        drop(service);
        service = open().await;
    }

    let first_reply = SubmitTurnInputRequest {
        identity: identity.clone(),
        input: SubmitTurnInput::UserActionResponse {
            action_id: action_1,
            response: UserActionResponse::Question(QuestionAnswer::SelectedOption {
                option_id: "review".into(),
            }),
        },
        client_request_id: None,
    };
    let accepted = service
        .submit_turn_input(&actor, first_reply.clone())
        .await
        .unwrap();

    let action_2 = wait_for_action(&service, &actor, &identity, "call-2", live).await;
    assert!(llm.requests.lock().unwrap().is_empty());

    if live && !reopen {
        // The request has no client ID. Retry after the generated timestamp changes.
        tokio::time::sleep(Duration::from_secs(1)).await;
        let replay = service
            .submit_turn_input(&actor, first_reply)
            .await
            .unwrap();
        assert_eq!(accepted.message_id, replay.message_id);
    }
    if reopen && live {
        gate.release.notify_one();
        let durable = wait_for_action(&service, &actor, &identity, "call-2", false).await;
        assert_eq!(durable, action_2);
    }
    if reopen {
        drop(service);
        service = open().await;
    }
    reader.0.store(attachment_available, Ordering::Relaxed);
    service
        .submit_turn_input(
            &actor,
            SubmitTurnInputRequest {
                identity,
                input: SubmitTurnInput::UserActionResponse {
                    action_id: action_2,
                    response: if live {
                        UserActionResponse::Form(talos_types::UserFormResponse::Submitted {
                            values: [(
                                "note".to_owned(),
                                talos_types::UserFormValue::Text("review".to_owned()),
                            )]
                            .into(),
                        })
                    } else {
                        UserActionResponse::Question(QuestionAnswer::SelectedOption {
                            option_id: "review".into(),
                        })
                    },
                },
                client_request_id: None,
            },
        )
        .await
        .unwrap();

    if live && !reopen {
        gate.release.notify_one();
    }
    wait_for_handoff(&service, &actor, "session-1", &turn_id).await;
    let events = recover_agent_events(&service, &actor, "session-1").await;
    let mut resolved_calls: Vec<_> = completed_messages(&events)
        .flat_map(|message| &message.blocks)
        .filter_map(|block| match &block.content {
            AgentMessageBlockContent::ToolResult(result) => Some(result.call_id.as_str()),
            _ => None,
        })
        .collect();
    if live {
        assert_eq!(resolved_calls.first(), Some(&"call-1"));
        resolved_calls.sort_unstable();
    }
    assert_eq!(resolved_calls, ["call-0", "call-1", "call-2"]);

    let requests = llm.requests.lock().unwrap();
    if !attachment_available {
        let failed = events
            .iter()
            .find_map(|event| match &event.payload {
                AgentEventPayload::TurnFailed(failed) => Some(failed.error.code),
                _ => None,
            })
            .expect("missing deferred attachment must fail the resumed turn");
        assert_eq!(
            failed,
            TalosError::new(ErrorCode::ResourceNotFound, "")
                .to_api_error()
                .code
        );
        assert!(requests.is_empty());
        return;
    }

    let [request] = requests.as_slice() else {
        panic!("expected one resumed model request")
    };
    let messages = &request.messages;
    assert_eq!(messages[..initial.messages.len()], initial.messages);
    assert_eq!(request.tools, initial.tools);
    let original = messages
        .iter()
        .find(|m| m.content == "Keep the note private.")
        .unwrap();
    let pdf = &original.attachments.as_ref().unwrap()[0];
    assert_eq!(pdf.file_id.as_deref(), Some("original"));
    assert_eq!(pdf.bytes.as_ref(), b"%PDF");
    let exchange = &messages[initial.messages.len()..];
    let calls = exchange[0].tool_calls.as_ref().unwrap();
    assert_eq!(
        calls
            .iter()
            .map(|call| call.id.as_str())
            .collect::<Vec<_>>(),
        resolved_calls
    );
    assert_eq!(
        exchange
            .iter()
            .filter_map(|m| m.tool_call_id.as_deref())
            .collect::<Vec<_>>(),
        resolved_calls
    );
    let last_result = messages
        .iter()
        .position(|message| message.tool_call_id.as_deref() == Some("call-2"))
        .unwrap();
    assert_eq!(
        messages[last_result - 1].tool_call_id.as_deref(),
        Some("call-1")
    );
    assert_eq!(
        (
            messages[last_result + 1].role,
            messages[last_result + 1].content.as_str()
        ),
        (Role::User, FOLLOW_UP)
    );
    assert_eq!(
        messages
            .iter()
            .filter(|message| message.content == FOLLOW_UP)
            .count(),
        1
    );
    if live {
        assert_eq!(messages[last_result + 2].content, "Keep the summary short.");
    }
    let [attachment] = messages[last_result + 1].attachments.as_deref().unwrap() else {
        panic!("expected one resolved PDF");
    };
    assert_eq!(attachment.file_id.as_deref(), Some("file-1"));
    assert_eq!(attachment.bytes.as_ref(), b"%PDF");
}
