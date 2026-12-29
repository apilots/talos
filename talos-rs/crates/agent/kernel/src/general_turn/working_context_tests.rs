use super::*;

fn prepared_with_budget(effective_prompt_budget: usize) -> PreparedGeneralTurn {
    PreparedGeneralTurn {
        registration: None,
        trajectory: None,
        browser_uploads: Vec::new(),
        session_id: "s1".to_string(),
        user_id: "u1".to_string(),
        invocation_id: "turn-1".to_string(),
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: None,
        workspace_id: "default".to_string(),
        project_root: None,
        selected_model: "test-model".to_string(),
        max_output_tokens: None,
        reasoning_effort: None,
        speed: Default::default(),
        attachment_tokens: 0,
        image_input_enabled: false,
        messages: vec![ChatMessage::user("current task")],
        maintenance_usage: TokenUsage::default(),
        tool_selection_request: talos_tools::ToolSelectionRequest::default(),
        prompt_diagnostics: PromptDiagnostics {
            mode: talos_prompt::PromptMode::Full,
            included_sections: Vec::new(),
            dropped_sections: Vec::new(),
            bootstrap_files: Vec::new(),
            total_estimated_tokens: 0,
            static_estimated_tokens: 0,
            dynamic_estimated_tokens: 0,
            window_usage: talos_prompt::PromptWindowUsage {
                window_resolved: true,
                effective_prompt_budget,
                within_effective_budget: true,
                ..Default::default()
            },
            session_history_compaction: None,
        },
        prompt_warning_state: None,
        stream_tx: None,
        inputs: None,
        run_tasks: crate::test_run_tasks(),
    }
}

fn tea_preference(body: String) -> talos_types::MemoryInfo {
    talos_types::MemoryInfo {
        memory_id: "mem-1".to_string(),
        title: "Tea preference".to_string(),
        body,
        kind: talos_types::MemoryKind::Preference,
        importance: talos_types::MemoryImportance::High,
        occurred_at: 1,
        source: talos_types::MemorySourceInfo {
            project_id: None,
            expires_at: None,
            date: "2026-07-20".to_string(),
            session_id: None,
            from_seq: None,
            until_seq: None,
        },
    }
}

fn trim_with_one_protected_exchange(
    prepared: &PreparedGeneralTurn,
    state: &mut GeneralTurnLoopState,
    mut config: AgentKernelConfig,
) -> TalosResult<working_context::WorkingContextTrimReport> {
    config.compaction.tool_output_keep_last = 1;
    let pre_tokens = working_context::estimate_working_context_tokens(prepared, state, &config);
    working_context::trim_working_context_to_budget(prepared, state, pre_tokens, &config, 0)
}

