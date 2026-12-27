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
    let task = |id: &str, title: &str, archived, durability| {
        talos_memory::DreamMemoryEntry::builder()
            .memory_id(talos_memory::MemoryId::parse(id).unwrap())
            .title(title)
            .body(title)
            .occurred_at(1)
            .kind(talos_types::MemoryKind::Task)
            .importance(talos_types::MemoryImportance::Normal)
            .provenance(talos_memory::DreamMemoryProvenance::UserAuthored)
            .metadata(talos_memory::DreamMemoryMetadata {
                archived,
                durability,
                project_id: None,
            })
            .build()
            .unwrap()
    };
    memory_store.set_day_entries(vec![
        task(
            "mem_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "Expired task",
            false,
            talos_memory::MemoryDurability::Temporary { expires_at: 2 },
        ),
        task(
            "mem_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "Archived task",
            true,
            talos_memory::MemoryDurability::Permanent,
        ),
        task(
            "mem_cccccccccccccccccccccccccccccccc",
            "Active task",
            false,
            talos_memory::MemoryDurability::Temporary {
                expires_at: 4_102_444_800,
            },
        ),
        talos_memory::DreamMemoryEntry::builder()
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
            .expect("Dream Memory entry"),
    ]);
    seed_recent_user_message(&memory_store).await;
    let provider = Arc::new(SummaryProvider::new(vec![r#"{
            "mode":"maintenance",
            "memory_candidates":[{
                "title":"Concise architecture",
                "body":"The user prefers concise architecture.",
                "kind":"preference",
                "importance":"high",
                "ttl_seconds":3600,
                "project_id":"untrusted"
            },{
                "title":"Review",
                "body":"Review the draft.",
                "kind":"task",
                "importance":"normal",
                "ttl_seconds":60,
                "source_turn":null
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
    let writes = memory_store.writes();
    assert_eq!(writes[0].project_id, None);
    assert_eq!(
        writes[0].candidates[0].ttl_seconds,
        std::num::NonZeroU64::new(3600)
    );
    assert_eq!(
        writes[0].candidates[1].ttl_seconds,
        std::num::NonZeroU64::new(60)
    );
    {
        let requests = provider
            .requests
            .lock()
            .expect("summary provider requests mutex should lock");
        assert_eq!(
            requests[0].messages[0].content,
            super::super::dream_memory_prompt::DREAM_MEMORY_FORMATION_PROMPT
        );
        let prompt = &requests[0].messages[1].content;
        assert!(!prompt.contains("Expired task"));
        assert!(!prompt.contains("Archived task"));
        assert!(prompt.contains(r#""expires_at":4102444800"#));
        assert!(prompt.contains(r#""expires_at":null"#));
        assert!(requests[0].messages[0]
            .content
            .contains("promotion to permanent"));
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
async fn invalid_model_ttl_fails_before_memory_writes_and_cursor_advancement() {
    let (config, scope) = memory_workspace();
    let store = TestMemoryStore::new();
    seed_recent_user_message(&store).await;
    for ttl in [9_000_000_000_000_u64, u64::MAX] {
        let candidate = serde_json::json!({
            "title":"Deadline", "body":"Follow up", "kind":"task",
            "importance":"normal", "ttl_seconds":ttl
        });
        let compaction = serde_json::json!({
            "mode":"compaction", "title":"Work", "memory_candidates":[candidate]
        });
        let error = crate::compact_session_memory(
            store.formation(&config, &scope),
            "summary-model",
            Arc::new(SummaryProvider::new(vec![compaction.to_string()])),
            MemoryCompactionPolicy::for_compaction(),
        )
        .await
        .unwrap_err();
        assert!(error.is_code(talos_error::ErrorCode::ContextCompactionFailed));
        let maintenance =
            serde_json::json!({"mode":"maintenance", "memory_candidates":[candidate]});
        let error = crate::form_dream_session_memory(
            store.formation(&config, &scope),
            model_call(Arc::new(SummaryProvider::new(
                vec![maintenance.to_string()],
            ))),
        )
        .await
        .unwrap_err();
        assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
        assert!(store.writes().is_empty());
        assert_eq!(store.processed_until_event_seq("s1").await.unwrap(), 0);
        assert!(store
            .load_summaries(&scope.workspace_root, "s1", 10)
            .await
            .unwrap()
            .is_empty());
    }
    std::fs::remove_dir_all(scope.workspace_root).unwrap();
}

#[tokio::test]
async fn both_formation_modes_preserve_source_expiry_and_skip_unsafe_candidates() {
    for mode in ["maintenance", "compaction"] {
        let (config, scope) = memory_workspace();
        let store = TestMemoryStore::new();
        store.append_prompt_turn(
            "early",
            7,
            vec![
                (SessionPromptMessageRole::User, "Review tomorrow".into()),
                (SessionPromptMessageRole::Assistant, "Agreed".into()),
            ],
        );
        store.append_prompt_turn(
            "late",
            42,
            vec![(SessionPromptMessageRole::User, "File report".into())],
        );
        // Completion timestamps are independent of event positions and model-supplied fields.
        {
            let mut context = store.prompt_context.lock().unwrap();
            context.source_turns[0].completed_at = 100;
            context.source_turns[1].completed_at = 160;
        }
        let task = |name, source, ttl| {
            serde_json::json!({
                "title":name, "body":"Follow up", "kind":"task", "importance":"normal",
                "ttl_seconds":ttl, "source_turn":source, "completed_at":999999
            })
        };
        let output = serde_json::json!({
            "mode":mode, "title":"Work", "memory_candidates":[
                task("Early", 7, 61), task("Late", 42, 61),
                task("Expired", 7, 59), task("Boundary", 7, 60),
                task("Unknown", 12, 61), task("Invalid", 7, 0),
                {"title":"Missing", "body":"Follow up", "kind":"task", "importance":"normal", "ttl_seconds":61},
                {"title":"Permanent", "body":"Long term", "kind":"fact", "importance":"normal",
                 "ttl_seconds":null, "source_turn":null}
            ]
        });
        let provider = Arc::new(SummaryProvider::new(vec![output.to_string()]));
        let params = store.formation(&config, &scope);
        if mode == "maintenance" {
            crate::form_dream_session_memory(params, model_call(provider.clone()))
                .await
                .unwrap();
        } else {
            crate::compact_session_memory(
                params,
                "summary-model",
                provider.clone(),
                MemoryCompactionPolicy::for_compaction(),
            )
            .await
            .unwrap();
        }
        let writes = store.writes();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0].occurred_at, 160);
        assert_eq!(
            writes[0]
                .candidates
                .iter()
                .map(|item| (item.title.as_str(), item.ttl_seconds.map(|ttl| ttl.get())))
                .collect::<Vec<_>>(),
            [("Early", Some(1)), ("Late", Some(61)), ("Permanent", None)]
        );
        assert_eq!(store.processed_until_event_seq("s1").await.unwrap(), 42);
        let requests = provider.requests.lock().unwrap();
        let prompt = &requests[0].messages[1].content;
        assert!(prompt.contains("[source_turn=7] User: Review tomorrow\nAssistant: Agreed"));
        assert!(prompt.contains("[source_turn=42] User: File report"));
        std::fs::remove_dir_all(scope.workspace_root).unwrap();
    }
}
