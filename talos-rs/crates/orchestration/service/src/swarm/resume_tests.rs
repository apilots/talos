//! Cross-turn Swarm resume, standing team reuse, and anti-spurious-wakeup tests.

use talos_agent_api::{SystemNoticeContent, TimelineEventPayload};
use talos_agent_store::swarm::AppendBoardPostParams;
use talos_error::ErrorCode;
use talos_types::{
    SwarmBoardListRequest, SwarmBoardPostArgs, SwarmBoardPostKind, SwarmBudget, SwarmCancelRequest,
    SwarmConfirmRequest, SwarmControlResult, SwarmGetRequest, SwarmManagementAction,
    SwarmMemberActivityState, SwarmMemberRole, SwarmResumeRequest, SwarmStartRequest, SwarmStatus,
    SwarmToolRole, SwarmWorkspaceMode,
};

use super::test_fixture::{sample_plan_action, tool_req, SwarmTestFixture};
use crate::Actor;

fn add_verifier(name: &str, brief: &str) -> SwarmManagementAction {
    SwarmManagementAction::Add {
        name: name.into(),
        count: None,
        role: Some(SwarmMemberRole::Verifier),
        model_selection: None,
        workspace_mode: Some(SwarmWorkspaceMode::Inherit),
        owned_paths: vec![],
        exclusions: vec![],
        dependencies: vec![],
        dod: vec!["Verify changes".into()],
        checks: vec!["just test".into()],
        brief: brief.into(),
    }
}

