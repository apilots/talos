//! Core lifecycle, role cardinality, `@mention` wakeup, coalescing, and Verifier defect-loop tests.

use talos_agent_api::{SystemNoticeContent, TimelineEventPayload};
use talos_error::ErrorCode;
use talos_types::{
    SwarmBoardListRequest, SwarmBoardPostArgs, SwarmBoardPostKind, SwarmBoardPostOutcome,
    SwarmBoardReadArgs, SwarmCheckEvidence, SwarmConfirmRequest, SwarmControlResult, SwarmEvidence,
    SwarmGetRequest, SwarmListRequest, SwarmManagementAction, SwarmMemberActivityState,
    SwarmMemberRole, SwarmStartRequest, SwarmStatus, SwarmToolRole, SwarmWorkspaceMode,
};

use super::test_fixture::{sample_plan_action, tool_req, SwarmTestFixture};
use crate::Actor;
use talos_agent_swarm::MAX_BOARD_INJECTION_BYTES;

fn add_action(
    name: &str,
    role: Option<SwarmMemberRole>,
    workspace_mode: Option<SwarmWorkspaceMode>,
    owned_paths: Vec<String>,
    brief: &str,
) -> SwarmManagementAction {
    SwarmManagementAction::Add {
        name: name.into(),
        count: None,
        role,
        model_selection: None,
        workspace_mode,
        owned_paths,
        exclusions: vec!["Cargo.lock".into()],
        dependencies: vec![],
        dod: vec!["Unit tests pass".into()],
        checks: vec!["just test".into()],
        brief: brief.into(),
    }
}

