use super::*;

fn model_call(
    provider: Arc<SummaryProvider>,
) -> impl FnOnce(
    Vec<ChatMessage>,
) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = TalosResult<ChatResponse>> + Send>,
> {
    move |messages| {
        Box::pin(async move {
            provider
                .chat(
                    ChatRequest::builder()
                        .model("summary-model")
                        .messages(messages)
                        .build(),
                )
                .await
        })
    }
}

#[tokio::test]
async fn dream_memory_processes_each_session_tail_once() {
    let (config, scope) = memory_workspace();
    let memory_store = TestMemoryStore::new();
    memory_store.set_day_entries(vec![talos_memory::DreamMemoryEntry::builder()
        .memory_id(
            talos_memory::MemoryId::parse("mem_0123456789abcdef0123456789abcdef")
                .expect("memory id"),
        )
        .title("Existing preference")
        .body("The user already prefers concise architecture.")
        .occurred_at(Utc::now().timestamp())
        .kind(talos_types::MemoryKind::Preference)
        .importance(talos_types::MemoryImportance::High)
        .provenance(talos_memory::DreamMemoryProvenance::UserAuthored)
        .build()
        .expect("Dream Memory entry")]);
    seed_recent_user_message(&memory_store).await;
    let provider = Arc::new(SummaryProvider::new(vec![r#"{
            "mode":"maintenance",
            "memory_candidates":[{
                "title":"Concise architecture",
                "body":"The user prefers concise architecture.",
                "kind":"preference",
                "importance":"high"
            }]
        }"#
    .to_string()]));

    let first = crate::form_dream_session_memory(
        memory_store.formation(&config, &scope),
        model_call(provider.clone()),
    )
    .await
    .expect("Dream Memory should succeed");
    let second = crate::form_dream_session_memory(
        memory_store.formation(&config, &scope),
        model_call(provider.clone()),
    )
    .await
    .expect("Dream Memory retry should succeed");

    assert_eq!(first.covers_until_seq, Some(1));
    assert_eq!(second.covers_until_seq, None);
    assert_eq!(memory_store.writes().len(), 1);
    {
        let requests = provider
            .requests
            .lock()
            .expect("summary provider requests mutex should lock");
        assert_eq!(
            requests[0].messages[0].content,
            super::super::dream_memory_prompt::DREAM_MEMORY_FORMATION_PROMPT
        );
        assert!(requests[0].messages[1]
            .content
            .contains("Mode: maintenance"));
        assert!(requests[0].messages[1]
            .content
            .contains("Existing preference"));
    }
    assert_eq!(
        memory_store
            .processed_until_event_seq("s1")
            .await
            .expect("load session cursor"),
        1
    );
    std::fs::remove_dir_all(scope.workspace_root).expect("remove workspace");
}

#[tokio::test]
async fn dream_memory_does_not_advance_cursor_when_write_fails() {
    let (config, scope) = memory_workspace();
    let artifacts = TestMemoryStore::new();
    seed_recent_user_message(&artifacts).await;
    let provider = Arc::new(SummaryProvider::new(vec![r#"{
            "mode":"maintenance",
            "memory_candidates":[]
        }"#
    .to_string()]));

    let error = crate::form_dream_session_memory(
        MemoryFormationParams {
            dream_memory_store: &FailingMemoryWriter,
            ..artifacts.formation(&config, &scope)
        },
        model_call(provider),
    )
    .await
    .expect_err("failed write should fail Dream Memory");

    assert!(error.is_internal());
    assert_eq!(
        artifacts
            .processed_until_event_seq("s1")
            .await
            .expect("load session cursor"),
        0
    );
    std::fs::remove_dir_all(scope.workspace_root).expect("remove workspace");
}

