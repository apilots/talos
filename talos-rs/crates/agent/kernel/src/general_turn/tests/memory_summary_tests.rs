use super::*;

#[tokio::test]
async fn compaction_persists_candidates_and_summary_from_one_response() {
    let (config, scope) = memory_workspace();
    let memory_store = TestMemoryStore::new();
    for (turn_id, completed_event_seq, text) in [
        ("turn-1", 5, "first canonical Turn"),
        ("turn-2", 12, "second canonical Turn"),
    ] {
        memory_store.append_prompt_turn(
            turn_id,
            completed_event_seq,
            vec![(SessionPromptMessageRole::User, text.to_string())],
        );
    }

    let provider = Arc::new(SummaryProvider::new(vec![r#"{
            "mode":"compaction",
            "title":"Architecture preference",
            "preferences":["Prefer concise architecture"],
            "memory_candidates":[{
                "title":"Concise architecture",
                "body":"The user prefers concise architecture.",
                "kind":"preference",
                "importance":"high"
            }]
        }"#
    .to_string()]));

    let report = crate::general_turn::memory_summary::compact_session_memory(
        memory_store.formation(&config, &scope),
        "summary-model",
        provider.clone(),
        MemoryCompactionPolicy::for_compaction(),
    )
    .await
    .expect("compaction should succeed");

    assert_eq!(report.request_count, 1);
    assert_eq!(report.covers_from_seq, Some(5));
    assert_eq!(report.covers_until_seq, Some(12));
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
        assert!(requests[0].messages[1].content.contains("Mode: compaction"));
    }
    assert_eq!(
        memory_store
            .processed_until_event_seq("s1")
            .await
            .expect("load session cursor"),
        12
    );
    assert_eq!(
        memory_store
            .load_summaries(&scope.workspace_root, "s1", 10)
            .await
            .expect("load summaries")
            .len(),
        1
    );
    std::fs::remove_dir_all(scope.workspace_root).expect("remove workspace");
}

#[tokio::test]
async fn compaction_does_not_advance_cursor_or_summary_when_memory_write_fails() {
    let (config, scope) = memory_workspace();
    let artifacts = TestMemoryStore::new();
    seed_recent_user_message(&artifacts).await;

    let error = crate::compact_session_memory(
        MemoryFormationParams {
            dream_memory_store: &FailingMemoryWriter,
            ..artifacts.formation(&config, &scope)
        },
        "summary-model",
        Arc::new(SummaryProvider::new(vec![r#"{
                "mode":"compaction",
                "title":"Architecture preference",
                "memory_candidates":[]
            }"#
        .to_string()])),
        MemoryCompactionPolicy::for_compaction(),
    )
    .await
    .expect_err("failed memory write should fail compaction");

    assert!(error.is_internal());
    assert_eq!(
        artifacts
            .processed_until_event_seq("s1")
            .await
            .expect("load session cursor"),
        0
    );
    assert!(artifacts
        .load_summaries(&scope.workspace_root, "s1", 10)
        .await
        .expect("load summaries")
        .is_empty());
    std::fs::remove_dir_all(scope.workspace_root).expect("remove workspace");
}

