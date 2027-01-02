//! Simulated-process E2E tests for Stage 1A/1B forms, Stage 3 compaction/usage,
//! Stage 5 V1/V2 steering, and Stage 6 idle `IDENTITY.md` refresh.
use super::*;
use talos_types::{QuestionAnswer, UserFormNumber, UserFormResponse, UserFormValue};

async fn capability_fixture(
    script: &str,
    extra_args: &[&str],
    supports_compaction: bool,
    concurrent_prompts: bool,
) -> Fixture {
    Fixture::with_provider(|home, log, journal| {
        let mut provider = make_provider_with(home, log, journal, script, extra_args, true);
        if supports_compaction {
            provider = provider.supports_compaction();
        }
        if concurrent_prompts {
            provider = provider.supports_concurrent_prompts();
        }
        provider
    })
    .await
}

#[tokio::test]
async fn unadvertised_slash_commands_are_ordinary_turns() {
    for script in ["agent.py", "agy.py"] {
        let fixture = capability_fixture(script, &["--no-compact"], true, false).await;
        let commands = ["/xxx  --flag  \"two words\"", "/compact"];
        for (index, command) in commands.iter().enumerate() {
            fixture
                .run_ok("session-1", &format!("turn-{index}"), command)
                .await;
        }
        let requests = fixture.requests();
        let prompts = prompt_blocks(&requests);
        assert_eq!(prompts.len(), commands.len(), "{script}");
        for (blocks, command) in prompts.iter().zip(commands) {
            // A normal Turn may append workspace context after the user block.
            assert!(blocks[1..].iter().all(|block| {
                block["resource"]["uri"] == "talos-workspace://context"
                    || block["text"]
                        .as_str()
                        .is_some_and(|text| text.trim_start().starts_with("<talos-workspace>"))
            }));
            assert_eq!(blocks[0]["type"], "text");
            assert_eq!(blocks[0]["text"], command, "{script}");
        }
        fixture.shutdown().await;
    }
}

fn pending_action(events: &[AgentEvent]) -> talos_types::PendingUserAction {
    events
        .iter()
        .find_map(|event| match &event.payload {
            AgentEventPayload::WaitingForInput(AgentPendingInput::UserAction { action }) => {
                Some(action.clone())
            }
            _ => None,
        })
        .expect("expected WaitingForInput(UserAction)")
}

fn compact_context(
    session: AgentSessionContext,
    session_id: &str,
    turn_id: &str,
) -> agent_protocol::AgentContext {
    let mut context = run_params(AgentTurnRef::new(session_id, turn_id), "compact").context;
    context.session = session;
    context.session.session_id = session_id.into();
    context.model = None;
    context.model_selection.model_ref.provider = "fixture".into();
    context.model_selection.agent_options = Some(BTreeMap::new());
    context.model_selection.model_ref.id = "opaque-small".into();
    context.permission_mode = None;
    context
}

async fn run_compaction(
    harness: &dyn AgentHarness,
    session: AgentSessionContext,
    session_id: &str,
    turn_id: &str,
) -> (Vec<AgentEvent>, AgentRunSettlement) {
    let context = compact_context(session, session_id, turn_id);
    tokio::time::timeout(Duration::from_secs(20), async {
        let mut execution = harness.compact_session(context).await.unwrap();
        let mut events = execution.admission.events;
        execution.admission.permit.consume().await.unwrap();
        while let Some(event) = execution.events.recv().await {
            events.push(event);
        }
        let settlement = execution.settlement.recv().await.unwrap();
        let event = match &settlement {
            AgentRunSettlement::WaitingForInput { event, .. }
            | AgentRunSettlement::Finished { event, .. } => event,
        };
        events.push(event.clone());
        (events, settlement)
    })
    .await
    .expect("compaction must terminate")
}