#[tokio::test]
async fn dream_memory_bounds_long_messages_and_still_advances() {
    let (config, scope) = memory_workspace();
    let memory_store = TestMemoryStore::new();
    memory_store.append_prompt_turn(
        "turn-1",
        1,
        vec![(SessionPromptMessageRole::User, "x".repeat(100_000))],
    );
    let provider = Arc::new(SummaryProvider::new(vec![
        r#"{"mode":"maintenance","memory_candidates":[]}"#.to_string(),
    ]));

    let report = crate::form_dream_session_memory(
        memory_store.formation(&config, &scope),
        model_call(provider.clone()),
    )
    .await
    .expect("bounded Dream Memory should succeed");

    let requests = provider
        .requests
        .lock()
        .expect("summary provider requests mutex should lock");
    assert!(requests[0].messages[1].content.chars().count() <= 4_100);
    assert_eq!(report.covers_until_seq, Some(1));
    std::fs::remove_dir_all(scope.workspace_root).expect("remove workspace");
}

struct SameTurnMessageWindows {
    messages: Vec<crate::SessionPromptMessage>,
}

fn same_turn_messages(chars: usize) -> SameTurnMessageWindows {
    SameTurnMessageWindows {
        messages: ["FIRST", "SECOND", "THIRD"]
            .into_iter()
            .enumerate()
            .map(|(index, marker)| crate::SessionPromptMessage {
                header: crate::SessionPromptEntryHeader {
                    id: format!("message-{index}"),
                    turn_id: "same-turn".into(),
                    completed_at: 1,
                },
                role: SessionPromptMessageRole::User,
                text: format!("{marker} {}", "x".repeat(chars)),
            })
            .collect(),
    }
}

impl SessionPromptContextSource for SameTurnMessageWindows {
    fn load(&self, config: SessionPromptContextConfig) -> SessionPromptContextFuture<'_> {
        Box::pin(async move {
            let after = config
                .compact_cursor
                .map_or(0, |cursor| cursor.covers_until_seq);
            let messages = self
                .messages
                .iter()
                .enumerate()
                .filter(|(index, _)| *index as u64 + 1 > after)
                .take(
                    config
                        .source_message_limit
                        .unwrap_or(config.recent_messages_limit)
                        .min(config.recent_messages_limit),
                )
                .collect::<Vec<_>>();
            let Some((last, _)) = messages.last() else {
                return Ok(Default::default());
            };
            let position = *last + 1;
            Ok(crate::SessionPromptContext {
                source_turns: vec![crate::SessionPromptSourceTurn {
                    turn_id: "same-turn".into(),
                    completed_event_seq: if position == self.messages.len() {
                        position as i64 + 1
                    } else {
                        position as i64
                    },
                    completed_at: 1,
                    omitted: false,
                    delivery_attributed: false,
                }],
                prompt: talos_prompt::SessionPromptContext {
                    recent_messages: messages
                        .into_iter()
                        .map(|(_, message)| message.clone())
                        .collect(),
                    ..Default::default()
                },
            })
        })
    }
}

#[tokio::test]
async fn dream_memory_pages_one_turn_when_its_message_group_exceeds_the_transcript_budget() {
    let (config, scope) = memory_workspace();
    let memory = TestMemoryStore::new();
    let source = same_turn_messages(3_000);
    let provider = Arc::new(SummaryProvider::new(
        vec![r#"{"mode":"maintenance","memory_candidates":[]}"#.into(); 2],
    ));
    let mut coverage = Vec::new();
    for _ in 0..2 {
        let report = crate::form_dream_session_memory(
            MemoryFormationParams {
                session_prompt_context_source: &source,
                ..memory.formation(&config, &scope)
            },
            model_call(provider.clone()),
        )
        .await
        .unwrap();
        coverage.push(report.covers_until_seq);
    }
    assert_eq!(coverage, vec![Some(2), Some(4)]);
    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[0].messages[1].content.contains("FIRST")
            && requests[0].messages[1].content.contains("SECOND")
            && !requests[0].messages[1].content.contains("THIRD")
    );
    assert!(requests[1].messages[1].content.contains("THIRD"));
    std::fs::remove_dir_all(scope.workspace_root).unwrap();
}