#[tokio::test]
async fn compaction_extracts_bounds_and_persists_working_memory_in_single_llm_call() {
    let (config, scope) = memory_workspace();
    let memory_store = TestMemoryStore::new();
    memory_store.append_prompt_turn(
        "turn-1",
        5,
        vec![
            (
                SessionPromptMessageRole::User,
                "Implement working memory anchoring and run tests".to_string(),
            ),
            (
                SessionPromptMessageRole::Assistant,
                "Updated artifacts.rs; next I will wire prompt injection.".to_string(),
            ),
        ],
    );
    let oversized_request = "R".repeat(400);
    let many_done = (0..10)
        .map(|index| format!("done-{index}"))
        .collect::<Vec<_>>();
    let response = serde_json::json!({
        "mode": "compaction",
        "title": "Working memory compaction",
        "facts": ["artifacts updated"],
        "open_tasks": ["wire prompt injection"],
        "working_memory": {
            "original_request": oversized_request,
            "done": many_done,
            "in_progress": ["wire prompt injection", "wire prompt injection", "   "],
            "not_done": ["run cargo test"],
            "promised": ["share exact test results"],
            "waiting_on": [],
            "first_next_action": "edit assembler.rs",
            "hard_facts": ["zero extra LLM calls"]
        },
        "memory_candidates": []
    })
    .to_string();
    let provider = Arc::new(SummaryProvider::new(vec![response]));

    let report = crate::general_turn::memory_summary::compact_session_memory(
        memory_store.formation(&config, &scope),
        "summary-model",
        provider,
        MemoryCompactionPolicy::for_compaction(),
    )
    .await
    .expect("compaction with working memory should succeed");

    assert_eq!(report.request_count, 1);
    assert_eq!(report.covers_until_seq, Some(5));
    let summaries = memory_store
        .load_summaries(&scope.workspace_root, "s1", 4)
        .await
        .expect("load summaries");
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].covers_until_seq, 5);
    let wm = summaries[0]
        .working_memory
        .as_ref()
        .expect("working_memory should be persisted");
    assert_eq!(
        wm.original_request
            .as_deref()
            .expect("original_request should exist")
            .chars()
            .count(),
        crate::KernelWorkingMemory::MAX_SCALAR_CHARS
    );
    assert_eq!(wm.done.len(), crate::KernelWorkingMemory::MAX_LIST_ITEMS);
    assert_eq!(wm.in_progress, vec!["wire prompt injection".to_string()]);
    assert_eq!(wm.not_done, vec!["run cargo test".to_string()]);
    assert_eq!(wm.promised, vec!["share exact test results".to_string()]);
    assert_eq!(wm.first_next_action.as_deref(), Some("edit assembler.rs"));
    assert_eq!(wm.hard_facts, vec!["zero extra LLM calls".to_string()]);
    std::fs::remove_dir_all(scope.workspace_root).expect("remove workspace");
}

#[tokio::test]
async fn subsequent_compaction_passes_previous_working_memory_and_applies_user_revision() {
    let (config, scope) = memory_workspace();
    let memory_store = TestMemoryStore::new();
    memory_store.append_prompt_turn(
        "turn-1",
        5,
        vec![(
            SessionPromptMessageRole::User,
            "Build feature A and write docs".to_string(),
        )],
    );
    let first_provider = Arc::new(SummaryProvider::new(vec![r#"{
        "mode": "compaction",
        "title": "Turn 1",
        "working_memory": {
            "original_request": "Build feature A and write docs",
            "done": ["Scoped feature A"],
            "not_done": ["Write docs"],
            "first_next_action": "Implement feature A"
        },
        "memory_candidates": []
    }"#
    .to_string()]));
    crate::general_turn::memory_summary::compact_session_memory(
        memory_store.formation(&config, &scope),
        "summary-model",
        first_provider,
        MemoryCompactionPolicy::for_compaction(),
    )
    .await
    .expect("first compaction should succeed");

    // User revises objective in Turn 2: cancel docs, switch to feature B.
    memory_store.append_prompt_turn(
        "turn-2",
        11,
        vec![(
            SessionPromptMessageRole::User,
            "Cancel docs and pivot to feature B instead".to_string(),
        )],
    );
    let second_provider = Arc::new(SummaryProvider::new(vec![r#"{
        "mode": "compaction",
        "title": "Turn 2 pivot",
        "working_memory": {
            "original_request": "Pivot to feature B (docs cancelled by user)",
            "done": ["Scoped feature A"],
            "not_done": ["Implement feature B"],
            "first_next_action": "Inspect feature B module"
        },
        "memory_candidates": []
    }"#
    .to_string()]));
    let report = crate::general_turn::memory_summary::compact_session_memory(
        memory_store.formation(&config, &scope),
        "summary-model",
        second_provider.clone(),
        MemoryCompactionPolicy::for_compaction(),
    )
    .await
    .expect("second compaction should succeed");

    assert_eq!(report.request_count, 1);
    assert_eq!(report.covers_from_seq, Some(11));
    assert_eq!(report.covers_until_seq, Some(11));
    {
        let requests = second_provider
            .requests
            .lock()
            .expect("second provider requests mutex should lock");
        let user_prompt = &requests[0].messages[1].content;
        let (before_transcript, transcript_part) = user_prompt
            .split_once("\n\nConversation transcript:\n")
            .expect("compaction prompt should include conversation transcript");
        assert!(before_transcript.contains("Previous working memory:"));
        assert!(before_transcript.contains("Build feature A and write docs"));
        assert!(
            transcript_part.contains("Cancel docs and pivot to feature B instead"),
            "second compaction transcript must contain the new user revision instruction"
        );
        assert!(
            !transcript_part.contains("Build feature A and write docs"),
            "second compaction transcript must not duplicate already-covered Turn 1"
        );
    }
    let latest = memory_store
        .load_summaries(&scope.workspace_root, "s1", 1)
        .await
        .expect("load latest summary")
        .pop()
        .expect("latest summary should exist");
    assert_eq!(latest.covers_until_seq, 11);
    let wm = latest
        .working_memory
        .expect("updated working memory should exist");
    assert_eq!(
        wm.original_request.as_deref(),
        Some("Pivot to feature B (docs cancelled by user)")
    );
    assert_eq!(wm.not_done, vec!["Implement feature B".to_string()]);
    std::fs::remove_dir_all(scope.workspace_root).expect("remove workspace");
}