#[tokio::test]
async fn completed_swarm_resume_preserves_standing_team_and_avoids_spurious_wakeup() {
    let f = SwarmTestFixture::new().await;
    let alice = Actor::regular("alice");
    f.create_primary_session(&alice, "coord-1").await;

    let started = f
        .service
        .start_swarm(
            &alice,
            SwarmStartRequest {
                coordinator_session_id: "coord-1".into(),
                client_request_id: "req-resume-1".into(),
                title: Some("Wave 5A Team".into()),
                objective: "Turn 1 objective".into(),
                max_concurrency: Some(3),
                budget: Some(SwarmBudget {
                    max_total_tokens: Some(100_000),
                    max_duration_seconds: None,
                }),
            },
        )
        .await
        .unwrap();
    let swarm_id = started.swarm.swarm_id.clone();

    let mut plan = sample_plan_action();
    if let SwarmManagementAction::PlanPreview {
        max_concurrency,
        budget,
        ..
    } = &mut plan
    {
        *max_concurrency = Some(3);
        *budget = Some(SwarmBudget {
            max_total_tokens: Some(100_000),
            max_duration_seconds: None,
        });
    }
    let coord_t1 = f.begin_held_turn(&alice, "coord-1", "plan").await;
    f.service
        .execute_swarm_tool(tool_req(&coord_t1.caller(), "call-plan", plan))
        .await
        .unwrap();
    coord_t1.release();
    f.service
        .confirm_swarm(
            &alice,
            SwarmConfirmRequest {
                coordinator_session_id: "coord-1".into(),
                swarm_id: swarm_id.clone(),
            },
        )
        .await
        .unwrap();

    // Spawn @verifier and @retired-worker, let @verifier finish turn 1, and kill @retired-worker.
    let coord_t2 = f.begin_held_turn(&alice, "coord-1", "spawn").await;
    let added_v = f
        .service
        .execute_swarm_tool(tool_req(
            &coord_t2.caller(),
            "call-add-verifier",
            add_verifier("verifier", "Verify round 1"),
        ))
        .await
        .unwrap();
    let SwarmControlResult::Add {
        added_members: v_members,
        ..
    } = added_v
    else {
        panic!("expected Add");
    };
    let verifier_session_id = v_members[0].session_id.clone();
    let _added_retired = f
        .service
        .execute_swarm_tool(tool_req(
            &coord_t2.caller(),
            "call-add-retired",
            add_verifier("retired-v", "Temporary"),
        ))
        .await
        .unwrap();
    f.service
        .execute_swarm_tool(tool_req(
            &coord_t2.caller(),
            "call-kill-retired",
            SwarmManagementAction::Kill {
                member_name: "retired-v".into(),
                force_discard: true,
            },
        ))
        .await
        .unwrap();

    // Wait for @verifier turn 1 to settle back to Waiting.
    f.driver
        .wait_for_session_runs(&verifier_session_id, 1)
        .await;
    f.wait_until("verifier settled in Waiting", || async {
        f.swarm_store
            .get_member(&swarm_id, "verifier")
            .await
            .unwrap()
            .unwrap()
            .activity_state
            == SwarmMemberActivityState::Waiting
    })
    .await;
    let before_complete = f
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
    let verifier_before = before_complete
        .members
        .iter()
        .find(|m| m.member_name == "verifier")
        .unwrap();
    assert_eq!(
        verifier_before.activity_state,
        SwarmMemberActivityState::Waiting
    );

    // Complete round 1 -> appends @all Summary post at summary_seq.
    let complete_res = f
        .service
        .execute_swarm_tool(tool_req(
            &coord_t2.caller(),
            "call-complete-1",
            SwarmManagementAction::Complete {
                summary: "Round 1 shipped".into(),
                failed: false,
                failed_checks: vec![],
                skipped_checks: vec![],
                open_blockers: vec![],
                evidence: None,
            },
        ))
        .await
        .unwrap();
    let SwarmControlResult::Complete { summary_seq, .. } = complete_res else {
        panic!("expected Complete");
    };
    coord_t2.release();
    assert_eq!(
        f.service.swarm_tool_role("coord-1").await.unwrap(),
        SwarmToolRole::Hidden
    );
    assert_eq!(f.driver.runs_for(&verifier_session_id).len(), 1);

    // Resume on the same swarm with None for optional fields -> preserves title/max_concurrency/budget.
    let resumed = f
        .service
        .resume_swarm(
            &alice,
            SwarmResumeRequest {
                coordinator_session_id: "coord-1".into(),
                swarm_id: swarm_id.clone(),
                title: None,
                objective: "Turn 2 follow-up".into(),
                max_concurrency: None,
                budget: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(resumed.swarm.swarm_id, swarm_id);
    assert_eq!(resumed.swarm.status, SwarmStatus::Active);
    assert_eq!(resumed.swarm.title, "Wave 5A Team");
    assert_eq!(resumed.swarm.objective, "Turn 2 follow-up");
    assert_eq!(resumed.swarm.max_concurrency, 3);
    assert_eq!(
        resumed.swarm.budget.as_ref().unwrap().max_total_tokens,
        Some(100_000)
    );
    assert_eq!(resumed.swarm.closed_at, None);
    assert_eq!(resumed.resumed_seq, summary_seq + 1);
    assert_eq!(resumed.swarm.latest_seq, resumed.resumed_seq);
    assert_eq!(resumed.standing_members, vec!["verifier".to_string()]);
    assert_eq!(
        f.service.swarm_tool_role("coord-1").await.unwrap(),
        SwarmToolRole::Coordinator
    );
    assert_eq!(
        f.service
            .swarm_tool_role(&verifier_session_id)
            .await
            .unwrap(),
        SwarmToolRole::Member
    );

    // Critical anti-spurious-wakeup assertion:
    // reconcile_now() MUST wake 0 members because @verifier was advanced past @all Summary!
    f.service
        .installed_swarm()
        .unwrap()
        .reconcile_now()
        .await
        .unwrap();
    assert_eq!(f.driver.runs_for(&verifier_session_id).len(), 1);

    let snap_after_resume = f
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
    let v_after = snap_after_resume
        .members
        .iter()
        .find(|m| m.member_name == "verifier")
        .unwrap();
    assert_eq!(v_after.activity_state, SwarmMemberActivityState::Waiting);
    assert_eq!(v_after.last_read_seq, resumed.resumed_seq);
    let retired_after = snap_after_resume
        .members
        .iter()
        .find(|m| m.member_name == "retired-v")
        .unwrap();
    assert_eq!(
        retired_after.activity_state,
        SwarmMemberActivityState::Removed
    );

    // Verify divider post on the same board and updated SwarmCard notice.
    let board = f
        .service
        .list_swarm_board(
            &alice,
            SwarmBoardListRequest {
                coordinator_session_id: "coord-1".into(),
                swarm_id: swarm_id.clone(),
                after_seq: Some(summary_seq),
                before_seq: None,
                limit: Some(10),
                sender: None,
                recipient: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(board.posts.len(), 1);
    assert_eq!(board.posts[0].kind, SwarmBoardPostKind::Update);
    assert!(board.posts[0].recipients.is_empty());
    assert!(board.posts[0].body.contains("Turn 2 follow-up"));

    let timeline = f
        .timeline
        .list_events_after("coord-1", None, 500)
        .await
        .unwrap();
    assert!(timeline.iter().any(|ev| {
        matches!(
            &ev.event,
            TimelineEventPayload::SystemNotice(notice)
                if matches!(&notice.notice.content, SystemNoticeContent::SwarmCard(card)
                    if card.swarm_id == swarm_id
                        && card.status == SwarmStatus::Active
                        && card.objective == "Turn 2 follow-up"
                        && card.latest_seq == resumed.resumed_seq)
        )
    }));

    // New turn post mentioning @verifier wakes the SAME existing child session_id!
    let coord_t3 = f.begin_held_turn(&alice, "coord-1", "round 2").await;
    f.service
        .execute_swarm_tool(tool_req(
            &coord_t3.caller(),
            "call-post-v2",
            SwarmBoardPostArgs {
                recipients: vec!["@verifier".into()],
                kind: SwarmBoardPostKind::Handoff,
                outcome: None,
                reply_to_seq: None,
                body: "@verifier please check round 2".into(),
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
    let runs = f
        .driver
        .wait_for_session_runs(&verifier_session_id, 2)
        .await;
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[1].context.session.session_id, verifier_session_id);
    coord_t3.release();
}

#[tokio::test]
async fn resume_handles_unconfirmed_cancel_active_unread_preservation_and_conflicts() {
    let f = SwarmTestFixture::new().await;
    let alice = Actor::regular("alice");
    let bob = Actor::regular("bob");
    f.create_primary_session(&alice, "coord-1").await;
    f.create_primary_session(&bob, "coord-bob").await;

    // 1. Cancelled while !plan_confirmed resumes to PendingConfirmation.
    let s1 = f
        .service
        .start_swarm(
            &alice,
            SwarmStartRequest {
                coordinator_session_id: "coord-1".into(),
                client_request_id: "req-1".into(),
                title: None,
                objective: "Initial".into(),
                max_concurrency: None,
                budget: None,
            },
        )
        .await
        .unwrap();
    f.service
        .cancel_swarm(
            &alice,
            SwarmCancelRequest {
                coordinator_session_id: "coord-1".into(),
                swarm_id: s1.swarm.swarm_id.clone(),
                reason: Some("Paused before confirm".into()),
            },
        )
        .await
        .unwrap();
    let r1 = f
        .service
        .resume_swarm(
            &alice,
            SwarmResumeRequest {
                coordinator_session_id: "coord-1".into(),
                swarm_id: s1.swarm.swarm_id.clone(),
                title: Some("Resumed Unconfirmed".into()),
                objective: "Refined initial".into(),
                max_concurrency: Some(2),
                budget: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(r1.swarm.status, SwarmStatus::PendingConfirmation);
    assert!(!r1.swarm.plan_confirmed);
    assert_eq!(r1.swarm.title, "Resumed Unconfirmed");
    assert_eq!(r1.swarm.max_concurrency, 2);

    // 2. Active -> resume preserves unread mentions for standing members.
    let mut plan = sample_plan_action();
    if let SwarmManagementAction::PlanPreview {
        max_concurrency,
        budget,
        ..
    } = &mut plan
    {
        *max_concurrency = Some(3);
        *budget = Some(SwarmBudget {
            max_total_tokens: Some(100_000),
            max_duration_seconds: None,
        });
    }
    let coord_t1 = f.begin_held_turn(&alice, "coord-1", "plan").await;
    f.service
        .execute_swarm_tool(tool_req(&coord_t1.caller(), "call-plan", plan))
        .await
        .unwrap();
    coord_t1.release();
    f.service
        .confirm_swarm(
            &alice,
            SwarmConfirmRequest {
                coordinator_session_id: "coord-1".into(),
                swarm_id: s1.swarm.swarm_id.clone(),
            },
        )
        .await
        .unwrap();

    let coord_t2 = f.begin_held_turn(&alice, "coord-1", "spawn").await;
    let added = f
        .service
        .execute_swarm_tool(tool_req(
            &coord_t2.caller(),
            "call-add-v",
            add_verifier("verifier", "Initial brief"),
        ))
        .await
        .unwrap();
    let SwarmControlResult::Add { added_members, .. } = added else {
        panic!("expected Add");
    };
    let v_sess = added_members[0].session_id.clone();
    f.driver.wait_for_session_runs(&v_sess, 1).await;
    f.wait_until("verifier settled in Waiting", || async {
        f.swarm_store
            .get_member(&s1.swarm.swarm_id, "verifier")
            .await
            .unwrap()
            .unwrap()
            .activity_state
            == SwarmMemberActivityState::Waiting
    })
    .await;

    coord_t2.release();
    // Append an unread mention directly to the store so it is guaranteed unread when resume runs.
    let unread_post = f
        .swarm_store
        .append_board_post(AppendBoardPostParams {
            swarm_id: s1.swarm.swarm_id.clone(),
            sender: "coordinator".into(),
            recipients: vec!["@verifier".into()],
            kind: SwarmBoardPostKind::Question,
            outcome: None,
            reply_to_seq: None,
            body: "@verifier pending question before resume".into(),
            evidence: None,
            created_at: 1_700_000_050,
            wake_coordinator: false,
        })
        .await
        .unwrap();
    let v_before_active_resume = f
        .swarm_store
        .get_member(&s1.swarm.swarm_id, "verifier")
        .await
        .unwrap()
        .unwrap();
    assert!(v_before_active_resume.last_read_seq < unread_post.seq);
    assert_eq!(f.driver.runs_for(&v_sess).len(), 1);

    let r_active = f
        .service
        .resume_swarm(
            &alice,
            SwarmResumeRequest {
                coordinator_session_id: "coord-1".into(),
                swarm_id: s1.swarm.swarm_id.clone(),
                title: None,
                objective: "Active updated objective".into(),
                max_concurrency: None,
                budget: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(r_active.swarm.status, SwarmStatus::Active);
    // Unread mention MUST still trigger wakeup because swarm was already Active!
    f.service
        .installed_swarm()
        .unwrap()
        .reconcile_now()
        .await
        .unwrap();
    let runs = f.driver.wait_for_session_runs(&v_sess, 2).await;
    assert!(serde_json::to_string(&runs[1].input)
        .unwrap()
        .contains("pending question before resume"));

    // 3. Cancel s1, start s2 on the same session, then resuming s1 must fail with Conflict.
    f.service
        .cancel_swarm(
            &alice,
            SwarmCancelRequest {
                coordinator_session_id: "coord-1".into(),
                swarm_id: s1.swarm.swarm_id.clone(),
                reason: None,
            },
        )
        .await
        .unwrap();
    let _s2 = f
        .service
        .start_swarm(
            &alice,
            SwarmStartRequest {
                coordinator_session_id: "coord-1".into(),
                client_request_id: "req-2".into(),
                title: None,
                objective: "Another swarm".into(),
                max_concurrency: None,
                budget: None,
            },
        )
        .await
        .unwrap();
    let conflict_err = f
        .service
        .resume_swarm(
            &alice,
            SwarmResumeRequest {
                coordinator_session_id: "coord-1".into(),
                swarm_id: s1.swarm.swarm_id.clone(),
                title: None,
                objective: "Should conflict".into(),
                max_concurrency: None,
                budget: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(conflict_err.error_code(), ErrorCode::Conflict);

    // 4. Empty objective & unauthorized actor checks.
    let blank_err = f
        .service
        .resume_swarm(
            &alice,
            SwarmResumeRequest {
                coordinator_session_id: "coord-1".into(),
                swarm_id: s1.swarm.swarm_id.clone(),
                title: None,
                objective: "   ".into(),
                max_concurrency: None,
                budget: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(blank_err.error_code(), ErrorCode::InvalidRequest);

    let unauth_err = f
        .service
        .resume_swarm(
            &bob,
            SwarmResumeRequest {
                coordinator_session_id: "coord-1".into(),
                swarm_id: s1.swarm.swarm_id,
                title: None,
                objective: "Hijack".into(),
                max_concurrency: None,
                budget: None,
            },
        )
        .await
        .unwrap_err();
    assert_ne!(unauth_err.error_code(), ErrorCode::InternalError);
}