#[test]
fn test_working_context_trim_preserves_recent_complete_tool_exchange() {
    let mut prepared = prepared_with_budget(80);
    prepared.attachment_tokens = 11;
    let mut state = GeneralTurnLoopState::new(Box::default());
    let body = "The user prefers tea. ".repeat(80);
    let memory = tea_preference(body);
    let batch =
        super::tool_batch::collect_general_turn_tool_batch(vec![crate::ToolExecutionOutput {
            action_id: None,
            metrics: None,
            call_id: "call-old".to_string(),
            tool_name: "MemoryGet".to_string(),
            arguments: serde_json::json!({"memory_id": "mem-1"}),
            outcome: ToolDispatchOutcome::executed(
                ToolOutputPayload::success_json(
                    &MemoryGetResponse {
                        memory: memory.clone(),
                    },
                    "serialize test memory",
                )
                .expect("memory payload"),
            ),
            is_error: false,
        }])
        .expect("collect retrieved memory batch");
    state.context.entries = vec![
        ChatMessage::assistant("old assistant text ".repeat(80)),
        ChatMessage::assistant_with_tool_calls(
            "old call",
            vec![FunctionCall::new(
                "call-old",
                "MemoryGet",
                serde_json::json!({}),
            )],
        ),
        batch.tool_messages[0].clone(),
        ChatMessage::assistant_with_tool_calls(
            "fresh call",
            vec![FunctionCall::new(
                "call-fresh",
                "Read",
                serde_json::json!({}),
            )],
        ),
        ChatMessage::tool("call-fresh", "Read", "fresh output"),
    ]
    .into_iter()
    .map(Entry::from)
    .collect();

    let config = AgentKernelConfig::default();
    state
        .context
        .entries
        .push(Entry::live(crate::ActiveTurnInput {
            input: crate::UserInput::default(),
            message: ChatMessage::user("live"),
            attachment_tokens: 17,
            browser_uploads: vec![],
        }));
    let attachment_tokens = prepared.attachment_tokens + 17;
    let mut original_prompt = prepared.messages.clone();
    original_prompt.extend(state.context.messages().cloned());

    let report = trim_with_one_protected_exchange(&prepared, &mut state, config.clone())
        .expect("working context should trim");

    let mut trimmed_prompt = prepared.messages.clone();
    trimmed_prompt.extend(state.context.messages().cloned());
    trimmed_prompt.push(
        talos_prompt::render_retrieved_memories(
            std::slice::from_ref(&memory),
            config.compaction.retrieved_memories_keep,
            config.compaction.retrieved_memory_max_chars,
        )
        .expect("transferred memory should be part of the prompt"),
    );
    assert_eq!(
        report.pre_tokens,
        attachment_tokens + working_context::estimate_messages_tokens(&original_prompt),
    );
    assert_eq!(
        report.post_tokens,
        attachment_tokens + working_context::estimate_messages_tokens(&trimmed_prompt),
    );
    assert_eq!(report.trimmed_messages, 3);
    assert!(state.context.messages().any(|message| {
        message.tool_call_id.as_deref() == Some("call-fresh")
            || message
                .tool_calls
                .as_ref()
                .is_some_and(|calls| calls.iter().any(|call| call.id == "call-fresh"))
    }));
    assert!(!state.context.messages().any(|message| {
        message.tool_call_id.as_deref() == Some("call-old")
            || message
                .tool_calls
                .as_ref()
                .is_some_and(|calls| calls.iter().any(|call| call.id == "call-old"))
    }));
    assert_eq!(state.context.retrieved_memories, vec![memory]);
}

#[tokio::test]
async fn working_context_stops_at_budget_before_evicting_another_group() {
    let config = AgentKernelConfig::default();
    let mut prepared = prepared_with_budget(0);
    let mut state = GeneralTurnLoopState::new(Box::default());
    state.context.entries = vec![
        ChatMessage::assistant("old"),
        ChatMessage::assistant("keep this earlier response").with_input_origin(RUNTIME_ORIGIN),
        ChatMessage::user("live input"),
    ]
    .into_iter()
    .map(Entry::from)
    .collect();
    state.context.retrieved_memories =
        vec![tea_preference("The user prefers tea over coffee.".into())];
    let mut expected_prompt = prepared.messages.clone();
    expected_prompt.extend(state.context.messages().skip(1).cloned());
    expected_prompt.extend(talos_prompt::render_retrieved_memories(
        &state.context.retrieved_memories,
        config.compaction.retrieved_memories_keep,
        config.compaction.retrieved_memory_max_chars,
    ));
    prepared
        .prompt_diagnostics
        .window_usage
        .effective_prompt_budget = working_context::estimate_messages_tokens(&expected_prompt);

    working_context::enforce_working_context_budget(&prepared, &mut state, &config, None, None)
        .await
        .expect("dropping only the oldest group should fit exactly");
    assert_eq!(
        state
            .context
            .messages()
            .map(|message| message.content.as_str())
            .collect::<Vec<_>>(),
        ["keep this earlier response", "live input"],
    );

    // One token less must not silently detach steering from the previous answer.
    prepared
        .prompt_diagnostics
        .window_usage
        .effective_prompt_budget -= 1;
    let error =
        working_context::enforce_working_context_budget(&prepared, &mut state, &config, None, None)
            .await
            .unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::ContextWindowExceeded));
    assert_eq!(state.context.messages().count(), 2);
}