#[tokio::test]
async fn second_compaction_accounts_for_previous_working_memory_within_small_input_budget() {
    let (config, scope) = memory_workspace();
    let memory_store = TestMemoryStore::new();
    memory_store
        .save_summary(
            &scope.workspace_root,
            &KernelSessionSummary {
                version: 2,
                header: crate::KernelArtifactHeader {
                    id: "summary-1".to_string(),
                    session_id: "s1".to_string(),
                    turn_id: None,
                    timestamp: Utc::now(),
                },
                covers_until_seq: 5,
                source_turn_count: 1,
                content: "First summary".to_string(),
                working_memory: Some(crate::KernelWorkingMemory {
                    original_request: Some("Deliver small-window compaction".to_string()),
                    done: (0..8)
                        .map(|index| format!("done item {index} {}", "d".repeat(160)))
                        .collect(),
                    in_progress: (0..4)
                        .map(|index| format!("in progress {index} {}", "p".repeat(120)))
                        .collect(),
                    not_done: vec!["Finish verification".to_string()],
                    promised: vec!["Report exact test output".to_string()],
                    waiting_on: vec!["Review".to_string()],
                    first_next_action: Some("Run unit tests".to_string()),
                    hard_facts: (0..6)
                        .map(|index| format!("fact {index} {}", "f".repeat(140)))
                        .collect(),
                }),
            },
        )
        .await
        .expect("seed previous summary");

    for index in 0..6 {
        memory_store.append_prompt_turn(
            format!("turn-{}", index + 2),
            10 + index,
            vec![(
                SessionPromptMessageRole::User,
                format!("uncovered turn {index} {}", "u".repeat(240)),
            )],
        );
    }

    let provider = Arc::new(SummaryProvider::new(vec![r#"{
        "mode": "compaction",
        "title": "Small window compaction",
        "working_memory": {
            "original_request": "Deliver small-window compaction",
            "first_next_action": "Run unit tests"
        },
        "memory_candidates": []
    }"#
    .to_string()]));
    let budget_tokens = 300;
    let report = crate::general_turn::memory_summary::compact_session_memory(
        memory_store.formation(&config, &scope),
        "summary-model",
        provider.clone(),
        MemoryCompactionPolicy::for_compaction()
            .with_compaction_input_budget_tokens(Some(budget_tokens)),
    )
    .await
    .expect("small-window second compaction should succeed");

    assert_eq!(report.request_count, 1);
    assert!(report.trimmed_context_unit_count > 0);
    let requests = provider
        .requests
        .lock()
        .expect("provider requests mutex should lock");
    let user_prompt = &requests[0].messages[1].content;
    let (_, wm_and_transcript) = user_prompt
        .split_once("\nPrevious working memory:\n")
        .expect("previous working memory should be included");
    let (wm_part, transcript_part) = wm_and_transcript
        .split_once("\n\nConversation transcript:\n")
        .expect("conversation transcript should follow previous working memory");
    let combined_tokens = crate::general_turn::memory_summary::estimate_transcript_tokens(wm_part)
        + crate::general_turn::memory_summary::estimate_transcript_tokens(transcript_part);
    assert!(
        combined_tokens <= budget_tokens,
        "combined previous working memory + transcript ({combined_tokens} tokens) must fit within budget ({budget_tokens})"
    );
    assert!(wm_part.contains("Deliver small-window compaction"));
    assert!(wm_part.contains("Run unit tests"));
    std::fs::remove_dir_all(scope.workspace_root).expect("remove workspace");
}