#[tokio::test]
async fn v2_and_v1_multi_field_form_submit_and_cancel_roundtrip() {
    for (script, prefix) in [("agent.py", "multi-form:"), ("agy.py", "v1-form:")] {
        let fixture = capability_fixture(script, &[], true, false).await;
        let harness = fixture.harness.as_ref();

        // Submit multi-field form
        let mut params = fixture.params("session-1", "form-submit", "multi-form");
        let (events, settlement) = invoke(harness, params.clone()).await;
        assert!(
            matches!(settlement, AgentRunSettlement::WaitingForInput { .. }),
            "unexpected settlement for {script}: {settlement:?}"
        );
        let action = pending_action(&events);
        let talos_types::UserActionParams::Form(form) = &action.params else {
            panic!("expected UserActionParams::Form, got {:?}", action.params);
        };
        assert!(!form.fields.is_empty());

        let mut values = BTreeMap::new();
        if script == "agent.py" {
            values.insert("name".into(), UserFormValue::Text("alpha".into()));
            values.insert(
                "port".into(),
                UserFormValue::Number(UserFormNumber::new(443.0).unwrap()),
            );
            values.insert(
                "rate".into(),
                UserFormValue::Number(UserFormNumber::new(0.5).unwrap()),
            );
            values.insert("tls".into(), UserFormValue::Boolean(true));
            values.insert("scopes".into(), UserFormValue::Multi(vec!["read".into()]));
        } else {
            values.insert("email".into(), UserFormValue::Text("ops@talos.dev".into()));
            values.insert(
                "count".into(),
                UserFormValue::Number(UserFormNumber::new(2.0).unwrap()),
            );
            values.insert("agree".into(), UserFormValue::Boolean(true));
            values.insert("tags".into(), UserFormValue::Multi(vec!["a".into()]));
        }
        params.intent = agent_protocol::AgentRunIntent::RespondUserAction;
        params.input.message_id = "reply-submit".into();
        params.input.blocks = vec![block(AgentUserContent::UserActionResponse {
            action_id: action.action_id,
            response: UserActionResponse::Form(UserFormResponse::Submitted { values }),
        })];
        let (events, settlement) = invoke(harness, params).await;
        finished(settlement);
        assert!(events.iter().any(|e| matches!(
            &e.payload,
            AgentEventPayload::MessageCompleted(m) if text(m).starts_with(prefix) && !text(m).ends_with("cancel")
        )));

        // Cancel multi-field form
        let mut cancel_params = fixture.params("session-1", "form-cancel", "multi-form");
        let (events, settlement) = invoke(harness, cancel_params.clone()).await;
        assert!(matches!(
            settlement,
            AgentRunSettlement::WaitingForInput { .. }
        ));
        let action = pending_action(&events);
        cancel_params.intent = agent_protocol::AgentRunIntent::RespondUserAction;
        cancel_params.input.message_id = "reply-cancel".into();
        cancel_params.input.blocks = vec![block(AgentUserContent::UserActionResponse {
            action_id: action.action_id,
            response: UserActionResponse::Form(UserFormResponse::Cancelled),
        })];
        let (events, settlement) = invoke(harness, cancel_params).await;
        finished(settlement);
        assert!(events.iter().any(|e| matches!(
            &e.payload,
            AgentEventPayload::MessageCompleted(m) if text(m) == format!("{prefix}cancel")
        )));

        harness.shutdown(Duration::from_secs(5)).await.unwrap();
    }
}

#[tokio::test]
async fn v2_and_v1_one_question_plus_custom_answer_maps_to_question() {
    for (script, prefix) in [("agent.py", "ask-custom:"), ("agy.py", "v1-ask:")] {
        let fixture = capability_fixture(script, &[], false, false).await;
        let harness = fixture.harness.as_ref();

        for (turn, answer, expected_key) in [
            (
                "ask-opt",
                QuestionAnswer::SelectedOption {
                    option_id: "eu".into(),
                },
                "\"answer\":\"eu\"",
            ),
            (
                "ask-free",
                QuestionAnswer::FreeForm {
                    text: "ap-south".into(),
                },
                "\"custom_answer\":\"ap-south\"",
            ),
        ] {
            let mut params = fixture.params("session-1", turn, "ask-custom");
            let (events, settlement) = invoke(harness, params.clone()).await;
            assert!(matches!(
                settlement,
                AgentRunSettlement::WaitingForInput { .. }
            ));
            let action = pending_action(&events);
            assert!(matches!(
                action.params,
                talos_types::UserActionParams::Question(_)
            ));
            params.intent = agent_protocol::AgentRunIntent::RespondUserAction;
            params.input.message_id = format!("{turn}-reply");
            params.input.blocks = vec![block(AgentUserContent::UserActionResponse {
                action_id: action.action_id,
                response: UserActionResponse::Question(answer),
            })];
            let (events, settlement) = invoke(harness, params).await;
            finished(settlement);
            assert!(events.iter().any(|e| matches!(
                &e.payload,
                AgentEventPayload::MessageCompleted(m)
                    if text(m).starts_with(prefix) && text(m).contains(expected_key)
            )));
        }

        harness.shutdown(Duration::from_secs(5)).await.unwrap();
    }
}