#[test]
fn test_working_context_trim_skips_failed_memory_get_result() {
    let prepared = prepared_with_budget(16);
    let mut state = GeneralTurnLoopState::new(Box::default());
    let batch =
        super::tool_batch::collect_general_turn_tool_batch(vec![crate::ToolExecutionOutput {
            action_id: None,
            metrics: None,
            call_id: "call-memory".to_string(),
            tool_name: "MemoryGet".to_string(),
            arguments: serde_json::json!({"memory_id": "missing"}),
            outcome: ToolDispatchOutcome::executed(ToolOutputPayload::failure_structured(
                "memory was not found ".repeat(20),
                None,
            )),
            is_error: true,
        }])
        .expect("collect failed memory batch");
    state.context.entries = vec![
        ChatMessage::assistant_with_tool_calls(
            "memory call",
            vec![FunctionCall::new(
                "call-memory",
                "MemoryGet",
                serde_json::json!({}),
            )],
        ),
        batch.tool_messages[0].clone(),
        ChatMessage::assistant_with_tool_calls(
            "fresh call",
            vec![FunctionCall::new(
                "call-fresh",
                "Read",
                serde_json::json!({}),
            )],
        ),
        ChatMessage::tool("call-fresh", "Read", "fresh output"),
    ]
    .into_iter()
    .map(Entry::from)
    .collect();

    let report =
        trim_with_one_protected_exchange(&prepared, &mut state, AgentKernelConfig::default())
            .expect("failed MemoryGet should be removable");

    assert!(report.trimmed_messages > 0);
    assert!(state.context.retrieved_memories.is_empty());
}

#[test]
fn test_working_context_trim_fails_when_latest_group_is_too_large() {
    let prepared = prepared_with_budget(16);
    let mut state = GeneralTurnLoopState::new(Box::default());
    state.context.entries = vec![ChatMessage::assistant("x".repeat(4_000))]
        .into_iter()
        .map(Entry::from)
        .collect();

    let report =
        trim_with_one_protected_exchange(&prepared, &mut state, AgentKernelConfig::default())
            .expect("working context should report the exhausted budget");

    assert!(report.post_tokens > 16);
    assert_eq!(state.context.messages().count(), 1);
}

#[tokio::test]
async fn working_context_rejects_over_budget_live_input_without_discarding_it() {
    let prepared = prepared_with_budget(80);
    let mut state = GeneralTurnLoopState::new(Box::default());
    state.context.entries = vec![
        ChatMessage::assistant("earlier output ".repeat(300)),
        ChatMessage::assistant_with_tool_calls(
            "",
            vec![FunctionCall::new("pending", "Read", serde_json::json!({}))],
        ),
        ChatMessage::tool("pending", "Read", "resolved"),
        ChatMessage::user("x".repeat(80)),
        ChatMessage::user("y".repeat(120)),
    ]
    .into_iter()
    .map(Entry::from)
    .collect();

    let error = working_context::enforce_working_context_budget(
        &prepared,
        &mut state,
        &AgentKernelConfig::default(),
        None,
        None,
    )
    .await
    .expect_err("the original tool exchange and latest inputs do not fit together");

    assert!(error.is_code(talos_error::ErrorCode::ContextWindowExceeded));
    assert_eq!(
        state
            .context
            .messages()
            .nth(1)
            .unwrap()
            .tool_call_id
            .as_deref(),
        Some("pending")
    );
    assert_eq!(
        state.context.messages().nth(2).unwrap().content,
        "x".repeat(80)
    );
    assert_eq!(
        state.context.messages().nth(3).unwrap().content,
        "y".repeat(120)
    );
}

#[test]
fn test_working_context_budget_includes_untrimmed_attachment_tokens() {
    let mut prepared = prepared_with_budget(16);
    prepared.attachment_tokens = 16;
    let mut state = GeneralTurnLoopState::new(Box::default());

    let report =
        trim_with_one_protected_exchange(&prepared, &mut state, AgentKernelConfig::default())
            .expect("attachment budget should be reported without trimming the current input");

    assert!(report.post_tokens > 16);
    assert_eq!(state.context.messages().count(), 0);
}

#[test]
fn test_working_context_trim_rejects_invalid_memory_get_result() {
    let prepared = prepared_with_budget(16);
    let mut state = GeneralTurnLoopState::new(Box::default());
    state.context.entries = vec![
        ChatMessage::assistant_with_tool_calls(
            "memory call",
            vec![FunctionCall::new(
                "call-memory",
                "MemoryGet",
                serde_json::json!({}),
            )],
        ),
        ChatMessage::tool("call-memory", "MemoryGet", "invalid result"),
        ChatMessage::assistant_with_tool_calls(
            "fresh call",
            vec![FunctionCall::new(
                "call-fresh",
                "Read",
                serde_json::json!({}),
            )],
        ),
        ChatMessage::tool("call-fresh", "Read", "fresh output"),
    ]
    .into_iter()
    .map(Entry::from)
    .collect();

    let error =
        trim_with_one_protected_exchange(&prepared, &mut state, AgentKernelConfig::default())
            .expect_err("invalid MemoryGet result should fail context rebuild");

    assert!(error.is_internal());
}

