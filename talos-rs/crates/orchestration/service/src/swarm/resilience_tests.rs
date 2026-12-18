//! Worktree Land/Kill, Quota pause/resume, Stall Monitor, Approval, Admission limits, and Provider tests.

use std::num::{NonZeroU32, NonZeroUsize};
use std::path::PathBuf;

use talos_agent_api::{AgentTurnRef, SubmitTurnInput, SubmitTurnInputRequest};
use talos_error::{ErrorCode, TalosError};
use talos_store::session::SessionStore;
use talos_types::{
    QuestionAnswer, SwarmBoardListRequest, SwarmBoardPostKind, SwarmBoardPostOutcome,
    SwarmCancelRequest, SwarmConfirmRequest, SwarmControlResult, SwarmGetRequest,
    SwarmManagementAction, SwarmMemberActivityState, SwarmMemberModelRequest, SwarmMemberRole,
    SwarmMessageMemberRequest, SwarmPlanMemberSpec, SwarmStartRequest, SwarmStatus,
    SwarmWorkspaceMode, UserActionResponse,
};

use super::test_fixture::{
    git, model_sel, sample_plan_action, tool_req, ScriptedTurnBehavior, SwarmTestFixture,
};
use crate::Actor;

async fn setup_active_swarm(f: &SwarmTestFixture, actor: &Actor, session_id: &str) -> String {
    f.create_primary_session(actor, session_id).await;
    let started = f
        .service
        .start_swarm(
            actor,
            SwarmStartRequest {
                coordinator_session_id: session_id.into(),
                client_request_id: format!("req-{session_id}"),
                title: Some("Swarm".into()),
                objective: "Execute slices".into(),
                max_concurrency: Some(4),
                budget: None,
            },
        )
        .await
        .unwrap();
    let c1 = f.begin_held_turn(actor, session_id, "plan").await;
    f.service
        .execute_swarm_tool(tool_req(&c1.caller(), "plan", sample_plan_action()))
        .await
        .unwrap();
    c1.release();
    f.service
        .confirm_swarm(
            actor,
            SwarmConfirmRequest {
                coordinator_session_id: session_id.into(),
                swarm_id: started.swarm.swarm_id.clone(),
            },
        )
        .await
        .unwrap();
    started.swarm.swarm_id
}

#[tokio::test]
async fn swarm_releases_a_member_when_its_accepted_turn_has_no_terminal_fact() {
    let f = SwarmTestFixture::new().await;
    let actor = Actor::regular("alice");
    let swarm_id = setup_active_swarm(&f, &actor, "coord-missing-terminal").await;
    let coordinator = f
        .begin_held_turn(&actor, "coord-missing-terminal", "spawn")
        .await;
    let SwarmControlResult::Add { added_members, .. } = f
        .service
        .execute_swarm_tool(tool_req(
            &coordinator.caller(),
            "add-verifier",
            SwarmManagementAction::Add {
                name: "verifier".into(),
                count: None,
                role: Some(SwarmMemberRole::Verifier),
                model_selection: None,
                workspace_mode: None,
                owned_paths: vec![],
                exclusions: vec![],
                dependencies: vec![],
                dod: vec![],
                checks: vec![],
                brief: "Verify the change".into(),
            },
        ))
        .await
        .unwrap()
    else {
        panic!("expected Add");
    };
    let verifier = &added_members[0];
    coordinator.release();
    f.driver
        .wait_for_session_runs(&verifier.session_id, 1)
        .await;
    f.wait_until("first Turn settled", || async {
        f.swarm_store
            .get_member(&swarm_id, "verifier")
            .await
            .unwrap()
            .unwrap()
            .activity_state
            == SwarmMemberActivityState::Waiting
    })
    .await;

    // Model the durable Swarm state left by an accepted Turn that did not
    // produce a matching Worker fact. Its predecessor's terminal is still present.
    f.swarm_store
        .update_member_state(talos_agent_store::swarm::MemberStateUpdate {
            swarm_id: swarm_id.clone(),
            member_name: "verifier".into(),
            activity_state: SwarmMemberActivityState::Working,
            pause_reason: None,
            pending_turn_id: Some("turn-without-worker-fact".into()),
            pending_action_id: None,
            removed_at: None,
        })
        .await
        .unwrap();

    f.service
        .installed_swarm()
        .unwrap()
        .reconcile_now()
        .await
        .unwrap();
    let recovered = f
        .swarm_store
        .get_member(&swarm_id, "verifier")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(recovered.activity_state, SwarmMemberActivityState::Waiting);
    assert!(recovered.pending_turn_id.is_none());
    assert_eq!(f.driver.runs_for(&verifier.session_id).len(), 1);
    f.service.shutdown_session_swarm().await;
}