#[tokio::test]
async fn compaction_reloads_a_smaller_same_turn_prefix_with_its_model_budget() {
    let (config, scope) = memory_workspace();
    let memory = TestMemoryStore::new();
    let source = same_turn_messages(1_500);
    let mut model = build_ctx_with_stream_for_session("s1", None).selected_model_info;
    model.model.context_window = 2_048;
    let provider = Arc::new(SummaryProvider::new(
        vec![r#"{"mode":"compaction","title":"Bounded prefix","memory_candidates":[]}"#.into(); 2],
    ));
    let mut coverage = Vec::new();
    for _ in 0..2 {
        let report = crate::compact_session_memory(
            MemoryFormationParams {
                session_prompt_context_source: &source,
                ..memory.formation(&config, &scope)
            },
            "summary-model",
            provider.clone(),
            MemoryCompactionPolicy::for_model_compaction(&model),
        )
        .await
        .unwrap();
        coverage.push(report.covers_until_seq);
    }
    assert_eq!(coverage, vec![Some(2), Some(4)]);
    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[0].messages[1].content.contains("SECOND")
            && !requests[0].messages[1].content.contains("THIRD")
    );
    assert!(requests[1].messages[1].content.contains("THIRD"));
    std::fs::remove_dir_all(scope.workspace_root).unwrap();
}

#[tokio::test]
async fn compaction_rejects_one_message_beyond_the_model_budget_without_advancing() {
    let (config, scope) = memory_workspace();
    let memory = TestMemoryStore::new();
    let source = SameTurnMessageWindows {
        messages: vec![SessionPromptMessage {
            header: SessionPromptEntryHeader {
                id: "large".into(),
                turn_id: "same-turn".into(),
                completed_at: 1,
            },
            role: SessionPromptMessageRole::User,
            text: "x".repeat(2_000),
        }],
    };
    let mut model = build_ctx_with_stream_for_session("s1", None).selected_model_info;
    model.model.context_window = 256;
    let provider = Arc::new(SummaryProvider::new(vec![]));
    let error = crate::compact_session_memory(
        MemoryFormationParams {
            session_prompt_context_source: &source,
            ..memory.formation(&config, &scope)
        },
        "summary-model",
        provider.clone(),
        MemoryCompactionPolicy::for_model_compaction(&model),
    )
    .await
    .unwrap_err();
    assert_eq!(
        error.error_code(),
        talos_error::ErrorCode::ContextWindowExceeded
    );
    assert_eq!(memory.processed_until_event_seq("s1").await.unwrap(), 0);
    assert!(provider.requests.lock().unwrap().is_empty());
    assert!(memory.writes().is_empty());
    std::fs::remove_dir_all(scope.workspace_root).unwrap();
}