#[tokio::test]
async fn resumed_screenshots_share_request_limits_with_user_attachments() {
    use talos_llm_provider::{Attachment, AttachmentKind};
    struct Images(std::sync::Mutex<Vec<String>>, usize);
    impl talos_tools::ToolImageStore for Images {
        fn save<'a>(
            &'a self,
            _: &'a str,
            _: Vec<Attachment>,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = TalosResult<Vec<talos_types::FileInfo>>>
                    + Send
                    + 'a,
            >,
        > {
            unreachable!("resume only reads persisted images")
        }
        fn read<'a>(
            &'a self,
            user: &'a str,
            ids: &'a [String],
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = TalosResult<Vec<Attachment>>> + Send + 'a>,
        > {
            Box::pin(async move {
                assert_eq!(user, "u1");
                self.0.lock().unwrap().extend_from_slice(ids);
                Ok(ids
                    .iter()
                    .map(|id| {
                        Attachment::new(
                            AttachmentKind::Image,
                            id,
                            "image/png",
                            vec![1; self.1].into(),
                        )
                    })
                    .collect())
            })
        }
    }
    #[derive(Debug)]
    struct ImageSteer(Attachment);
    #[async_trait::async_trait]
    impl crate::TurnInputs for ImageSteer {
        async fn pending(&self) -> TalosResult<Vec<(String, crate::UserInput)>> {
            Ok(vec![(
                "steer".into(),
                crate::UserInput {
                    text: "reference".into(),
                    file_ids: vec!["user.png".into()],
                    ..Default::default()
                },
            )])
        }
        async fn take(
            &self,
            _: crate::InputBoundary,
        ) -> TalosResult<(Vec<crate::UserInput>, bool)> {
            Ok((vec![], false))
        }
        async fn prepare(&self, input: crate::UserInput) -> TalosResult<crate::ActiveTurnInput> {
            let mut active = super::tests::test_active_input(input);
            active.message = ChatMessage::user_with_attachments("reference", vec![self.0.clone()])?;
            active.attachment_tokens = talos_llm_provider::MAX_ATTACHMENT_TOKENS;
            Ok(active)
        }
        async fn dispatch(
            &self,
            ids: &[String],
            _: Option<&tokio::sync::mpsc::Sender<crate::AgentKernelEvent>>,
        ) -> TalosResult<bool> {
            assert_eq!(ids, ["steer"]);
            Ok(true)
        }
    }
    for (steer, image_bytes, expected) in [
        (
            false,
            2 * 1024 * 1024,
            vec!["file-2", "file-3", "file-4", "file-5"],
        ),
        (false, 6 * 1024 * 1024, vec!["file-4", "file-5"]),
        (
            true,
            2 * 1024 * 1024,
            vec!["file-2", "file-3", "file-4", "file-5"],
        ),
        (true, 6 * 1024 * 1024, vec!["file-4", "file-5"]),
    ] {
        let mut prepared = prepared_with_budget(55_000);
        prepared.image_input_enabled = true;
        let image = Attachment::new(
            AttachmentKind::Image,
            "user.png",
            "image/png",
            vec![1; 3 * 1024 * 1024].into(),
        );
        if steer {
            prepared.inputs = Some(Arc::new(ImageSteer(image)));
        } else {
            prepared.attachment_tokens = talos_llm_provider::MAX_ATTACHMENT_TOKENS;
            prepared.messages =
                vec![ChatMessage::user_with_attachments("reference", vec![image]).unwrap()];
        }
        let original: Vec<_> = (0..6)
            .map(|index| {
                let mut message = ChatMessage::tool(
                    format!("call-{index}"),
                    "screenshot",
                    "screenshot file reference",
                );
                message.image_file_ids = vec![format!("file-{index}")];
                message
            })
            .collect();
        let resumed: Vec<ChatMessage> =
            serde_json::from_value(serde_json::to_value(original).unwrap()).unwrap();
        let images = Arc::new(Images(Default::default(), image_bytes));
        let registry = talos_tools::ToolRegistry::new();
        registry.set_image_store(images.clone());
        struct Provider(Vec<&'static str>);
        #[async_trait::async_trait]
        impl LlmProvider for Provider {
            fn name(&self) -> &str {
                "attachment-validation"
            }
            fn default_model(&self) -> String {
                "test-model".into()
            }
            async fn chat(
                &self,
                request: ChatRequest,
            ) -> TalosResult<talos_llm_provider::ChatResponse> {
                self.validate_request_attachments(&request)?;
                let selected: Vec<_> = request
                    .messages
                    .iter()
                    .flat_map(|message| &message.image_file_ids)
                    .map(String::as_str)
                    .collect();
                assert_eq!(selected, self.0);
                assert_eq!(
                    request
                        .messages
                        .iter()
                        .flat_map(|message| message.attachments.iter().flatten())
                        .count(),
                    1 + self.0.len()
                );
                assert!(request
                    .messages
                    .iter()
                    .any(|message| message.content.contains("omitted")));
                Ok(talos_llm_provider::ChatResponse {
                    content: "Latest screenshots received".into(),
                    reasoning: Default::default(),
                    model: request.model,
                    usage: Default::default(),
                    finish_reason: Some("stop".into()),
                    tool_calls: None,
                })
            }
            async fn stream(&self, _: ChatRequest) -> TalosResult<talos_llm_provider::ChatStream> {
                unreachable!()
            }
            fn validate_attachments(
                &self,
                _: &str,
                images: &[Attachment],
            ) -> TalosResult<talos_llm_provider::AttachmentUsage> {
                talos_llm_provider::validate_inline_attachments(images, |image| {
                    image.media_type == "image/png"
                })
            }
        }
        let call = FunctionCall::new("resume", "echo", serde_json::json!({}));
        registry.register_external_dynamic_tool(talos_tools::RegisteredToolSpec::new(
            talos_llm_provider::ToolDefinition::new("echo", "External confirmation", None),
            talos_tools::ToolSource::Dynamic,
            talos_tools::ToolPayloadKind::Function,
            talos_tools::ToolParallelism::ParallelSafe,
            false,
            talos_tools::default_governance_for_source(talos_tools::ToolSource::Dynamic),
        ));
        let calls = (0..6)
            .map(|i| FunctionCall::new(format!("call-{i}"), "screenshot", serde_json::json!({})))
            .chain([call.clone()])
            .collect();
        let mut context = Box::<TurnContext>::default();
        context
            .entries
            .push(ChatMessage::assistant_with_tool_calls("", calls).into());
        context.entries.extend(resumed.into_iter().map(Entry::from));
        super::attachments::bind_wait_images(&prepared, &mut context.entries, &registry, false)
            .await
            .unwrap();
        assert_eq!(images.0.lock().unwrap().len(), 6);
        images.0.lock().unwrap().clear();
        let context = serde_json::from_slice(&serde_json::to_vec(&context).unwrap()).unwrap();
        let resume = AgentKernelUserActionContinuation {
            pending: Box::new(PendingUserActionRequest {
                action_id: "action".into(),
                call_id: call.id,
                tool_name: call.name,
                arguments: serde_json::json!({}),
                params: None,
                sandbox_request_fingerprint: None,
                deferred_tool_calls: vec![],
                deferred_inputs: vec![],
            }),
            response: talos_types::UserActionResponse::DynamicToolResult(
                talos_types::DynamicToolResult {
                    output: "continue".into(),
                    success: true,
                },
            ),
        };
        let result = execute_general_turn_loop_with_resume(
            prepared,
            Arc::new(Provider(expected)),
            Arc::new(registry),
            &AgentKernelConfig::default(),
            context,
            Some(resume),
        )
        .await
        .unwrap();
        assert_eq!(result.output_text, "Latest screenshots received");
        assert_eq!(
            *images.0.lock().unwrap(),
            [
                "file-0", "file-1", "file-2", "file-3", "file-4", "file-5", "file-5", "file-4",
                "file-3", "file-2"
            ]
        );
    }
}

#[tokio::test]
async fn trimmed_upload_groups_survive_a_wait_in_admission_order() {
    use talos_llm_provider::{Attachment, AttachmentKind};
    fn files(ids: &[String]) -> Vec<crate::ResolvedAttachment> {
        ids.iter()
            .map(|id| crate::ResolvedAttachment {
                file_id: id.clone(),
                filename: format!("{id}.pdf"),
                media_type: "application/pdf".into(),
                size_bytes: 4,
                bytes: b"%PDF"[..].into(),
            })
            .collect()
    }
    fn live(input: crate::UserInput) -> crate::ActiveTurnInput {
        let group = files(&input.file_ids);
        let attachments = group
            .iter()
            .map(|f| Attachment {
                file_id: Some(f.file_id.clone()),
                filename: f.filename.clone(),
                media_type: f.media_type.clone(),
                kind: AttachmentKind::File,
                bytes: f.bytes.clone(),
            })
            .collect();
        crate::ActiveTurnInput {
            message: ChatMessage::user_with_attachments(input.text.clone(), attachments).unwrap(),
            input,
            attachment_tokens: 11,
            browser_uploads: attachments::browser_uploads(&group),
        }
    }
    let mut context = TurnContext::default();
    for (text, ids) in [("earlier", ["F1", "F2"]), ("latest", ["F3", "F1"])] {
        context.entries.push(Entry::live(live(crate::UserInput {
            text: text.into(),
            file_ids: ids.map(String::from).to_vec(),
            ..Default::default()
        })));
    }
    assert_eq!(context.attachment_tokens(), 22);
    context.trim(0..1);
    let encoded = serde_json::to_string(&context).unwrap();
    let mut restored: TurnContext = serde_json::from_str(&encoded).unwrap();
    restored
        .hydrate(
            |input| async move {
                assert_eq!(input.file_ids, ["F3", "F1"]);
                Ok(live(input))
            },
            |ids| async move {
                assert_eq!(ids, ["F1", "F2"]);
                Ok(files(&ids))
            },
        )
        .await
        .unwrap();
    assert_eq!(
        restored
            .messages()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>(),
        ["latest"]
    );
    assert_eq!(restored.attachment_tokens(), 11);
    assert_eq!(
        restored
            .uploads(&[])
            .into_iter()
            .map(|f| f.file_id)
            .collect::<Vec<_>>(),
        ["F1", "F2", "F3"]
    );
}

#[tokio::test]
async fn mandatory_summary_instruction_counts_after_trimming() {
    let prepared = prepared_with_budget(80);
    let mut state = GeneralTurnLoopState::new(Box::default());
    state
        .context
        .entries
        .push(ChatMessage::assistant("old ".repeat(300)).into());
    state
        .context
        .entries
        .push(ChatMessage::user("latest").into());
    let instruction = guard::finalization_instruction(&ForcedFinalizationCause::EmptySummary);
    let error = working_context::enforce_working_context_budget(
        &prepared,
        &mut state,
        &AgentKernelConfig::default(),
        Some(&instruction),
        None,
    )
    .await
    .unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::ContextWindowExceeded));
    assert_eq!(state.context.messages().count(), 1);
    assert_eq!(state.context.messages().next().unwrap().content, "latest");
}