#[tokio::test]
async fn second_compaction_does_not_stall_when_old_anchor_would_crowd_out_first_uncovered_message()
{
    let (config, scope) = memory_workspace();
    let memory_store = TestMemoryStore::new();
    memory_store
        .save_summary(
            &scope.workspace_root,
            &KernelSessionSummary {
                version: 2,
                header: crate::KernelArtifactHeader {
                    id: "summary-1".to_string(),
                    session_id: "s1".to_string(),
                    turn_id: None,
                    timestamp: Utc::now(),
                },
                covers_until_seq: 5,
                source_turn_count: 1,
                content: "First summary".to_string(),
                working_memory: Some(crate::KernelWorkingMemory {
                    original_request: Some("R".repeat(300)),
                    ..Default::default()
                }),
            },
        )
        .await
        .expect("seed previous summary");

    let large_user_message = "U".repeat(1_000);
    memory_store.append_prompt_turn(
        "turn-2",
        12,
        vec![(SessionPromptMessageRole::User, large_user_message.clone())],
    );

    let provider = Arc::new(SummaryProvider::new(vec![r#"{
        "mode": "compaction",
        "title": "Advanced under tight budget",
        "working_memory": {
            "original_request": "Updated after large turn"
        },
        "memory_candidates": []
    }"#
    .to_string()]));

    let budget_tokens = 300;
    let report = crate::general_turn::memory_summary::compact_session_memory(
        memory_store.formation(&config, &scope),
        "summary-model",
        provider.clone(),
        MemoryCompactionPolicy::for_compaction()
            .with_compaction_input_budget_tokens(Some(budget_tokens)),
    )
    .await
    .expect("compaction must not stall when first uncovered message fits in total budget");

    assert_eq!(report.request_count, 1);
    assert_eq!(report.covers_until_seq, Some(12));
    {
        let requests = provider
            .requests
            .lock()
            .expect("provider requests mutex should lock");
        let user_prompt = &requests[0].messages[1].content;
        let (before_transcript, transcript_part) = user_prompt
            .split_once("\n\nConversation transcript:\n")
            .expect("compaction prompt must include conversation transcript");
        assert!(
            transcript_part.contains(&large_user_message),
            "compaction prompt must contain the new 1000-char user message"
        );
        let wm_block_tokens = before_transcript
            .split_once("\nPrevious working memory:\n")
            .map(|(_, wm_body)| {
                crate::general_turn::memory_summary::estimate_transcript_tokens(&format!(
                    "\nPrevious working memory:\n{wm_body}"
                ))
            })
            .unwrap_or(0);
        let transcript_tokens =
            crate::general_turn::memory_summary::estimate_transcript_tokens(transcript_part);
        assert!(
            wm_block_tokens + transcript_tokens <= budget_tokens,
            "combined anchor ({wm_block_tokens}) + transcript ({transcript_tokens}) must stay within budget ({budget_tokens})"
        );
    }
    let latest = memory_store
        .load_summaries(&scope.workspace_root, "s1", 1)
        .await
        .expect("load latest summary")
        .pop()
        .expect("latest summary should exist");
    assert_eq!(latest.covers_until_seq, 12);
    std::fs::remove_dir_all(scope.workspace_root).expect("remove workspace");
}