#[tokio::test]
async fn dream_memory_omits_delivery_turns_and_advances_coverage_without_calling_model_when_only_deliveries_exist(
) {
    let (config, scope) = memory_workspace();
    let memory = TestMemoryStore::new();
    {
        let mut ctx = memory.prompt_context.lock().unwrap();
        ctx.source_turns.push(crate::SessionPromptSourceTurn {
            turn_id: "delivery-only-1".into(),
            completed_event_seq: 10,
            completed_at: 100,
            omitted: true,
            delivery_attributed: true,
        });
        ctx.source_turns.push(crate::SessionPromptSourceTurn {
            turn_id: "delivery-only-2".into(),
            completed_event_seq: 20,
            completed_at: 200,
            omitted: true,
            delivery_attributed: true,
        });
    }
    let provider = Arc::new(SummaryProvider::new(vec![]));
    let report = crate::form_dream_session_memory(
        memory.formation(&config, &scope),
        model_call(provider.clone()),
    )
    .await
    .unwrap();
    assert_eq!(report.covers_until_seq, None);
    assert!(provider.requests.lock().unwrap().is_empty());
    assert!(memory.writes().is_empty());
    assert_eq!(memory.processed_until_event_seq("s1").await.unwrap(), 20);

    // Mixed turns: delivery turn omitted from transcript, user turn processed, trailing delivery skipped in coverage.
    {
        let mut ctx = memory.prompt_context.lock().unwrap();
        ctx.source_turns.push(crate::SessionPromptSourceTurn {
            turn_id: "user-3".into(),
            completed_event_seq: 30,
            completed_at: 1_784_251_800,
            omitted: false,
            delivery_attributed: false,
        });
        ctx.prompt
            .recent_messages
            .push(crate::SessionPromptMessage {
                header: crate::SessionPromptEntryHeader {
                    id: "msg-user-3".into(),
                    turn_id: "user-3".into(),
                    completed_at: 1_784_251_800,
                },
                role: SessionPromptMessageRole::User,
                text: "USER_PREFERENCE_KEEP".into(),
            });
        ctx.source_turns.push(crate::SessionPromptSourceTurn {
            turn_id: "delivery-4".into(),
            completed_event_seq: 40,
            completed_at: 1_784_251_900,
            omitted: true,
            delivery_attributed: true,
        });
    }
    let provider2 = Arc::new(SummaryProvider::new(vec![
        r#"{"mode":"maintenance","memory_candidates":[]}"#.into(),
    ]));
    let report2 = crate::form_dream_session_memory(
        memory.formation(&config, &scope),
        model_call(provider2.clone()),
    )
    .await
    .unwrap();
    assert_eq!(report2.covers_until_seq, Some(40));
    assert_eq!(memory.processed_until_event_seq("s1").await.unwrap(), 40);
    let requests = provider2.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].messages[1]
        .content
        .contains("USER_PREFERENCE_KEEP"));
    std::fs::remove_dir_all(scope.workspace_root).unwrap();
}

#[tokio::test]
async fn compaction_skips_dream_memory_writes_when_covered_range_contains_delivery_turn() {
    let (config, scope) = memory_workspace();
    let memory = TestMemoryStore::new();
    {
        let mut ctx = memory.prompt_context.lock().unwrap();
        ctx.source_turns.push(crate::SessionPromptSourceTurn {
            turn_id: "delivery-1".into(),
            completed_event_seq: 10,
            completed_at: 1_784_251_800,
            omitted: false,
            delivery_attributed: true,
        });
        ctx.prompt
            .recent_messages
            .push(crate::SessionPromptMessage {
                header: crate::SessionPromptEntryHeader {
                    id: "delivery-1".into(),
                    turn_id: "delivery-1".into(),
                    completed_at: 1_784_251_800,
                },
                role: SessionPromptMessageRole::User,
                text: "DELIVERED_CONTENT_FOR_PROMPT_ONLY".into(),
            });
        ctx.source_turns.push(crate::SessionPromptSourceTurn {
            turn_id: "user-2".into(),
            completed_event_seq: 20,
            completed_at: 1_784_251_900,
            omitted: false,
            delivery_attributed: false,
        });
        ctx.prompt
            .recent_messages
            .push(crate::SessionPromptMessage {
                header: crate::SessionPromptEntryHeader {
                    id: "user-2".into(),
                    turn_id: "user-2".into(),
                    completed_at: 1_784_251_900,
                },
                role: SessionPromptMessageRole::User,
                text: "USER_CONTENT".into(),
            });
    }
    let mut model = build_ctx_with_stream_for_session("s1", None).selected_model_info;
    model.model.context_window = 32_768;
    let provider = Arc::new(SummaryProvider::new(vec![r#"{
        "mode":"compaction",
        "title":"Mixed history",
        "memory_candidates":[{
            "title":"Should not persist from mixed compaction",
            "body":"Must be withheld from Dream Memory.",
            "kind":"fact",
            "importance":"low"
        }]
    }"#
    .into()]));
    let report = crate::compact_session_memory(
        memory.formation(&config, &scope),
        "summary-model",
        provider,
        MemoryCompactionPolicy::for_model_compaction(&model),
    )
    .await
    .unwrap();
    assert_eq!(report.covers_until_seq, Some(20));
    assert!(memory.writes().is_empty());
    assert_eq!(memory.processed_until_event_seq("s1").await.unwrap(), 0);
    std::fs::remove_dir_all(scope.workspace_root).unwrap();
}