#[tokio::test]
async fn worktree_land_can_land_authorization_and_land_before_remove_via_kill() {
    let f = SwarmTestFixture::new().await;
    let alice = Actor::regular("alice");
    let swarm_id = setup_active_swarm(&f, &alice, "coord-wt").await;

    let c2 = f.begin_held_turn(&alice, "coord-wt", "spawn").await;
    let SwarmControlResult::Add {
        added_members: w_list,
        ..
    } = f
        .service
        .execute_swarm_tool(tool_req(
            &c2.caller(),
            "add-worker",
            SwarmManagementAction::Add {
                name: "author".into(),
                count: None,
                role: Some(SwarmMemberRole::Worker),
                model_selection: None,
                workspace_mode: Some(SwarmWorkspaceMode::Worktree),
                owned_paths: vec!["feature.txt".into()],
                exclusions: vec![],
                dependencies: vec![],
                dod: vec![],
                checks: vec![],
                brief: "Write feature.txt".into(),
            },
        ))
        .await
        .unwrap()
    else {
        panic!("expected Add");
    };
    let author = &w_list[0];
    let wt_path = PathBuf::from(author.worktree_checkout_root.as_ref().unwrap());
    assert!(wt_path.exists());

    // Wait for author's first turn to complete into Waiting.
    f.driver.wait_for_session_runs(&author.session_id, 1).await;
    f.wait_until("author waiting", || async {
        f.swarm_store
            .get_member(&swarm_id, "author")
            .await
            .unwrap()
            .unwrap()
            .activity_state
            == SwarmMemberActivityState::Waiting
    })
    .await;

    // Author commits a new file inside its isolated worktree (root repo untouched!).
    std::fs::write(wt_path.join("feature.txt"), "hello from worktree\n").unwrap();
    git(&wt_path, &["add", "feature.txt"]);
    git(
        &wt_path,
        &["commit", "--quiet", "-m", "feat: add feature.txt"],
    );
    assert!(!f.repo_dir.join("feature.txt").exists());

    // 1. Worker role cannot execute Land (`can_land == false` -> PermissionDenied)!
    f.driver
        .push_session_behavior(&author.session_id, ScriptedTurnBehavior::Hold);
    f.service
        .message_swarm_member(
            &alice,
            SwarmMessageMemberRequest {
                coordinator_session_id: "coord-wt".into(),
                swarm_id: swarm_id.clone(),
                member_name: "author".into(),
                message: "hold for land check".into(),
            },
        )
        .await
        .unwrap();
    let author_held = f.driver.wait_for_held_turn(&author.session_id).await;
    let worker_land_err = f
        .service
        .execute_swarm_tool(tool_req(
            &author_held.caller(),
            "illegal-land",
            SwarmManagementAction::Land {
                member_name: "author".into(),
                commit_message: None,
            },
        ))
        .await
        .unwrap_err();
    assert_eq!(worker_land_err.error_code(), ErrorCode::PermissionDenied);
    author_held.release();
    f.wait_until("author idle again", || async {
        f.swarm_store
            .get_member(&swarm_id, "author")
            .await
            .unwrap()
            .unwrap()
            .activity_state
            == SwarmMemberActivityState::Waiting
    })
    .await;

    // 2. Kill(force_discard: false) BEFORE landing MUST reject with ErrorCode::Conflict!
    let kill_unlanded = f
        .service
        .execute_swarm_tool(tool_req(
            &c2.caller(),
            "kill-before-land",
            SwarmManagementAction::Kill {
                member_name: "author".into(),
                force_discard: false,
            },
        ))
        .await
        .unwrap_err();
    assert_eq!(kill_unlanded.error_code(), ErrorCode::Conflict);
    assert!(wt_path.exists());

    // 3. Integrator (or Coordinator) lands author's worktree -> merges commit & appends Landing post!
    let landed_res = f
        .service
        .execute_swarm_tool(tool_req(
            &c2.caller(),
            "land-author",
            SwarmManagementAction::Land {
                member_name: "author".into(),
                commit_message: Some("Landed author slice".into()),
            },
        ))
        .await
        .unwrap();
    let SwarmControlResult::Land {
        landing, post_seq, ..
    } = landed_res
    else {
        panic!("expected Land");
    };
    assert_eq!(landing.author_member, "author");
    assert_eq!(landing.files_changed, 1);
    assert_eq!(landing.insertions, 1);
    assert!(post_seq >= 2);
    assert_eq!(
        std::fs::read_to_string(f.repo_dir.join("feature.txt")).unwrap(),
        "hello from worktree\n"
    );

    // 4. Kill(force_discard: false) AFTER landing succeeds, removes worktree, and clears binding!
    let killed = f
        .service
        .execute_swarm_tool(tool_req(
            &c2.caller(),
            "kill-after-land",
            SwarmManagementAction::Kill {
                member_name: "author".into(),
                force_discard: false,
            },
        ))
        .await
        .unwrap();
    let SwarmControlResult::Kill {
        member: killed_info,
    } = killed
    else {
        panic!("expected Kill");
    };
    assert_eq!(
        killed_info.activity_state,
        SwarmMemberActivityState::Removed
    );
    assert!(!wt_path.exists());
    assert!(f
        .journal
        .worktree_binding("alice", &author.session_id)
        .await
        .unwrap()
        .is_none());

    c2.release();
    f.service.shutdown_session_swarm().await;
}