#[tokio::test]
async fn v2_and_v1_usage_update_and_compaction_lifecycle_and_rejection() {
    for (script, expected_used, expected_size) in [("agent.py", 500, 10_000), ("agy.py", 400, 8000)]
    {
        let fixture = capability_fixture(script, &[], true, false).await;
        let harness = fixture.harness.as_ref();

        let p1 = fixture.params("session-1", "t1", "usage-turn");
        let id1 = p1.context.identity();
        finished(invoke(harness, p1).await.1);
        let m1 = fixture.journal.history_metrics(&id1).await.unwrap();
        let ctx1 = m1.context.expect("context usage from UsageUpdate");
        assert_eq!(ctx1.context_window_tokens, 8000);
        assert!(ctx1.used_tokens > 0);

        let (events, settlement) =
            run_compaction(harness, fixture.session.clone(), "session-1", "t-compact").await;
        finished(settlement);
        assert!(events.iter().any(|e| matches!(
            &e.payload,
            AgentEventPayload::MessageCompleted(m)
                if m.blocks.iter().any(|b| matches!(
                    &b.content,
                    AgentMessageBlockContent::ContextCompaction(c)
                        if c.outcome == Some(talos_types::ContextCompactionOutcome::Applied)
                ))
        )));
        let metrics = fixture
            .journal
            .history_metrics(&AgentTurnRef::new("session-1", "t-compact"))
            .await
            .unwrap();
        let ctx2 = metrics.context.expect("context usage after compaction");
        assert_eq!(ctx2.used_tokens, expected_used);
        assert_eq!(ctx2.context_window_tokens, expected_size);
        harness.shutdown(Duration::from_secs(5)).await.unwrap();
    }

    // Disabled profile is rejected statically before execution admission or adapter spawn.
    let disabled = capability_fixture("agent.py", &[], false, false).await;
    let err = disabled
        .harness
        .compact_session(compact_context(
            disabled.session.clone(),
            "session-1",
            "t-compact-disabled",
        ))
        .await
        .err()
        .expect("static capability check must reject disabled compaction before admission");
    assert!(err.is_code(ErrorCode::InvalidRequest));
    assert!(disabled.requests().is_empty());
    disabled.shutdown().await;

    // Enabled profile still enforces live available_commands check per session.
    for (script, args) in [
        ("agy.py", &["--no-compact"][..]),
        ("agent.py", &["--no-compact"][..]),
    ] {
        let fixture = capability_fixture(script, args, true, false).await;
        let harness = fixture.harness.as_ref();
        finished(
            invoke(harness, fixture.params("session-1", "t1", "fast"))
                .await
                .1,
        );
        let (_, settlement) =
            run_compaction(harness, fixture.session.clone(), "session-1", "t-compact").await;
        assert!(
            matches!(settlement, AgentRunSettlement::Finished { result: Err(e), .. } if e.is_code(ErrorCode::InvalidRequest))
        );
        // Never send "/compact" as plain chat input when unsupported.
        let requests = fixture.requests();
        assert!(!prompt_blocks(&requests)
            .iter()
            .any(|blocks| { blocks.iter().any(|b| b["text"] == "/compact") }));
        fixture.shutdown().await;
    }
}