#[test]
fn resume_budget_counts_applied_steer_and_the_open_batch_before_dispatch() {
    let prepared = prepared_with_budget(100);
    let mut context = TurnContext::default();
    let call = FunctionCall::new("pending", "Bash", serde_json::json!({"command":"echo hi"}));
    let mut pending = PendingUserActionRequest {
        action_id: "action".into(),
        call_id: call.id.clone(),
        tool_name: call.name.clone(),
        arguments: call.arguments.clone(),
        params: None,
        sandbox_request_fingerprint: None,
        deferred_tool_calls: vec![],
        deferred_inputs: vec![],
    };
    context
        .entries
        .push(ChatMessage::assistant("old ".repeat(500)).into());
    context
        .entries
        .push(ChatMessage::assistant_with_tool_calls("", vec![call]).into());
    working_context::check_resume_budget(&prepared, &context, &pending).unwrap();
    context.entries.insert(
        1,
        Entry::live(super::tests::test_active_input(crate::UserInput {
            text: "keep ".repeat(500),
            ..Default::default()
        })),
    );
    let error = working_context::check_resume_budget(&prepared, &context, &pending).unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::ContextWindowExceeded));
    assert_eq!(context.messages().count(), 3);
    context.entries.remove(1);
    pending.deferred_inputs.push(crate::UserInput {
        text: "later ".repeat(500),
        file_ids: vec!["unresolved".into()],
        ..Default::default()
    });
    let error = working_context::check_resume_budget(&prepared, &context, &pending).unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::ContextWindowExceeded));
}