#[tokio::test]
async fn compaction_skips_dream_memory_writes_when_delivery_body_is_trimmed_but_tool_output_remains(
) {
    let (config, scope) = memory_workspace();
    let memory = TestMemoryStore::new();
    {
        let mut ctx = memory.prompt_context.lock().unwrap();
        ctx.source_turns.push(crate::SessionPromptSourceTurn {
            turn_id: "user-1".into(),
            completed_event_seq: 10,
            completed_at: 1_784_251_800,
            omitted: false,
            delivery_attributed: false,
        });
        ctx.prompt
            .recent_messages
            .push(crate::SessionPromptMessage {
                header: crate::SessionPromptEntryHeader {
                    id: "msg-user-1".into(),
                    turn_id: "user-1".into(),
                    completed_at: 1_784_251_800,
                },
                role: SessionPromptMessageRole::User,
                text: "USER_CONTENT".into(),
            });
        ctx.source_turns.push(crate::SessionPromptSourceTurn {
            turn_id: "delivery-2".into(),
            completed_event_seq: 20,
            completed_at: 1_784_251_900,
            omitted: false,
            delivery_attributed: true,
        });
        ctx.prompt
            .recent_messages
            .push(crate::SessionPromptMessage {
                header: crate::SessionPromptEntryHeader {
                    id: "msg-delivery-2".into(),
                    turn_id: "delivery-2".into(),
                    completed_at: 1_784_251_900,
                },
                role: SessionPromptMessageRole::User,
                text: format!("DELIVERED_BODY_TRIMMED {}", "x".repeat(1_200)),
            });
        ctx.prompt
            .recent_tool_results
            .push(crate::SessionToolResultContext {
                header: crate::SessionPromptEntryHeader {
                    id: "tool-delivery-2".into(),
                    turn_id: "delivery-2".into(),
                    completed_at: 1_784_251_900,
                },
                tool_name: "read_file".into(),
                content: "DELIVERED_TOOL_OUTPUT_RETAINED".into(),
                is_error: false,
                truncated: false,
            });
    }
    let mut model = build_ctx_with_stream_for_session("s1", None).selected_model_info;
    model.model.context_window = 512;
    let provider = Arc::new(SummaryProvider::new(vec![r#"{
        "mode":"compaction",
        "title":"Mixed history with retained tool output",
        "memory_candidates":[{
            "title":"Derived from retained delivery tool output",
            "body":"Must be withheld from Dream Memory.",
            "kind":"fact",
            "importance":"low"
        }]
    }"#
    .into()]));

    let report = crate::compact_session_memory(
        memory.formation(&config, &scope),
        "summary-model",
        provider.clone(),
        MemoryCompactionPolicy::for_model_compaction(&model),
    )
    .await
    .unwrap();

    assert_eq!(report.covers_from_seq, Some(10));
    assert_eq!(report.covers_until_seq, Some(10));
    assert_eq!(report.trimmed_context_unit_count, 1);
    assert_eq!(
        report.trimmed_context_unit_kind,
        Some(CompactionTrimUnitKind::HistoryTurn)
    );
    {
        let requests = provider.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].messages[1]
            .content
            .contains("DELIVERED_TOOL_OUTPUT_RETAINED"));
        assert!(!requests[0].messages[1]
            .content
            .contains("DELIVERED_BODY_TRIMMED"));
    }
    assert_eq!(
        memory
            .load_summaries(&scope.workspace_root, "s1", 10)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(memory.writes().is_empty());
    assert_eq!(memory.processed_until_event_seq("s1").await.unwrap(), 0);
    std::fs::remove_dir_all(scope.workspace_root).unwrap();
}