#[tokio::test]
async fn quota_pause_single_error_monitor_non_wake_waiting_model_switch_and_stall_monitor() {
    let f = SwarmTestFixture::new().await;
    let alice = Actor::regular("alice");
    let swarm_id = setup_active_swarm(&f, &alice, "coord-quota").await;
    f.service
        .installed_swarm()
        .unwrap()
        .set_stall_timeout_secs(30);

    let c2 = f.begin_held_turn(&alice, "coord-quota", "spawn").await;
    // Spawn @helper (completes normally -> Waiting) and @quota-worker (will hit UsageLimitExceeded).
    let SwarmControlResult::Add {
        added_members: h_list,
        ..
    } = f
        .service
        .execute_swarm_tool(tool_req(
            &c2.caller(),
            "add-helper",
            SwarmManagementAction::Add {
                name: "helper".into(),
                count: None,
                role: Some(SwarmMemberRole::Verifier),
                model_selection: None,
                workspace_mode: None,
                owned_paths: vec![],
                exclusions: vec![],
                dependencies: vec![],
                dod: vec![],
                checks: vec![],
                brief: "Stand by".into(),
            },
        ))
        .await
        .unwrap()
    else {
        panic!("expected Add");
    };
    let helper_sess = h_list[0].session_id.clone();
    f.driver.wait_for_session_runs(&helper_sess, 1).await;
    f.wait_until("helper waiting", || async {
        f.swarm_store
            .get_member(&swarm_id, "helper")
            .await
            .unwrap()
            .unwrap()
            .activity_state
            == SwarmMemberActivityState::Waiting
    })
    .await;

    // 1. Model switch on a `Waiting` member updates model_selection at 0 tokens (no extra turn!).
    let switched_waiting = f
        .service
        .switch_swarm_member_model(
            &alice,
            SwarmMemberModelRequest {
                coordinator_session_id: "coord-quota".into(),
                swarm_id: swarm_id.clone(),
                member_name: "helper".into(),
                model_selection: model_sel("claude-opus"),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        switched_waiting.member.activity_state,
        SwarmMemberActivityState::Waiting
    );
    assert_eq!(
        switched_waiting
            .member
            .model_selection
            .unwrap()
            .model_ref
            .id,
        "claude-opus"
    );
    f.service
        .installed_swarm()
        .unwrap()
        .reconcile_now()
        .await
        .unwrap();
    assert_eq!(
        f.driver.runs_for(&helper_sess).len(),
        1,
        "switching model of Waiting member must stay 0-token idle"
    );

    // 2. Spawn @quota-worker and fail its turn with UsageLimitExceeded.
    f.driver.set_hold_subagents_by_default(true);
    let SwarmControlResult::Add {
        added_members: q_list,
        ..
    } = f
        .service
        .execute_swarm_tool(tool_req(
            &c2.caller(),
            "add-q",
            SwarmManagementAction::Add {
                name: "quota-worker".into(),
                count: None,
                role: Some(SwarmMemberRole::Worker),
                model_selection: None,
                workspace_mode: Some(SwarmWorkspaceMode::Inherit),
                owned_paths: vec!["src/q.rs".into()],
                exclusions: vec![],
                dependencies: vec![],
                dod: vec![],
                checks: vec![],
                brief: "Run heavy task".into(),
            },
        ))
        .await
        .unwrap()
    else {
        panic!("expected Add");
    };
    let q_sess = q_list[0].session_id.clone();
    let q_held = f.driver.wait_for_held_turn(&q_sess).await;
    f.driver.set_hold_subagents_by_default(false);

    // Switching model while Working MUST reject with ActiveTurnRunning!
    let busy_switch = f
        .service
        .switch_swarm_member_model(
            &alice,
            SwarmMemberModelRequest {
                coordinator_session_id: "coord-quota".into(),
                swarm_id: swarm_id.clone(),
                member_name: "quota-worker".into(),
                model_selection: model_sel("claude-opus"),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(busy_switch.error_code(), ErrorCode::ActiveTurnRunning);

    // Fail @quota-worker with UsageLimitExceeded -> settles to PausedQuota + SINGLE Blocked board post!
    q_held.fail(TalosError::new(
        ErrorCode::UsageLimitExceeded,
        "Anthropic rate/quota limit exceeded",
    ));
    c2.release();

    f.wait_until("quota-worker in PausedQuota", || async {
        f.swarm_store
            .get_member(&swarm_id, "quota-worker")
            .await
            .unwrap()
            .unwrap()
            .activity_state
            == SwarmMemberActivityState::PausedQuota
    })
    .await;
    // Wait for the coordinator wakeup turn triggered by the Blocked post to finish too.
    f.wait_until("coordinator wakeup consumed", || async {
        let s = f.swarm_store.get_swarm(&swarm_id).await.unwrap().unwrap();
        !s.coordinator_wakeup_pending
            && f.timeline
                .get_active_turn("coord-quota")
                .await
                .unwrap()
                .is_none()
    })
    .await;

    // Repeated reconciliations must NOT auto-retry @quota-worker or post a second Blocked post!
    f.service
        .installed_swarm()
        .unwrap()
        .reconcile_now()
        .await
        .unwrap();
    f.service
        .installed_swarm()
        .unwrap()
        .reconcile_now()
        .await
        .unwrap();
    assert_eq!(f.driver.runs_for(&q_sess).len(), 1);
    let board_after_fail = f
        .service
        .list_swarm_board(
            &alice,
            SwarmBoardListRequest {
                coordinator_session_id: "coord-quota".into(),
                swarm_id: swarm_id.clone(),
                after_seq: None,
                before_seq: None,
                limit: Some(50),
                sender: Some("quota-worker".into()),
                recipient: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        board_after_fail.posts.len(),
        1,
        "UsageLimitExceeded must emit a single Blocked board post"
    );
    assert_eq!(
        board_after_fail.posts[0].outcome,
        Some(SwarmBoardPostOutcome::Blocked)
    );

    // 3. Advance time past stall window -> Stall Monitor posts ONCE (`sender = "monitor", Stalled`),
    // AND Monitor post MUST NOT wake `PausedQuota` member!
    let future_now = chrono::Utc::now().timestamp() + 120;
    f.service
        .installed_swarm()
        .unwrap()
        .reconcile_at(future_now)
        .await
        .unwrap();
    // Wait for coordinator wakeup from monitor post to settle, then run Stall Monitor again at same quiescent state.
    f.wait_until("coordinator idle after monitor wakeup", || async {
        f.timeline
            .get_active_turn("coord-quota")
            .await
            .unwrap()
            .is_none()
    })
    .await;
    f.service
        .installed_swarm()
        .unwrap()
        .reconcile_at(future_now + 120)
        .await
        .unwrap();

    let monitor_posts = f
        .service
        .list_swarm_board(
            &alice,
            SwarmBoardListRequest {
                coordinator_session_id: "coord-quota".into(),
                swarm_id: swarm_id.clone(),
                after_seq: None,
                before_seq: None,
                limit: Some(50),
                sender: Some("monitor".into()),
                recipient: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        monitor_posts.posts.len(),
        1,
        "Stall Monitor must post at most once per quiescent latest_seq"
    );
    assert_eq!(monitor_posts.posts[0].kind, SwarmBoardPostKind::Monitor);
    assert_eq!(
        monitor_posts.posts[0].outcome,
        Some(SwarmBoardPostOutcome::Stalled)
    );
    assert_eq!(
        f.driver.runs_for(&q_sess).len(),
        1,
        "Monitor post MUST NEVER wake a PausedQuota member"
    );
    assert_eq!(
        f.swarm_store
            .get_member(&swarm_id, "quota-worker")
            .await
            .unwrap()
            .unwrap()
            .activity_state,
        SwarmMemberActivityState::PausedQuota
    );

    // Even if a Monitor post explicitly addressed `@quota-worker`, verify `PausedQuota` STILL ignores it!
    f.swarm_store
        .append_board_post(talos_agent_store::swarm::AppendBoardPostParams {
            swarm_id: swarm_id.clone(),
            sender: "monitor".into(),
            recipients: vec!["@quota-worker".into()],
            kind: SwarmBoardPostKind::Monitor,
            outcome: Some(SwarmBoardPostOutcome::Stalled),
            reply_to_seq: None,
            body: "@quota-worker stalled check".into(),
            evidence: None,
            created_at: future_now + 125,
            wake_coordinator: false,
        })
        .await
        .unwrap();
    f.service
        .installed_swarm()
        .unwrap()
        .reconcile_now()
        .await
        .unwrap();
    assert_eq!(
        f.driver.runs_for(&q_sess).len(),
        1,
        "sender == monitor must NEVER wake PausedQuota even when @mentioned"
    );

    // 4. Explicit resume by switching @quota-worker's model -> transitions PausedQuota -> Working -> Waiting!
    let resumed_model = f
        .service
        .switch_swarm_member_model(
            &alice,
            SwarmMemberModelRequest {
                coordinator_session_id: "coord-quota".into(),
                swarm_id: swarm_id.clone(),
                member_name: "quota-worker".into(),
                model_selection: model_sel("claude-opus"),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        resumed_model.member.model_selection.unwrap().model_ref.id,
        "claude-opus"
    );
    f.driver.wait_for_session_runs(&q_sess, 2).await;
    f.wait_until(
        "quota-worker resumed and completed into Waiting",
        || async {
            f.swarm_store
                .get_member(&swarm_id, "quota-worker")
                .await
                .unwrap()
                .unwrap()
                .activity_state
                == SwarmMemberActivityState::Waiting
        },
    )
    .await;

    f.service.shutdown_session_swarm().await;
}

#[tokio::test]
async fn approval_waiting_for_input_direct_message_off_board_cancel_and_session_deletion_guard() {
    let f = SwarmTestFixture::new().await;
    let alice = Actor::regular("alice");
    let swarm_id = setup_active_swarm(&f, &alice, "coord-app").await;

    // 1. Deleting primary session with an Active swarm (even with 0 active turns!) MUST fail with Conflict!
    let del_err = f
        .service
        .delete_session(&alice, "coord-app")
        .await
        .unwrap_err();
    assert_eq!(del_err.error_code(), ErrorCode::Conflict);

    // 2. Spawn @approver in Worktree mode whose first turn emits WaitingForInput (PausedApproval).
    let c2 = f.begin_held_turn(&alice, "coord-app", "spawn").await;
    let SwarmControlResult::Add { added_members, .. } = f
        .service
        .execute_swarm_tool(tool_req(
            &c2.caller(),
            "add-app",
            SwarmManagementAction::Add {
                name: "approver".into(),
                count: None,
                role: Some(SwarmMemberRole::Worker),
                model_selection: None,
                workspace_mode: Some(SwarmWorkspaceMode::Worktree),
                owned_paths: vec!["src/sec.rs".into()],
                exclusions: vec![],
                dependencies: vec![],
                dod: vec![],
                checks: vec![],
                brief: "Run sandboxed command".into(),
            },
        ))
        .await
        .unwrap()
    else {
        panic!("expected Add");
    };
    let member_sess = added_members[0].session_id.clone();
    let wt_root = PathBuf::from(added_members[0].worktree_checkout_root.as_ref().unwrap());
    c2.release();

    // Wait for initial turn to finish, then trigger an approval turn via direct message_member (off-board!).
    f.driver.wait_for_session_runs(&member_sess, 1).await;
    f.wait_until("approver idle", || async {
        f.swarm_store
            .get_member(&swarm_id, "approver")
            .await
            .unwrap()
            .unwrap()
            .activity_state
            == SwarmMemberActivityState::Waiting
    })
    .await;

    let seq_before_dm = f
        .swarm_store
        .get_swarm(&swarm_id)
        .await
        .unwrap()
        .unwrap()
        .latest_seq;
    f.driver.push_session_behavior(
        &member_sess,
        ScriptedTurnBehavior::WaitForApproval {
            action_id: "act-approve-1".into(),
            call_id: "call-approve-1".into(),
        },
    );
    let dm_res = f
        .service
        .message_swarm_member(
            &alice,
            SwarmMessageMemberRequest {
                coordinator_session_id: "coord-app".into(),
                swarm_id: swarm_id.clone(),
                member_name: "approver".into(),
                message: "Direct user instruction off board".into(),
            },
        )
        .await
        .unwrap();
    assert!(dm_res.accepted);
    let approval_turn_id = dm_res.turn_id.unwrap();

    // Direct message MUST NOT create any board post!
    let seq_after_dm = f
        .swarm_store
        .get_swarm(&swarm_id)
        .await
        .unwrap()
        .unwrap()
        .latest_seq;
    assert_eq!(seq_before_dm, seq_after_dm);

    // Wait for WaitingForInput settlement -> PausedApproval with pending_turn_id + pending_action_id!
    f.wait_until("approver in PausedApproval", || async {
        let got = f
            .service
            .get_swarm(
                &alice,
                SwarmGetRequest {
                    coordinator_session_id: "coord-app".into(),
                    swarm_id: swarm_id.clone(),
                },
            )
            .await
            .unwrap();
        got.pending_approval_count == 1
            && got.members[0].activity_state == SwarmMemberActivityState::PausedApproval
            && got.members[0].pending_action_id.as_deref() == Some("act-approve-1")
    })
    .await;

    // Plain SubmitTurnInput::Message on member session is STILL blocked by strict load_session!
    let raw_msg_err = f
        .service
        .submit_turn_input(
            &alice,
            SubmitTurnInputRequest {
                identity: AgentTurnRef::new(&member_sess, &approval_turn_id),
                input: SubmitTurnInput::Message {
                    input: crate::test_support::test_user_input("bypass"),
                },
                client_request_id: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(raw_msg_err.error_code(), ErrorCode::InvalidRequest);

    // RespondUserAction on member session IS authorized via load_swarm_member_session!
    // Hold the resumed turn so we observe PausedApproval -> Working -> Waiting deterministically!
    f.driver
        .push_session_behavior(&member_sess, ScriptedTurnBehavior::Hold);
    f.service
        .submit_turn_input(
            &alice,
            SubmitTurnInputRequest {
                identity: AgentTurnRef::new(&member_sess, &approval_turn_id),
                input: SubmitTurnInput::UserActionResponse {
                    action_id: "act-approve-1".into(),
                    response: UserActionResponse::Question(QuestionAnswer::FreeForm {
                        text: "approved".into(),
                    }),
                },
                client_request_id: Some("req-approve-1".into()),
            },
        )
        .await
        .unwrap();
    let resumed_held = f.driver.wait_for_held_turn(&member_sess).await;
    f.wait_until("approver resumed as Working", || async {
        f.swarm_store
            .get_member(&swarm_id, "approver")
            .await
            .unwrap()
            .unwrap()
            .activity_state
            == SwarmMemberActivityState::Working
    })
    .await;

    // Also test direct `message_swarm_member` steering an already-running turn (still 0 board posts!).
    f.service
        .message_swarm_member(
            &alice,
            SwarmMessageMemberRequest {
                coordinator_session_id: "coord-app".into(),
                swarm_id: swarm_id.clone(),
                member_name: "approver".into(),
                message: "Extra steer while running".into(),
            },
        )
        .await
        .unwrap();
    let steered = resumed_held.wait_for_inputs(1).await;
    assert_eq!(steered, vec!["Extra steer while running".to_string()]);
    assert_eq!(
        f.swarm_store
            .get_swarm(&swarm_id)
            .await
            .unwrap()
            .unwrap()
            .latest_seq,
        seq_before_dm
    );

    // 3. Cancel swarm while member turn is running -> interrupts turn, preserves history, board, and worktree!
    std::fs::write(wt_root.join("preserved.txt"), "keep me\n").unwrap();
    let cancelled = f
        .service
        .cancel_swarm(
            &alice,
            SwarmCancelRequest {
                coordinator_session_id: "coord-app".into(),
                swarm_id: swarm_id.clone(),
                reason: Some("User paused work for manual inspection".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(cancelled.swarm.status, SwarmStatus::Cancelled);
    assert!(
        wt_root.join("preserved.txt").exists(),
        "cancel must preserve worktree"
    );
    let final_board = f
        .service
        .list_swarm_board(
            &alice,
            SwarmBoardListRequest {
                coordinator_session_id: "coord-app".into(),
                swarm_id: swarm_id.clone(),
                after_seq: None,
                before_seq: None,
                limit: Some(20),
                sender: None,
                recipient: None,
            },
        )
        .await
        .unwrap();
    assert!(final_board
        .posts
        .iter()
        .any(|p| p.kind == SwarmBoardPostKind::Cancel));

    f.service.shutdown_session_swarm().await;
}

#[tokio::test]
async fn subagent_admission_max_active_turns_1_max_depth_1_tree_node_limit_and_provider_check() {
    let f = SwarmTestFixture::with_config_customize(|cfg| {
        cfg.agent.subagent_admission.max_active_turns = NonZeroU32::MIN; // 1
        cfg.agent.subagent_admission.max_depth = NonZeroUsize::MIN; // 1
    })
    .await;
    let alice = Actor::regular("alice");
    let swarm_id = setup_active_swarm(&f, &alice, "coord-limits").await;

    // 1. Hold subagent turns and add 2 members at depth 1 (/root/swarm_...) with max_depth=1 and max_active_turns=1!
    f.driver.set_hold_subagents_by_default(true);
    let c2 = f.begin_held_turn(&alice, "coord-limits", "spawn-2").await;
    let SwarmControlResult::Add { added_members, .. } = f
        .service
        .execute_swarm_tool(tool_req(
            &c2.caller(),
            "add-batch-2",
            SwarmManagementAction::Add {
                name: "shard".into(),
                count: Some(2),
                role: Some(SwarmMemberRole::Verifier),
                model_selection: None,
                workspace_mode: None,
                owned_paths: vec![],
                exclusions: vec![],
                dependencies: vec![],
                dod: vec![],
                checks: vec![],
                brief: "Audit shard".into(),
            },
        ))
        .await
        .unwrap()
    else {
        panic!("expected Add");
    };
    assert_eq!(added_members.len(), 2);
    assert_eq!(added_members[0].agent_path.depth(), 1);
    assert_eq!(added_members[1].agent_path.depth(), 1);

    // Only 1 member may enter Working while the 2nd stays queued in Waiting!
    let first_held = f
        .driver
        .wait_for_held_turn(&added_members[0].session_id)
        .await;
    f.service
        .installed_swarm()
        .unwrap()
        .reconcile_now()
        .await
        .unwrap();
    let snap = f
        .service
        .get_swarm(
            &alice,
            SwarmGetRequest {
                coordinator_session_id: "coord-limits".into(),
                swarm_id: swarm_id.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        snap.members[0].activity_state,
        SwarmMemberActivityState::Working
    );
    assert_eq!(
        snap.members[1].activity_state,
        SwarmMemberActivityState::Waiting
    );
    assert_eq!(f.driver.runs_for(&added_members[1].session_id).len(), 0);

    // Releasing member 1 frees the single subagent slot -> member 2 automatically dispatches!
    first_held.release();
    let second_held = f
        .driver
        .wait_for_held_turn(&added_members[1].session_id)
        .await;
    second_held.release();

    // 2. MAX_AGENT_TREE_NODES (128) check rejects oversized Add cleanly with SessionBudgetExceeded!
    let over_tree = f
        .service
        .execute_swarm_tool(tool_req(
            &c2.caller(),
            "add-too-many",
            SwarmManagementAction::Add {
                name: "overflow".into(),
                count: Some(128), // 2 existing + 128 = 130 > 128!
                role: Some(SwarmMemberRole::Verifier),
                model_selection: None,
                workspace_mode: None,
                owned_paths: vec![],
                exclusions: vec![],
                dependencies: vec![],
                dod: vec![],
                checks: vec![],
                brief: "Too many".into(),
            },
        ))
        .await
        .unwrap_err();
    assert_eq!(over_tree.error_code(), ErrorCode::SessionBudgetExceeded);
    // Verify zero orphan overflow sessions were created (still only 2 child sessions)!
    assert_eq!(
        f.session_store
            .list_session_records(&talos_store::session::SessionQuery {
                tree_scope: talos_store::session::SessionTreeScope::SubagentTree {
                    tree_root_session_id: "coord-limits".into(),
                },
                ..Default::default()
            })
            .await
            .unwrap()
            .len(),
        2
    );

    // 3. Non-Kernel provider check: passing non-Kernel `agent_options` model or starting on ACP session -> ProviderUnavailable!
    let mut non_kernel_model = model_sel("codex-mini");
    non_kernel_model.agent_options = Some(Default::default());
    let non_kernel_add = f
        .service
        .execute_swarm_tool(tool_req(
            &c2.caller(),
            "add-acp",
            SwarmManagementAction::Add {
                name: "acp-worker".into(),
                count: None,
                role: Some(SwarmMemberRole::Verifier),
                model_selection: Some(non_kernel_model.clone()),
                workspace_mode: None,
                owned_paths: vec![],
                exclusions: vec![],
                dependencies: vec![],
                dod: vec![],
                checks: vec![],
                brief: "ACP".into(),
            },
        ))
        .await
        .unwrap_err();
    assert_eq!(non_kernel_add.error_code(), ErrorCode::ProviderUnavailable);
    c2.release();

    // Also verify starting a swarm on a non-Kernel primary session returns ProviderUnavailable!
    f.create_primary_session(&alice, "acp-primary").await;
    let mut acp_rec = talos_store::session::SessionStore::get_session_record(
        f.session_store.as_ref(),
        "acp-primary",
    )
    .await
    .unwrap()
    .unwrap();
    acp_rec.conf.model_selection = Some(non_kernel_model.clone());
    talos_store::session::SessionStore::patch_session(
        f.session_store.as_ref(),
        talos_store::session::PatchSessionParams {
            session_id: "acp-primary".into(),
            change: talos_store::session::SessionRecordPatch::Settings {
                conf: acp_rec.conf,
                current_directory: acp_rec.current_directory,
                pinned: None,
            },
            last_activity: 1_700_000_010,
        },
    )
    .await
    .unwrap();
    let acp_start_err = f
        .service
        .start_swarm(
            &alice,
            SwarmStartRequest {
                coordinator_session_id: "acp-primary".into(),
                client_request_id: "req-acp".into(),
                title: None,
                objective: "Try ACP".into(),
                max_concurrency: None,
                budget: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(acp_start_err.error_code(), ErrorCode::ProviderUnavailable);

    // Also verify oversized PlanPreview (> 128 members) returns SessionBudgetExceeded!
    f.create_primary_session(&alice, "coord-big-plan").await;
    f.service
        .start_swarm(
            &alice,
            SwarmStartRequest {
                coordinator_session_id: "coord-big-plan".into(),
                client_request_id: "req-big-plan".into(),
                title: None,
                objective: "Huge plan".into(),
                max_concurrency: None,
                budget: None,
            },
        )
        .await
        .unwrap();
    let c_big = f
        .begin_held_turn(&alice, "coord-big-plan", "big-plan")
        .await;
    let huge_members: Vec<_> = (0..129)
        .map(|i| SwarmPlanMemberSpec {
            name: format!("m-{i}"),
            role: SwarmMemberRole::Verifier,
            workspace_mode: SwarmWorkspaceMode::Inherit,
            model_selection: None,
            owned_paths: vec![],
            exclusions: vec![],
            responsibility: "Check".into(),
        })
        .collect();
    let big_plan_err = f
        .service
        .execute_swarm_tool(tool_req(
            &c_big.caller(),
            "plan-129",
            SwarmManagementAction::PlanPreview {
                objective: "Huge".into(),
                success_criteria: vec![],
                members: huge_members,
                max_concurrency: None,
                budget: None,
                cost_warning: None,
                rationale: None,
            },
        ))
        .await
        .unwrap_err();
    assert_eq!(big_plan_err.error_code(), ErrorCode::SessionBudgetExceeded);
    c_big.release();

    f.service.shutdown_session_swarm().await;
}

#[tokio::test]
async fn swarm_reconciles_durable_cancellation_once_after_interrupted_request() {
    let f = SwarmTestFixture::new().await;
    let alice = Actor::regular("alice");
    let swarm_id = setup_active_swarm(&f, &alice, "coord-stop-recovery").await;
    // Simulate the durable boundary after cancellation is recorded but before cleanup.
    f.swarm_store
        .request_cancel(&swarm_id, "Stop after recovery")
        .await
        .unwrap();

    let swarm = f.service.installed_swarm().unwrap();
    swarm.reconcile_now().await.unwrap();
    swarm.reconcile_now().await.unwrap();
    let stopped = f.swarm_store.get_swarm(&swarm_id).await.unwrap().unwrap();
    assert_eq!(stopped.status, SwarmStatus::Cancelled);
    assert!(stopped.closed_at.is_some());
    assert!(stopped.cancel_reason.is_none());

    let board = f
        .service
        .list_swarm_board(
            &alice,
            SwarmBoardListRequest {
                coordinator_session_id: "coord-stop-recovery".into(),
                swarm_id,
                after_seq: None,
                before_seq: None,
                limit: Some(20),
                sender: None,
                recipient: None,
            },
        )
        .await
        .unwrap();
    let stops: Vec<_> = board
        .posts
        .iter()
        .filter(|p| p.kind == SwarmBoardPostKind::Cancel)
        .collect();
    assert_eq!(stops.len(), 1);
    assert_eq!(stops[0].body, "Stop after recovery");
    f.service.shutdown_session_swarm().await;
}