#[tokio::test]
async fn v1_concurrent_steering_settles_only_after_all_in_flight_prompts_end() {
    let fixture = capability_fixture("agy.py", &[], true, true).await;
    let harness = fixture.harness.as_ref();
    let catalog = harness
        .model_catalog(fixture.session.workspace.clone(), false)
        .await
        .unwrap()
        .unwrap();
    assert!(catalog.agent_capabilities.unwrap().dynamic_input);

    // 1. Successful V1 concurrent steering without resending workspace context.
    let params = fixture.params("session-1", "t-steer", "steer-v1");
    let identity = params.context.identity();
    let mut execution = harness.start(params).await.unwrap();
    execution.admission.permit.consume().await.unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(event) = execution.events.recv().await {
            if matches!(event.payload, AgentEventPayload::MessageBlockStarted(_)) {
                break;
            }
        }
    })
    .await
    .unwrap();

    let mut input = input_params(&identity, "steer-msg");
    input.input.blocks = vec![block(AgentUserContent::Text {
        text: "steer-ok".into(),
    })];
    let admitted = harness.submit_input(input).await.unwrap();
    admitted.permit.consume().await.unwrap();

    while execution.events.recv().await.is_some() {}
    finished(execution.settlement.recv().await.unwrap());

    let history = fixture
        .journal
        .history_messages(&identity, None, 20, 1_000_000)
        .await
        .unwrap();
    let agent_reply: String = history
        .messages
        .iter()
        .filter(|m| m.role == AgentMessageRole::Agent)
        .map(text)
        .collect();
    assert_eq!(agent_reply, "steer-v1|v1-steered");

    let requests = fixture.requests();
    let prompts = prompt_blocks(&requests);
    assert_eq!(prompts.len(), 2);
    assert_eq!(prompts[1].len(), 1);

    // 2. V1 steering wire error surfaces as Turn failure.
    let err_params = fixture.params("session-1", "t-steer-err", "steer-v1");
    let err_id = err_params.context.identity();
    let mut err_exec = harness.start(err_params).await.unwrap();
    err_exec.admission.permit.consume().await.unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(event) = err_exec.events.recv().await {
            if matches!(event.payload, AgentEventPayload::MessageBlockStarted(_)) {
                break;
            }
        }
    })
    .await
    .unwrap();
    let mut err_input = input_params(&err_id, "steer-err-msg");
    err_input.input.blocks = vec![block(AgentUserContent::Text {
        text: "steer-error".into(),
    })];
    let admitted_err = harness.submit_input(err_input).await.unwrap();
    admitted_err.permit.consume().await.unwrap();
    while err_exec.events.recv().await.is_some() {}
    assert!(matches!(
        err_exec.settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Err(_), .. }
    ));

    // 3. V1 cancel during concurrent steering drains cleanly and leaves session usable.
    let cancel_params = fixture.params("session-1", "t-steer-cancel", "steer-race-v1");
    let cancel_id = cancel_params.context.identity();
    let mut cancel_exec = harness.start(cancel_params).await.unwrap();
    cancel_exec.admission.permit.consume().await.unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(event) = cancel_exec.events.recv().await {
            if matches!(event.payload, AgentEventPayload::MessageBlockStarted(_)) {
                break;
            }
        }
    })
    .await
    .unwrap();
    let mut race_input = input_params(&cancel_id, "steer-race-msg");
    race_input.input.blocks = vec![block(AgentUserContent::Text {
        text: "steer-race-v1".into(),
    })];
    let admitted_race = harness.submit_input(race_input).await.unwrap();
    admitted_race.permit.consume().await.unwrap();
    assert_eq!(
        harness
            .interrupt(AgentInterruptParams {
                provider_kind: talos_types::AgentProviderKind::Kernel,
                bound_agent_id: Some(TEST_AGENT_ID.into()),
                identity: cancel_id,
            })
            .await
            .unwrap(),
        AgentInterruptOutcome::Cancelled
    );
    while cancel_exec.events.recv().await.is_some() {}
    assert!(matches!(
        cancel_exec.settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished {
            result: Err(e),
            ..
        } if e.is_code(ErrorCode::Cancelled)
    ));
    finished(
        invoke(
            harness,
            fixture.params("session-1", "after-v1-steer", "fast"),
        )
        .await
        .1,
    );

    // 4. V1 race-to-idle: steering after settlement is rejected cleanly and session stays usable.
    let idle_race = fixture.params("session-1", "t-v1-idle-race", "steer-v1");
    let idle_race_id = idle_race.context.identity();
    let mut idle_exec = harness.start(idle_race).await.unwrap();
    idle_exec.admission.permit.consume().await.unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(event) = idle_exec.events.recv().await {
            if matches!(event.payload, AgentEventPayload::MessageBlockStarted(_)) {
                break;
            }
        }
    })
    .await
    .unwrap();
    fixture.signal("release-v1").await;
    while idle_exec.events.recv().await.is_some() {}
    finished(idle_exec.settlement.recv().await.unwrap());
    let mut late_input = input_params(&idle_race_id, "late-v1-steer");
    late_input.input.blocks = vec![block(AgentUserContent::Text {
        text: "steer-ok".into(),
    })];
    let late_rejected = match harness.submit_input(late_input).await {
        Err(_) => true,
        Ok(admitted) => admitted.permit.consume().await.is_err(),
    };
    assert!(late_rejected);
    finished(
        invoke(
            harness,
            fixture.params("session-1", "after-v1-idle-race", "fast"),
        )
        .await
        .1,
    );

    harness.shutdown(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn v2_steering_ordering_cancel_and_settlement_race_regression() {
    let fixture = capability_fixture("agent.py", &[], true, false).await;
    let harness = fixture.harness.as_ref();

    // 1. V2 steering ordering
    let p1 = fixture.params("session-1", "v2-order", "steer-hold");
    let id1 = p1.context.identity();
    let mut ex1 = harness.start(p1).await.unwrap();
    ex1.admission.permit.consume().await.unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(event) = ex1.events.recv().await {
            if matches!(event.payload, AgentEventPayload::MessageBlockStarted(_)) {
                break;
            }
        }
    })
    .await
    .unwrap();
    let mut in1 = input_params(&id1, "v2-steer-1");
    in1.input.blocks = vec![block(AgentUserContent::Text {
        text: "steer-finish".into(),
    })];
    harness
        .submit_input(in1)
        .await
        .unwrap()
        .permit
        .consume()
        .await
        .unwrap();
    while ex1.events.recv().await.is_some() {}
    finished(ex1.settlement.recv().await.unwrap());

    // 2. V2 settlement-vs-input race (first Idle arrives before steering PromptResponse)
    let p2 = fixture.params("session-1", "v2-race", "steer-race-hold");
    let id2 = p2.context.identity();
    let mut ex2 = harness.start(p2).await.unwrap();
    ex2.admission.permit.consume().await.unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(event) = ex2.events.recv().await {
            if matches!(event.payload, AgentEventPayload::MessageBlockStarted(_)) {
                break;
            }
        }
    })
    .await
    .unwrap();
    let mut in2 = input_params(&id2, "v2-steer-race");
    in2.input.blocks = vec![block(AgentUserContent::Text {
        text: "steer-race-input".into(),
    })];
    harness
        .submit_input(in2)
        .await
        .unwrap()
        .permit
        .consume()
        .await
        .unwrap();
    while ex2.events.recv().await.is_some() {}
    finished(ex2.settlement.recv().await.unwrap());
    let history = fixture
        .journal
        .history_messages(&id2, None, 20, 1_000_000)
        .await
        .unwrap();
    assert!(history
        .messages
        .iter()
        .any(|m| m.role == AgentMessageRole::Agent && text(m).contains("race-steered")));

    // 3. Cancel while steering
    let p3 = fixture.params("session-1", "v2-cancel", "steer-hold");
    let id3 = p3.context.identity();
    let mut ex3 = harness.start(p3).await.unwrap();
    ex3.admission.permit.consume().await.unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(event) = ex3.events.recv().await {
            if matches!(event.payload, AgentEventPayload::MessageBlockStarted(_)) {
                break;
            }
        }
    })
    .await
    .unwrap();
    let mut in3 = input_params(&id3, "v2-steer-cancel");
    in3.input.blocks = vec![block(AgentUserContent::Text {
        text: "steer-cancel".into(),
    })];
    harness
        .submit_input(in3)
        .await
        .unwrap()
        .permit
        .consume()
        .await
        .unwrap();
    assert_eq!(
        harness
            .interrupt(AgentInterruptParams {
                provider_kind: talos_types::AgentProviderKind::Kernel,
                bound_agent_id: Some(TEST_AGENT_ID.into()),
                identity: id3,
            })
            .await
            .unwrap(),
        AgentInterruptOutcome::Cancelled
    );
    while ex3.events.recv().await.is_some() {}
    assert!(matches!(
        ex3.settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Err(e), .. } if e.is_code(ErrorCode::Cancelled)
    ));

    harness.shutdown(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn idle_identity_md_refresh_reopens_with_updated_system_prompt_only_when_work_is_idle() {
    let fixture = capability_fixture("agent.py", &[], true, false).await;
    let harness = fixture.harness.as_ref();

    // Initial Turn uses initial IDENTITY.md
    finished(
        invoke(harness, fixture.params("session-1", "t1", "fast"))
            .await
            .1,
    );

    // Edit IDENTITY.md while foreground and background work are idle
    tokio::fs::write(
        fixture.session.workspace.root.join("IDENTITY.md"),
        "Updated fixture identity v2.",
    )
    .await
    .unwrap();
    finished(
        invoke(harness, fixture.params("session-1", "t2", "fast"))
            .await
            .1,
    );

    let calls = fixture.requests();
    assert!(calls.iter().any(|c| c["method"] == "session/close"));
    let resumed_with_v2 = calls.iter().any(|c| {
        c["method"] == "session/resume"
            && c["params"]["systemPrompt"]["content"][0]["text"]
                .as_str()
                .is_some_and(|s| s.contains("Updated fixture identity v2."))
    });
    assert!(
        resumed_with_v2,
        "expected session/resume with updated IDENTITY.md: {calls:?}"
    );

    // Now start background work and verify editing IDENTITY.md does NOT close/interrupt active background work.
    finished(
        invoke(harness, fixture.params("session-1", "t3", "background"))
            .await
            .1,
    );
    let close_count_before = fixture
        .requests()
        .iter()
        .filter(|c| c["method"] == "session/close")
        .count();
    tokio::fs::write(
        fixture.session.workspace.root.join("IDENTITY.md"),
        "Updated fixture identity v3 during background.",
    )
    .await
    .unwrap();
    finished(
        invoke(harness, fixture.params("session-1", "t4", "fast"))
            .await
            .1,
    );
    let close_count_after = fixture
        .requests()
        .iter()
        .filter(|c| c["method"] == "session/close")
        .count();
    assert_eq!(close_count_before, close_count_after);

    // Background work completed with `background: []` at the end of t4.
    // The next idle Turn (t5) must still detect the deferred v3 edit and refresh.
    finished(
        invoke(harness, fixture.params("session-1", "t5", "fast"))
            .await
            .1,
    );
    let calls_after_t5 = fixture.requests();
    assert_eq!(
        calls_after_t5
            .iter()
            .filter(|c| c["method"] == "session/close")
            .count(),
        close_count_after + 1,
    );
    let resumed_with_v3 = calls_after_t5.iter().any(|c| {
        c["method"] == "session/resume"
            && c["params"]["systemPrompt"]["content"][0]["text"]
                .as_str()
                .is_some_and(|s| s.contains("Updated fixture identity v3 during background."))
    });
    assert!(
        resumed_with_v3,
        "expected session/resume with deferred IDENTITY.md v3 after background ended: {calls_after_t5:?}"
    );

    harness.shutdown(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn model_catalog_isolates_and_caches_per_model_reasoning_across_set_option() {
    let fixture = capability_fixture("agent.py", &[], true, false).await;
    let harness = fixture.harness.as_ref();

    let initial = harness
        .model_catalog(fixture.session.workspace.clone(), false)
        .await
        .unwrap()
        .unwrap();
    let small = initial
        .models
        .iter()
        .find(|m| m.model.id == "opaque-small")
        .unwrap();
    let large = initial
        .models
        .iter()
        .find(|m| m.model.id == "opaque-large")
        .unwrap();
    assert!(small.model.reasoning);
    assert!(!large.model.reasoning);
    assert_eq!(
        large.reasoning_reset,
        Some(talos_types::ReasoningReset::Inherit)
    );

    let mut switch = fixture.params("session-1", "t-switch", "fast");
    switch.context.model_selection.model_ref.id = "opaque-large".into();
    finished(invoke(harness, switch).await.1);

    let updated = harness
        .model_catalog(fixture.session.workspace.clone(), false)
        .await
        .unwrap()
        .unwrap();
    let large_after = updated
        .models
        .iter()
        .find(|m| m.model.id == "opaque-large")
        .unwrap();
    assert!(large_after.model.reasoning);
    assert!(!large_after
        .model
        .reasoning_efforts
        .as_deref()
        .unwrap_or_default()
        .is_empty());

    harness.shutdown(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn cold_refresh_preserves_missing_observations_and_replaces_verified_ones() {
    use talos_types::{ModelListResponse, ReasoningEffort};

    let args = &["--partial-probe"];
    let mut fixture = capability_fixture("agent.py", args, true, false).await;
    fn efforts(catalog: &ModelListResponse) -> Option<&[ReasoningEffort]> {
        catalog
            .models
            .iter()
            .find(|info| info.model.id == "opaque-large")
            .unwrap()
            .model
            .reasoning_efforts
            .as_deref()
    }

    // Discover the snapshot path without warming the inactive model's cache entry.
    let mut seed = fixture
        .harness
        .model_catalog(fixture.session.workspace.clone(), false)
        .await
        .unwrap()
        .unwrap();
    // Catalog discovery can return before the background probe finishes shutting down.
    wait_for_exit(&fixture, 1).await;
    let path = std::fs::read_dir(fixture._home.path().join("native-bindings/acp/fixture"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let previous = seed
        .models
        .iter_mut()
        .find(|info| info.model.id == "opaque-large")
        .unwrap();
    previous.model.reasoning = true;
    previous.model.reasoning_efforts = Some(vec![ReasoningEffort::High]);
    previous.selection_capabilities = previous.model.selection_capabilities();
    previous.selection_capabilities.default_reasoning_effort = None;
    seed.refreshed_at = Some(0);
    talos_fs::write_json_pretty(&path, &seed).unwrap();

    // Recreate the provider so the first refresh must hydrate from the disk snapshot.
    fixture.shutdown().await;
    let provider = make_provider_with(
        fixture._home.path(),
        &fixture.log,
        fixture.journal.clone(),
        "agent.py",
        args,
        true,
    )
    .supports_compaction();
    fixture.harness = bind_harness_for_test(
        fixture.session.provider_kind,
        fixture.session.bound_agent_id.as_deref(),
        provider,
        fixture.journal.clone(),
    );
    let catalog = |refresh| {
        fixture
            .harness
            .model_catalog(fixture.session.workspace.clone(), refresh)
    };
    let refreshed = catalog(true).await.unwrap().unwrap();
    assert_ne!(refreshed.refreshed_at, seed.refreshed_at);
    assert_eq!(efforts(&refreshed), efforts(&seed));
    let saved: ModelListResponse = talos_fs::read_json(&path).unwrap();
    assert_eq!(saved, refreshed);

    let updated = catalog(true).await.unwrap().unwrap();
    assert_eq!(
        efforts(&updated).unwrap(),
        &[
            ReasoningEffort::Light,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ]
    );
    let cleared = catalog(true).await.unwrap().unwrap();
    assert_eq!(efforts(&cleared).unwrap(), &[]);
    fixture.shutdown().await;
}

#[tokio::test]
async fn acp_failure_after_tools_records_private_diagnostics_and_redacts_public() {
    let fixture = Fixture::new().await;
    let params = fixture.params("session-1", "fail-tools", "fail-after-tools");
    let identity = params.context.identity();
    let (_, settlement) = invoke(fixture.harness.as_ref(), params).await;
    let AgentRunSettlement::Finished { result, .. } = settlement else {
        panic!("expected finished settlement");
    };
    let error = result.unwrap_err();
    let diag = error.diagnostic_message();
    let source = std::error::Error::source(&error)
        .expect("typed error source")
        .to_string();
    assert!(diag.contains("tool_call_count=2"), "{diag}");
    assert!(diag.contains("last_tool_call=message_id="), "{diag}");
    assert!(
        diag.contains("kind=Some(Execute) status=Some(Failed)"),
        "{diag}"
    );
    assert!(source.contains("Internal error"), "{source}");
    assert!(!diag.contains("SECRET_MARKER"), "{diag}");
    assert!(!source.contains("SECRET_MARKER"), "{source}");
    assert!(!diag.contains("a-second"), "{diag}");

    let stored = fixture.journal.turn_events(&identity).await.unwrap();
    let AgentEventPayload::TurnFailed(failure) = &stored.last().unwrap().payload else {
        panic!("expected TurnFailed");
    };
    assert_eq!(failure.error, error.to_api_error());
    assert_eq!(failure.error.code, ErrorCode::InternalError);
    assert_eq!(
        failure.error.message,
        "ACP Agent reported execution failure"
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn acp_v2_rejected_steering_redacts_public_error_and_retains_private_diagnostics() {
    let fixture = capability_fixture("agent.py", &[], true, false).await;
    let harness = fixture.harness.as_ref();
    let params = fixture.params("session-1", "steer-reject", "steer-hold");
    let identity = params.context.identity();
    let mut execution = harness.start(params).await.unwrap();
    execution.admission.permit.consume().await.unwrap();
    wait_block_started(&mut execution.events, "steer-hold").await;

    let mut steer = input_params(&identity, "steer-reject-input");
    steer.input.blocks = vec![block(AgentUserContent::Text {
        text: "reject".into(),
    })];
    harness
        .submit_input(steer)
        .await
        .unwrap()
        .permit
        .consume()
        .await
        .unwrap();
    let error = tokio::time::timeout(
        Duration::from_secs(10),
        drain_finished(execution.events, execution.settlement),
    )
    .await
    .unwrap()
    .unwrap_err();
    let diag = error.diagnostic_message();
    let source = std::error::Error::source(&error)
        .expect("typed SDK error source")
        .to_string();
    assert!(
        diag.contains("tool_call_count=0 last_tool_call=none"),
        "{diag}"
    );
    assert!(source.contains("Invalid params"), "{source}");
    assert!(!diag.contains("Prompt rejected"), "{diag}");
    assert!(!source.contains("Prompt rejected"), "{source}");

    let stored = fixture.journal.turn_events(&identity).await.unwrap();
    let AgentEventPayload::TurnFailed(failure) = &stored.last().unwrap().payload else {
        panic!("expected TurnFailed");
    };
    assert_eq!(failure.error, error.to_api_error());
    assert_eq!(failure.error.code, ErrorCode::InvalidRequest);
    assert_eq!(failure.error.message, "ACP Agent operation failed");
    fixture.shutdown().await;
}

#[tokio::test]
async fn acp_turn_setup_sdk_error_redacts_public_error_and_retains_private_diagnostics() {
    let fixture = capability_fixture("agent.py", &["--fail-new"], false, false).await;
    let params = fixture.params("session-1", "setup-fail", "fast");
    let identity = params.context.identity();
    let (_, settlement) = invoke(fixture.harness.as_ref(), params).await;
    let AgentRunSettlement::Finished { result, .. } = settlement else {
        panic!("expected finished settlement");
    };
    let error = result.unwrap_err();
    let diag = error.diagnostic_message();
    let source = std::error::Error::source(&error)
        .expect("typed SDK error source")
        .to_string();
    assert!(
        diag.contains("tool_call_count=0 last_tool_call=none"),
        "{diag}"
    );
    assert!(source.contains("Internal error"), "{source}");
    assert!(!diag.contains("SECRET_MARKER"), "{diag}");
    assert!(!source.contains("SECRET_MARKER"), "{source}");

    let stored = fixture.journal.turn_events(&identity).await.unwrap();
    let AgentEventPayload::TurnFailed(failure) = &stored.last().unwrap().payload else {
        panic!("expected TurnFailed");
    };
    assert_eq!(failure.error, error.to_api_error());
    assert_eq!(failure.error.code, ErrorCode::ProviderUnavailable);
    assert_eq!(failure.error.message, "ACP Agent operation failed");
    fixture.shutdown().await;
}

#[tokio::test]
async fn cold_primary_compaction_restores_restrictive_mode_before_prompt() {
    let provider = |home: &Path, log: &Path, store| {
        make_provider(home, log, store, "agent.py")
            .supports_compaction()
            .with_primary_modes(&["default"])
    };
    let mut fixture = Fixture::with_provider(provider).await;
    fixture.session.session_kind = talos_types::SessionKind::Primary;
    register_agent_roots(
        &fixture._home.path().join("execution.sqlite"),
        "user-1",
        TEST_AGENT_ID,
        "session-1",
        None,
    )
    .await;
    fixture.run_ok("session-1", "t1", "fast").await;
    fixture.shutdown().await;

    // The adapter retained a more permissive mode outside the Talos process.
    let saved = fixture.log.with_extension("native-1.json");
    let mut native: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&saved).unwrap()).unwrap();
    native["mode"] = "auto".into();
    std::fs::write(saved, serde_json::to_vec(&native).unwrap()).unwrap();
    let harness = bind_harness_for_test(
        fixture.session.provider_kind,
        Some(TEST_AGENT_ID),
        provider(fixture._home.path(), &fixture.log, fixture.journal.clone()),
        fixture.journal.clone(),
    );
    let (_, settlement) =
        run_compaction(harness.as_ref(), fixture.session.clone(), "session-1", "t2").await;
    finished(settlement);
    let calls = fixture.requests();
    let resume = calls
        .iter()
        .position(|c| c["method"] == "session/resume")
        .unwrap();
    let compact = calls
        .iter()
        .position(|c| {
            c["method"] == "session/prompt" && c["params"]["prompt"][0]["text"] == "/compact"
        })
        .unwrap();
    assert!(calls[resume..compact]
        .iter()
        .any(|c| c["method"] == "session/set_config_option"
            && c["params"]["configId"] == "mode"
            && c["params"]["value"] == "default"));
    shutdown_harness(harness.as_ref()).await;
}

#[tokio::test]
async fn codex_active_writer_blocks_only_the_bound_thread_until_manual_retry() {
    let mut fixture = Fixture::new().await;
    fixture.shutdown().await;
    fixture.session.provider_kind = talos_types::AgentProviderKind::Codex;
    fixture.harness = fixture.reopen();
    fixture.run_ok("session-1", "seed", "fast").await;
    fixture.shutdown().await;

    let saved = fixture.log.with_extension("native-1.json");
    let set_blocked = |blocked: bool| {
        let mut native: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&saved).unwrap()).unwrap();
        native["writerBlocked"] = blocked.into();
        std::fs::write(&saved, serde_json::to_vec(&native).unwrap()).unwrap();
    };
    set_blocked(true);
    fixture.harness = fixture.reopen();
    let params = fixture.params("session-1", "blocked", "fast");
    let identity = params.context.identity();
    let (live, settlement) = invoke(fixture.harness.as_ref(), params).await;
    let AgentRunSettlement::Finished { result, .. } = settlement else {
        panic!("expected finished settlement");
    };
    let error = result.unwrap_err();
    assert!(std::error::Error::source(&error).is_none());
    assert!(error
        .diagnostic_message()
        .contains("tool_call_count=0 last_tool_call=none"));
    let public = error.to_api_error();
    assert_eq!(public.code, ErrorCode::Conflict);
    assert_eq!(
        public.localization,
        Some(talos_error::ErrorLocalization::CodexThreadActiveWriter)
    );
    let stored = fixture.journal.turn_events(&identity).await.unwrap();
    for events in [&live, &stored] {
        let AgentEventPayload::TurnFailed(failure) = &events.last().unwrap().payload else {
            panic!("expected TurnFailed");
        };
        assert_eq!(failure.error, public);
        assert!(!failure.retryable);
        for secret in ["SECRET_MARKER", "native-1"] {
            assert!(!format!("{error:?} {failure:?}").contains(secret));
        }
    }
    fixture.assert_method_counts(&[
        ("session/new", 1),
        ("session/resume", 1),
        ("session/prompt", 1),
    ]);
    fixture.run_ok("session-2", "other", "fast").await;
    set_blocked(false);
    fixture.run_ok("session-1", "manual", "fast").await;
    fixture.assert_method_counts(&[
        ("session/new", 2),
        ("session/resume", 2),
        ("session/prompt", 3),
    ]);
    let calls = fixture.requests();
    let last = calls
        .iter()
        .rev()
        .find(|c| c["method"] == "session/prompt")
        .unwrap();
    assert_eq!(last["params"]["sessionId"], "native-1");
    fixture.shutdown().await;
}