#[tokio::test]
async fn swarm_lookup_is_bound_to_its_coordinator_session() {
    let f = SwarmTestFixture::new().await;
    let alice = Actor::regular("alice");
    f.create_primary_session(&alice, "coord-1").await;
    f.create_primary_session(&alice, "coord-2").await;
    let started = f
        .service
        .start_swarm(
            &alice,
            SwarmStartRequest {
                coordinator_session_id: "coord-1".into(),
                client_request_id: "session-bound".into(),
                title: None,
                objective: "Check session binding".into(),
                max_concurrency: None,
                budget: None,
            },
        )
        .await
        .unwrap();
    let swarm_id = started.swarm.swarm_id;
    let err = f
        .service
        .get_swarm(
            &alice,
            SwarmGetRequest {
                coordinator_session_id: "coord-2".into(),
                swarm_id: swarm_id.clone(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.error_code(), ErrorCode::ResourceNotFound);
    let matching = f
        .service
        .get_swarm(
            &alice,
            SwarmGetRequest {
                coordinator_session_id: "coord-1".into(),
                swarm_id: swarm_id.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(matching.swarm.swarm_id, swarm_id);
}

#[tokio::test]
async fn plan_preview_latch_role_cardinality_visibility_and_swarm_cards() {
    let f = SwarmTestFixture::new().await;
    let alice = Actor::regular("alice");
    f.create_primary_session(&alice, "coord-1").await;

    assert_eq!(
        f.service.swarm_tool_role("coord-1").await.unwrap(),
        SwarmToolRole::Hidden
    );

    // Start swarm on a 0-turn primary session -> PendingConfirmation + SwarmCard notice.
    let started = f
        .service
        .start_swarm(
            &alice,
            SwarmStartRequest {
                coordinator_session_id: "coord-1".into(),
                client_request_id: "req-start-1".into(),
                title: Some("Auth Refactor".into()),
                objective: "Split auth and verify".into(),
                max_concurrency: Some(3),
                budget: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(started.swarm.status, SwarmStatus::PendingConfirmation);
    assert!(!started.swarm.plan_confirmed);
    assert_eq!(
        f.service.swarm_tool_role("coord-1").await.unwrap(),
        SwarmToolRole::Coordinator
    );

    // Idempotent start replay returns same swarm; conflicting client_request_id returns Conflict.
    let replay = f
        .service
        .start_swarm(
            &alice,
            SwarmStartRequest {
                coordinator_session_id: "coord-1".into(),
                client_request_id: "req-start-1".into(),
                title: Some("Auth Refactor".into()),
                objective: "Split auth and verify".into(),
                max_concurrency: Some(3),
                budget: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(replay.swarm.swarm_id, started.swarm.swarm_id);

    let dup_err = f
        .service
        .start_swarm(
            &alice,
            SwarmStartRequest {
                coordinator_session_id: "coord-1".into(),
                client_request_id: "req-start-2".into(),
                title: None,
                objective: "Another".into(),
                max_concurrency: None,
                budget: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(dup_err.error_code(), ErrorCode::Conflict);

    // Confirm BEFORE PlanPreview must fail with Conflict.
    let confirm_early = f
        .service
        .confirm_swarm(
            &alice,
            SwarmConfirmRequest {
                coordinator_session_id: "coord-1".into(),
                swarm_id: started.swarm.swarm_id.clone(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(confirm_early.error_code(), ErrorCode::Conflict);

    // Coordinator turn 1: Add BEFORE confirm must fail with Conflict; PlanPreview succeeds.
    let coord_turn = f
        .begin_held_turn(&alice, "coord-1", "/swarm Split auth")
        .await;
    let add_unconfirmed = f
        .service
        .execute_swarm_tool(tool_req(
            &coord_turn.caller(),
            "call-add-early",
            add_action("parser", None, None, vec!["src/parser.rs".into()], "Parse"),
        ))
        .await
        .unwrap_err();
    assert_eq!(add_unconfirmed.error_code(), ErrorCode::Conflict);

    let mut plan = sample_plan_action();
    if let SwarmManagementAction::PlanPreview {
        max_concurrency, ..
    } = &mut plan
    {
        *max_concurrency = Some(3);
    }
    let preview_res = f
        .service
        .execute_swarm_tool(tool_req(&coord_turn.caller(), "call-plan", plan))
        .await
        .unwrap();
    let SwarmControlResult::PlanPreview { swarm: previewed } = preview_res else {
        panic!("expected PlanPreview");
    };
    assert!(previewed.plan_preview.is_some());
    assert!(!previewed.plan_confirmed);

    // Still unconfirmed -> Add MUST still fail with Conflict!
    let add_still_unconfirmed = f
        .service
        .execute_swarm_tool(tool_req(
            &coord_turn.caller(),
            "call-add-still-early",
            add_action("parser", None, None, vec!["src/parser.rs".into()], "Parse"),
        ))
        .await
        .unwrap_err();
    assert_eq!(add_still_unconfirmed.error_code(), ErrorCode::Conflict);
    coord_turn.release();

    // User confirms plan -> Active!
    let confirmed = f
        .service
        .confirm_swarm(
            &alice,
            SwarmConfirmRequest {
                coordinator_session_id: "coord-1".into(),
                swarm_id: started.swarm.swarm_id.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(confirmed.swarm.status, SwarmStatus::Active);
    assert!(confirmed.swarm.plan_confirmed);

    // Hold subagent turns so Worker + Verifier + Integrator run in parallel!
    f.driver.set_hold_subagents_by_default(true);
    let coord_turn2 = f.begin_held_turn(&alice, "coord-1", "spawn team").await;

    // Spawn Worker (default Worktree), Verifier (default Inherit), and Integrator (default Inherit, Single).
    let added_w1 = f
        .service
        .execute_swarm_tool(tool_req(
            &coord_turn2.caller(),
            "call-add-w1",
            add_action(
                "worker-a",
                Some(SwarmMemberRole::Worker),
                None,
                vec!["src/a".into()],
                "Build A",
            ),
        ))
        .await
        .unwrap();
    let SwarmControlResult::Add {
        added_members: w1_list,
        ..
    } = added_w1
    else {
        panic!("expected Add");
    };
    assert_eq!(w1_list[0].workspace_mode, SwarmWorkspaceMode::Worktree);
    assert!(w1_list[0].worktree_checkout_root.is_some());

    // Overlapping ownedPaths with active worker-a is rejected with Conflict.
    let overlap_err = f
        .service
        .execute_swarm_tool(tool_req(
            &coord_turn2.caller(),
            "call-overlap",
            add_action(
                "worker-overlap",
                Some(SwarmMemberRole::Worker),
                None,
                vec!["src/a/sub.rs".into()],
                "Overlap",
            ),
        ))
        .await
        .unwrap_err();
    assert_eq!(overlap_err.error_code(), ErrorCode::Conflict);

    // Multiple Workers and Multiple Verifiers are allowed in parallel.
    let _added_w2 = f
        .service
        .execute_swarm_tool(tool_req(
            &coord_turn2.caller(),
            "call-add-w2",
            add_action(
                "worker-b",
                Some(SwarmMemberRole::Worker),
                Some(SwarmWorkspaceMode::Inherit),
                vec!["src/b".into()],
                "Build B",
            ),
        ))
        .await
        .unwrap();
    let added_v1 = f
        .service
        .execute_swarm_tool(tool_req(
            &coord_turn2.caller(),
            "call-add-v1",
            add_action(
                "verifier",
                Some(SwarmMemberRole::Verifier),
                None,
                vec![],
                "Verify A and B",
            ),
        ))
        .await
        .unwrap();
    let SwarmControlResult::Add {
        added_members: v1_list,
        ..
    } = added_v1
    else {
        panic!("expected Add");
    };
    assert_eq!(v1_list[0].workspace_mode, SwarmWorkspaceMode::Inherit);

    // First Integrator succeeds; duplicate active Integrator MUST fail with Conflict!
    let _added_int = f
        .service
        .execute_swarm_tool(tool_req(
            &coord_turn2.caller(),
            "call-add-int1",
            add_action(
                "integrator",
                Some(SwarmMemberRole::Integrator),
                None,
                vec![],
                "Integrate",
            ),
        ))
        .await
        .unwrap();
    let dup_int_err = f
        .service
        .execute_swarm_tool(tool_req(
            &coord_turn2.caller(),
            "call-add-int2",
            add_action(
                "integrator-2",
                Some(SwarmMemberRole::Integrator),
                None,
                vec![],
                "Dup",
            ),
        ))
        .await
        .unwrap_err();
    assert_eq!(dup_int_err.error_code(), ErrorCode::Conflict);

    // Verify tool role for active members.
    assert_eq!(
        f.service
            .swarm_tool_role(&w1_list[0].session_id)
            .await
            .unwrap(),
        SwarmToolRole::Member
    );
    assert_eq!(
        f.service
            .swarm_tool_role(&v1_list[0].session_id)
            .await
            .unwrap(),
        SwarmToolRole::Member
    );

    // Wait for reconciler to dispatch parallel turns (bounded by max_concurrency = 3).
    f.wait_until("3 members working in parallel", || async {
        let got = f
            .service
            .get_swarm(
                &alice,
                SwarmGetRequest {
                    coordinator_session_id: "coord-1".into(),
                    swarm_id: started.swarm.swarm_id.clone(),
                },
            )
            .await
            .unwrap();
        got.members
            .iter()
            .filter(|m| m.activity_state == SwarmMemberActivityState::Working)
            .count()
            == 3
    })
    .await;

    // Complete the swarm -> interrupts remaining turns, publishes Summary + SwarmCard, resets visibility.
    f.driver.set_hold_subagents_by_default(false);
    let completed = f
        .service
        .execute_swarm_tool(tool_req(
            &coord_turn2.caller(),
            "call-complete",
            SwarmManagementAction::Complete {
                summary: "All slices verified and integrated".into(),
                failed: false,
                failed_checks: vec![],
                skipped_checks: vec!["e2e-cloud".into()],
                open_blockers: vec![],
                evidence: Some(SwarmEvidence {
                    checks: vec![SwarmCheckEvidence {
                        command: "just test".into(),
                        passed: true,
                        summary: Some("12 passed".into()),
                    }],
                    ..Default::default()
                }),
            },
        ))
        .await
        .unwrap();
    let SwarmControlResult::Complete {
        swarm: done_swarm, ..
    } = completed
    else {
        panic!("expected Complete");
    };
    assert_eq!(done_swarm.status, SwarmStatus::Completed);
    coord_turn2.release();

    assert_eq!(
        f.service.swarm_tool_role("coord-1").await.unwrap(),
        SwarmToolRole::Hidden
    );

    // Verify SwarmCard notices were published on start, preview, confirm, and complete!
    let events = f
        .timeline
        .list_events_after("coord-1", None, 500)
        .await
        .unwrap();
    let cards: Vec<_> = events
        .into_iter()
        .filter_map(|ev| match ev.event {
            TimelineEventPayload::SystemNotice(n) => match n.notice.content {
                SystemNoticeContent::SwarmCard(card) => Some(card),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(cards.len(), 4);
    assert_eq!(cards[0].status, SwarmStatus::PendingConfirmation);
    assert_eq!(cards[2].status, SwarmStatus::Active);
    assert_eq!(cards[3].status, SwarmStatus::Completed);
    assert_eq!(
        cards[3].summary.as_deref(),
        Some("All slices verified and integrated")
    );

    // Start a second swarm on the same session and verify list_session_swarms orders newest first!
    let second = f
        .service
        .start_swarm(
            &alice,
            SwarmStartRequest {
                coordinator_session_id: "coord-1".into(),
                client_request_id: "req-second".into(),
                title: Some("Follow-up Swarm".into()),
                objective: "Polish docs".into(),
                max_concurrency: None,
                budget: None,
            },
        )
        .await
        .unwrap();
    let listed = f
        .service
        .list_session_swarms(
            &alice,
            SwarmListRequest {
                coordinator_session_id: "coord-1".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        listed
            .swarms
            .iter()
            .map(|s| s.swarm_id.as_str())
            .collect::<Vec<_>>(),
        vec![
            second.swarm.swarm_id.as_str(),
            started.swarm.swarm_id.as_str()
        ]
    );
    f.service.shutdown_session_swarm().await;
}

#[tokio::test]
async fn mention_wakeups_zero_wake_on_pure_update_verifier_defect_loop_and_coalescing() {
    let f = SwarmTestFixture::new().await;
    let alice = Actor::regular("alice");
    f.create_primary_session(&alice, "coord-loop").await;

    let started = f
        .service
        .start_swarm(
            &alice,
            SwarmStartRequest {
                coordinator_session_id: "coord-loop".into(),
                client_request_id: "req-loop".into(),
                title: Some("Parser + Verifier".into()),
                objective: "Implement and verify parser".into(),
                max_concurrency: Some(4),
                budget: None,
            },
        )
        .await
        .unwrap();
    let swarm_id = started.swarm.swarm_id;

    let c1 = f.begin_held_turn(&alice, "coord-loop", "plan").await;
    f.service
        .execute_swarm_tool(tool_req(&c1.caller(), "c-plan", sample_plan_action()))
        .await
        .unwrap();
    c1.release();

    f.service
        .confirm_swarm(
            &alice,
            SwarmConfirmRequest {
                coordinator_session_id: "coord-loop".into(),
                swarm_id: swarm_id.clone(),
            },
        )
        .await
        .unwrap();

    // Spawn parser + verifier (both run initial brief turn and settle to Waiting).
    let c2 = f.begin_held_turn(&alice, "coord-loop", "add").await;
    let SwarmControlResult::Add {
        added_members: p_list,
        ..
    } = f
        .service
        .execute_swarm_tool(tool_req(
            &c2.caller(),
            "c-add-p",
            add_action(
                "parser",
                Some(SwarmMemberRole::Worker),
                Some(SwarmWorkspaceMode::Inherit),
                vec!["src/parser.rs".into()],
                "Implement parser",
            ),
        ))
        .await
        .unwrap()
    else {
        panic!("expected Add");
    };
    let parser_sess = p_list[0].session_id.clone();

    let SwarmControlResult::Add {
        added_members: v_list,
        ..
    } = f
        .service
        .execute_swarm_tool(tool_req(
            &c2.caller(),
            "c-add-v",
            add_action(
                "verifier",
                Some(SwarmMemberRole::Verifier),
                None,
                vec![],
                "Verify parser when handed off",
            ),
        ))
        .await
        .unwrap()
    else {
        panic!("expected Add");
    };
    let verifier_sess = v_list[0].session_id.clone();

    // Wait for both initial brief turns to complete and settle into Waiting.
    f.driver.wait_for_session_runs(&parser_sess, 1).await;
    f.driver.wait_for_session_runs(&verifier_sess, 1).await;
    f.wait_until("both members settled in Waiting", || async {
        let got = f
            .service
            .get_swarm(
                &alice,
                SwarmGetRequest {
                    coordinator_session_id: "coord-loop".into(),
                    swarm_id: swarm_id.clone(),
                },
            )
            .await
            .unwrap();
        got.members
            .iter()
            .all(|m| m.activity_state == SwarmMemberActivityState::Waiting)
    })
    .await;

    // 1. Pure Update post without recipients -> 0 wakeups for verifier AND coordinator!
    // Hold parser's next turn by mentioning @worker from coordinator c2 so parser can call BoardPost.
    f.driver.push_session_behavior(
        &parser_sess,
        super::test_fixture::ScriptedTurnBehavior::Hold,
    );
    f.service
        .execute_swarm_tool(tool_req(
            &c2.caller(),
            "c-ping-worker-role",
            SwarmBoardPostArgs {
                recipients: vec!["@worker".into()],
                kind: SwarmBoardPostKind::Brief,
                outcome: None,
                reply_to_seq: None,
                body: "Start coding parser".into(),
                evidence: None,
            },
        ))
        .await
        .unwrap();
    // @worker role mention wakes parser (run #2) and does NOT wake verifier (still 1 run)!
    let parser_held = f.driver.wait_for_held_turn(&parser_sess).await;
    assert_eq!(f.driver.runs_for(&verifier_sess).len(), 1);

    // Parser posts a pure Update (no recipients, even mentioning @verifier in body text!) -> MUST NOT wake verifier!
    f.service
        .execute_swarm_tool(tool_req(
            &parser_held.caller(),
            "p-pure-update",
            SwarmBoardPostArgs {
                recipients: vec![],
                kind: SwarmBoardPostKind::Update,
                outcome: None,
                reply_to_seq: None,
                body: "50% done before handing off to @verifier".into(),
                evidence: None,
            },
        ))
        .await
        .unwrap();
    f.service
        .installed_swarm()
        .unwrap()
        .reconcile_now()
        .await
        .unwrap();
    assert_eq!(
        f.driver.runs_for(&verifier_sess).len(),
        1,
        "pure Update without recipients must cause 0 wakeups"
    );

    // 2. Verifier defect loop: parser hands off to @verifier -> wakes verifier (run #2).
    f.driver.push_session_behavior(
        &verifier_sess,
        super::test_fixture::ScriptedTurnBehavior::Hold,
    );
    f.service
        .execute_swarm_tool(tool_req(
            &parser_held.caller(),
            "p-handoff-1",
            SwarmBoardPostArgs {
                recipients: vec!["@verifier".into()],
                kind: SwarmBoardPostKind::Handoff,
                outcome: Some(SwarmBoardPostOutcome::Done),
                reply_to_seq: None,
                body: "Initial parser ready for review".into(),
                evidence: None,
            },
        ))
        .await
        .unwrap();
    parser_held.release();
    let verifier_held = f.driver.wait_for_held_turn(&verifier_sess).await;
    f.wait_until("parser back to Waiting", || async {
        f.swarm_store
            .get_member(&swarm_id, "parser")
            .await
            .unwrap()
            .unwrap()
            .activity_state
            == SwarmMemberActivityState::Waiting
    })
    .await;

    // Verifier finds defect -> posts Review(ChangesRequested) to @parser -> wakes parser (run #3)!
    f.driver.push_session_behavior(
        &parser_sess,
        super::test_fixture::ScriptedTurnBehavior::Hold,
    );
    f.service
        .execute_swarm_tool(tool_req(
            &verifier_held.caller(),
            "v-reject",
            SwarmBoardPostArgs {
                recipients: vec!["@parser".into()],
                kind: SwarmBoardPostKind::Review,
                outcome: Some(SwarmBoardPostOutcome::ChangesRequested),
                reply_to_seq: None,
                body: "Edge case fails on empty input; please fix".into(),
                evidence: None,
            },
        ))
        .await
        .unwrap();
    verifier_held.release();

    let parser_fix_held = f.driver.wait_for_held_turn(&parser_sess).await;
    assert!(parser_fix_held.prompt.contains("ChangesRequested"));
    assert!(parser_fix_held
        .prompt
        .contains("Edge case fails on empty input"));

    // 3. Coordinator coalescing while busy (c2 is STILL active on coord-loop!):
    // Parser posts Question @coordinator AND Handoff @verifier while c2 is busy.
    f.driver.push_session_behavior(
        &verifier_sess,
        super::test_fixture::ScriptedTurnBehavior::Hold,
    );
    f.service
        .execute_swarm_tool(tool_req(
            &parser_fix_held.caller(),
            "p-fixed",
            SwarmBoardPostArgs {
                recipients: vec!["@verifier".into()],
                kind: SwarmBoardPostKind::Handoff,
                outcome: Some(SwarmBoardPostOutcome::Done),
                reply_to_seq: None,
                body: "Fixed empty input edge case".into(),
                evidence: None,
            },
        ))
        .await
        .unwrap();
    parser_fix_held.release();

    let verifier_recheck = f.driver.wait_for_held_turn(&verifier_sess).await;
    // Verifier posts two notifications targeting @coordinator while c2 is busy!
    f.service
        .execute_swarm_tool(tool_req(
            &verifier_recheck.caller(),
            "v-note-coord",
            SwarmBoardPostArgs {
                recipients: vec!["@coordinator".into()],
                kind: SwarmBoardPostKind::Update,
                outcome: None,
                reply_to_seq: None,
                body: "Re-running full test suite".into(),
                evidence: None,
            },
        ))
        .await
        .unwrap();
    f.service
        .execute_swarm_tool(tool_req(
            &verifier_recheck.caller(),
            "v-approve",
            SwarmBoardPostArgs {
                recipients: vec!["@coordinator".into()],
                kind: SwarmBoardPostKind::Review,
                outcome: Some(SwarmBoardPostOutcome::Approved),
                reply_to_seq: None,
                body: "All checks green after fix".into(),
                evidence: None,
            },
        ))
        .await
        .unwrap();
    verifier_recheck.release();

    // While c2 is still running, coordinator_wakeup_pending is coalesced (1) and no extra turn ran!
    let coord_runs_while_busy = f.driver.runs_for("coord-loop").len();
    assert_eq!(coord_runs_while_busy, 2); // c1 and c2
    assert!(
        f.swarm_store
            .get_swarm(&swarm_id)
            .await
            .unwrap()
            .unwrap()
            .coordinator_wakeup_pending
    );

    // Release c2 -> TurnCompleted triggers coalesced SINGLE coordinator wakeup turn (#3)!
    f.driver.push_session_behavior(
        "coord-loop",
        super::test_fixture::ScriptedTurnBehavior::Hold,
    );
    c2.release();
    let coord_woken = f.driver.wait_for_held_turn("coord-loop").await;
    assert_eq!(f.driver.runs_for("coord-loop").len(), 3);
    assert!(coord_woken.prompt.contains("Re-running full test suite"));
    assert!(coord_woken.prompt.contains("All checks green after fix"));
    f.wait_until("coordinator_wakeup_pending cleared", || async {
        !f.swarm_store
            .get_swarm(&swarm_id)
            .await
            .unwrap()
            .unwrap()
            .coordinator_wakeup_pending
    })
    .await;
    coord_woken.release();
    f.service.shutdown_session_swarm().await;
}

#[tokio::test]
async fn board_injection_enforces_10k_token_ceiling_and_board_read_advances_cursor() {
    let f = SwarmTestFixture::new().await;
    let alice = Actor::regular("alice");
    f.create_primary_session(&alice, "coord-trunc").await;

    let started = f
        .service
        .start_swarm(
            &alice,
            SwarmStartRequest {
                coordinator_session_id: "coord-trunc".into(),
                client_request_id: "req-trunc".into(),
                title: None,
                objective: "Verify bounded board injection".into(),
                max_concurrency: Some(2),
                budget: None,
            },
        )
        .await
        .unwrap();
    let swarm_id = started.swarm.swarm_id;

    let c1 = f.begin_held_turn(&alice, "coord-trunc", "plan").await;
    f.service
        .execute_swarm_tool(tool_req(&c1.caller(), "plan", sample_plan_action()))
        .await
        .unwrap();
    c1.release();
    f.service
        .confirm_swarm(
            &alice,
            SwarmConfirmRequest {
                coordinator_session_id: "coord-trunc".into(),
                swarm_id: swarm_id.clone(),
            },
        )
        .await
        .unwrap();

    let c2 = f.begin_held_turn(&alice, "coord-trunc", "add").await;
    let SwarmControlResult::Add { added_members, .. } = f
        .service
        .execute_swarm_tool(tool_req(
            &c2.caller(),
            "add-v",
            add_action(
                "verifier",
                Some(SwarmMemberRole::Verifier),
                None,
                vec![],
                "Ready",
            ),
        ))
        .await
        .unwrap()
    else {
        panic!("expected Add");
    };
    let verifier_sess = added_members[0].session_id.clone();
    f.driver.wait_for_session_runs(&verifier_sess, 1).await;
    f.wait_until("verifier waiting", || async {
        f.swarm_store
            .get_member(&swarm_id, "verifier")
            .await
            .unwrap()
            .unwrap()
            .activity_state
            == SwarmMemberActivityState::Waiting
    })
    .await;

    // Post 6 large 8KB messages before waking @verifier -> total ~48KB > 28KB ceiling!
    let big_chunk = "x".repeat(8_000);
    for idx in 0..5 {
        f.service
            .execute_swarm_tool(tool_req(
                &c2.caller(),
                &format!("big-{idx}"),
                SwarmBoardPostArgs {
                    recipients: vec![],
                    kind: SwarmBoardPostKind::Update,
                    outcome: None,
                    reply_to_seq: None,
                    body: format!("chunk-{idx}: {big_chunk}"),
                    evidence: None,
                },
            ))
            .await
            .unwrap();
    }
    f.driver.push_session_behavior(
        &verifier_sess,
        super::test_fixture::ScriptedTurnBehavior::Hold,
    );
    f.service
        .execute_swarm_tool(tool_req(
            &c2.caller(),
            "wake-v",
            SwarmBoardPostArgs {
                recipients: vec!["@all".into()],
                kind: SwarmBoardPostKind::Handoff,
                outcome: None,
                reply_to_seq: None,
                body: format!("final-wake: {big_chunk}"),
                evidence: None,
            },
        ))
        .await
        .unwrap();

    let v_held = f.driver.wait_for_held_turn(&verifier_sess).await;
    assert!(v_held.prompt.len() <= MAX_BOARD_INJECTION_BYTES + 128);
    assert!(v_held.prompt.contains("Call `board_read`"));

    let member_mid = f
        .swarm_store
        .get_member(&swarm_id, "verifier")
        .await
        .unwrap()
        .unwrap();
    assert!(member_mid.last_read_seq < 7);

    // Calling board_read forward advances verifier's last_read_seq to latest_seq (7).
    let read_res = f
        .service
        .execute_swarm_tool(tool_req(
            &v_held.caller(),
            "v-read-rest",
            SwarmBoardReadArgs {
                after_seq: Some(member_mid.last_read_seq),
                before_seq: None,
                limit: Some(50),
                sender: None,
                recipient: None,
            },
        ))
        .await
        .unwrap();
    let SwarmControlResult::BoardRead { page } = read_res else {
        panic!("expected BoardRead");
    };
    assert_eq!(page.latest_seq, 7);
    assert_eq!(
        f.swarm_store
            .get_member(&swarm_id, "verifier")
            .await
            .unwrap()
            .unwrap()
            .last_read_seq,
        7
    );

    // Public list_swarm_board RPC also supports pagination and recipient filter.
    let rpc_board = f
        .service
        .list_swarm_board(
            &alice,
            SwarmBoardListRequest {
                coordinator_session_id: "coord-trunc".into(),
                swarm_id: swarm_id.clone(),
                after_seq: None,
                before_seq: None,
                limit: Some(10),
                sender: None,
                recipient: Some("all".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(rpc_board.posts.len(), 1);
    assert_eq!(rpc_board.posts[0].seq, 7);

    v_held.release();
    c2.release();
    f.service.shutdown_session_swarm().await;
}

#[test]
fn swarm_member_paths_distinguish_same_timestamp_bucket_and_normalized_names() {
    use talos_agent_swarm::build_swarm_agent_path;
    let a = "swarm_019c0428111170008000000000000001";
    let b = "swarm_019c0428111170008000000000000002";
    let path = build_swarm_agent_path(a, "api-tests").unwrap();
    assert_ne!(path, build_swarm_agent_path(b, "api-tests").unwrap());
    assert_ne!(path, build_swarm_agent_path(a, "api_tests").unwrap());
    assert!(build_swarm_agent_path(a, "abcdefghijklmnopqrstuvwxyz012345").is_ok());
}

#[tokio::test]
async fn swarm_budget_counts_only_usage_after_start() {
    use talos_storage::Storage;
    use talos_types::{SessionUsage, SwarmBudget};

    let f = SwarmTestFixture::new().await;
    let alice = Actor::regular("alice");
    let session_id = "coord-budget-baseline";
    f.create_primary_session(&alice, session_id).await;
    let mut usage = SessionUsage::default();
    usage.tokens.total_tokens = 1_000;
    f.storage
        .execute(
            "UPDATE sessions SET usage_json = ? WHERE session_key = ?",
            &[&serde_json::to_string(&usage).unwrap(), session_id],
        )
        .await
        .unwrap();
    let swarm_id = f
        .service
        .start_swarm(
            &alice,
            SwarmStartRequest {
                coordinator_session_id: session_id.into(),
                client_request_id: "budget-start".into(),
                title: None,
                objective: "Verify current Swarm only".into(),
                max_concurrency: None,
                budget: Some(SwarmBudget {
                    max_total_tokens: Some(10),
                    max_duration_seconds: None,
                }),
            },
        )
        .await
        .unwrap()
        .swarm
        .swarm_id;
    let record = f.swarm_store.get_swarm(&swarm_id).await.unwrap().unwrap();
    let swarm = f.service.installed_swarm().unwrap();
    assert!(!swarm
        .budget_exceeded_for_test(&record, record.created_at)
        .await
        .unwrap());
    usage.tokens.total_tokens += 11;
    f.storage
        .execute(
            "UPDATE sessions SET usage_json = ? WHERE session_key = ?",
            &[&serde_json::to_string(&usage).unwrap(), session_id],
        )
        .await
        .unwrap();
    assert!(swarm
        .budget_exceeded_for_test(&record, record.created_at)
        .await
        .unwrap());
    f.service.shutdown_session_swarm().await;
}

#[tokio::test]
async fn swarm_runtime_rejects_sessions_owned_by_another_worker() {
    let fixture = SwarmTestFixture::new().await;
    let actor = Actor::regular("owner");
    fixture
        .create_primary_session(&actor, "bound-to-embedded")
        .await;
    let runtime = talos_agent_swarm::SwarmService::new_executing(
        fixture.swarm_store.clone(),
        "independent-worker".into(),
        fixture.service.embedded_swarm_ports(),
    )
    .unwrap();
    let error = runtime
        .start(
            &actor,
            SwarmStartRequest {
                coordinator_session_id: "bound-to-embedded".into(),
                client_request_id: "same-key".into(),
                title: None,
                objective: "Must not write on the other node".into(),
                max_concurrency: None,
                budget: None,
            },
        )
        .await
        .unwrap_err();
    assert!(error.is_code(ErrorCode::InvalidRequest));
    assert!(fixture
        .swarm_store
        .list_swarms_for_session("bound-to-embedded")
        .await
        .unwrap()
        .is_empty());
    runtime.shutdown().await;
}
