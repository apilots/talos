//! Deterministic TUI unit tests for `/swarm` commands and `SwarmCardNotice` rendering.

use std::sync::{Arc, Mutex};

use talos_sdk::{
    AgentPath, AgentSystemNotice, AgentTurnRef, ModelRef, ModelSelection, SwarmBoardPost,
    SwarmBoardPostKind, SwarmBoardPostOutcome, SwarmCardNotice, SwarmCheckEvidence, SwarmEvidence,
    SwarmLandingEvidence, SwarmMemberActivityState, SwarmMemberInfo, SwarmMemberRole, SwarmStatus,
    SwarmWorkspaceMode, SystemNoticeContent, TalosTimelineNoticeLevel, TimelineEvent,
    TimelineEventPayload, TimelineSystemNotice,
};

use crate::test_support::{interactive_transcript_text, mock_app, MockGatewayState};
use crate::types::CommandSuggestion;
use crate::TuiApp;

fn app_with_session() -> (TuiApp, Arc<Mutex<MockGatewayState>>) {
    let (mut app, state) = mock_app();
    app.session_id = Some("sess-test".to_string());
    (app, state)
}

fn sample_member(
    swarm_id: &str,
    name: &str,
    role: SwarmMemberRole,
    workspace_mode: SwarmWorkspaceMode,
    state: SwarmMemberActivityState,
    last_post_seq: u64,
    model: Option<(&str, &str)>,
    pending_action_id: Option<&str>,
) -> SwarmMemberInfo {
    SwarmMemberInfo {
        swarm_id: swarm_id.to_string(),
        member_name: name.to_string(),
        session_id: format!("sess-{name}"),
        agent_path: AgentPath::root()
            .join(&format!("swarm_1_{}", name.replace('-', "_")))
            .unwrap(),
        role,
        workspace_mode,
        worktree_checkout_root: (workspace_mode == SwarmWorkspaceMode::Worktree)
            .then(|| format!("/tmp/wt-{name}")),
        worktree_base_rev: None,
        landed_rev: None,
        owned_paths: vec![format!("src/{name}/")],
        exclusions: vec![],
        activity_state: state,
        pause_reason: None,
        pending_turn_id: pending_action_id.map(|_| format!("turn-{name}")),
        pending_action_id: pending_action_id.map(str::to_string),
        model_selection: model.map(|(provider, id)| {
            ModelSelection::without_reasoning(ModelRef {
                provider: provider.to_string(),
                id: id.to_string(),
            })
        }),
        last_read_seq: last_post_seq,
        last_post_seq,
        created_at: 1,
        removed_at: None,
    }
}

fn sample_post(
    swarm_id: &str,
    seq: u64,
    sender: &str,
    recipients: &[&str],
    kind: SwarmBoardPostKind,
    outcome: Option<SwarmBoardPostOutcome>,
    body: &str,
) -> SwarmBoardPost {
    SwarmBoardPost {
        swarm_id: swarm_id.to_string(),
        seq,
        sender: sender.to_string(),
        recipients: recipients.iter().map(|r| (*r).to_string()).collect(),
        kind,
        outcome,
        reply_to_seq: None,
        body: body.to_string(),
        evidence: None,
        created_at: seq as i64,
    }
}

#[tokio::test]
async fn swarm_start_and_confirm_flow_uses_session_and_displays_guidance() {
    let (mut app, state) = app_with_session();

    app.execute_command("/swarm Implement modular swarm TUI")
        .await
        .unwrap();

    {
        let guard = state.lock().unwrap();
        assert_eq!(guard.swarm.start_requests.len(), 1);
        let req = &guard.swarm.start_requests[0];
        assert_eq!(req.coordinator_session_id, "sess-test");
        assert_eq!(req.objective, "Implement modular swarm TUI");
        assert!(!req.client_request_id.is_empty());
    }
    assert_eq!(app.swarm_panel.active_swarm_id.as_deref(), Some("swarm_1"));
    let transcript = interactive_transcript_text(&app);
    assert!(transcript.contains("Swarm created:"));
    assert!(transcript.contains("[PendingConfirmation]"));
    assert!(transcript.contains("/swarm confirm swarm_1"));

    // Simulate coordinator planning turn completion before user confirms.
    app.in_flight = false;
    // Confirm without explicit swarm_id resolves active session swarm.
    app.execute_command("/swarm confirm").await.unwrap();
    {
        let guard = state.lock().unwrap();
        assert_eq!(guard.swarm.confirm_requests.len(), 1);
        assert_eq!(guard.swarm.confirm_requests[0].swarm_id, "swarm_1");
        assert_eq!(guard.swarm.swarms[0].status, SwarmStatus::Active);
        assert!(guard.swarm.swarms[0].plan_confirmed);
    }
    let transcript = interactive_transcript_text(&app);
    assert!(transcript.contains("Swarm confirmed:"));
    assert!(transcript.contains("[Active]"));
    assert!(transcript.contains("is confirmed and active"));
}

#[tokio::test]
async fn swarm_status_displays_objective_roster_and_pending_approvals() {
    let (mut app, state) = app_with_session();
    app.execute_command("/swarm Build parser and tests")
        .await
        .unwrap();
    app.execute_command("/swarm confirm swarm_1").await.unwrap();

    {
        let mut guard = state.lock().unwrap();
        guard.swarm.swarms[0].latest_seq = 7;
        guard.swarm.members.push(sample_member(
            "swarm_1",
            "parser",
            SwarmMemberRole::Worker,
            SwarmWorkspaceMode::Worktree,
            SwarmMemberActivityState::Working,
            5,
            Some(("openai", "gpt-5")),
            None,
        ));
        guard.swarm.members.push(sample_member(
            "swarm_1",
            "verifier",
            SwarmMemberRole::Verifier,
            SwarmWorkspaceMode::Inherit,
            SwarmMemberActivityState::PausedApproval,
            7,
            Some(("anthropic", "claude-sonnet")),
            Some("act-42"),
        ));
    }

    // Clear active_swarm_id to prove `/swarm status` falls back to `list_session_swarms`.
    app.swarm_panel.active_swarm_id = None;
    app.execute_command("/swarm status").await.unwrap();

    assert_eq!(app.swarm_panel.active_swarm_id.as_deref(), Some("swarm_1"));
    assert_eq!(app.swarm_panel.pending_approval_count, 1);
    let transcript = interactive_transcript_text(&app);
    assert!(transcript.contains("Objective: Build parser and tests"));
    assert!(transcript.contains("Max concurrency: 4"));
    assert!(transcript.contains("Pending approvals: 1"));
    assert!(
        transcript.contains("@parser · worker · working · worktree · last=#5 · model=openai/gpt-5")
    );
    assert!(transcript.contains(
        "@verifier · verifier · paused_approval · inherit · last=#7 · model=anthropic/claude-sonnet · pending_action=act-42"
    ));
}

#[tokio::test]
async fn swarm_board_supports_pagination_and_sender_recipient_filtering() {
    let (mut app, state) = app_with_session();
    app.execute_command("/swarm Audit board pagination")
        .await
        .unwrap();

    {
        let mut guard = state.lock().unwrap();
        let mut landing_post = sample_post(
            "swarm_1",
            3,
            "integrator",
            &["@all"],
            SwarmBoardPostKind::Landing,
            Some(SwarmBoardPostOutcome::Done),
            "Merged parser branch",
        );
        landing_post.evidence = Some(SwarmEvidence {
            landing: Some(SwarmLandingEvidence {
                author_member: "parser".into(),
                source_rev: "abc123".into(),
                target_rev: "def456".into(),
                files_changed: 2,
                insertions: 40,
                deletions: 5,
            }),
            checks: vec![SwarmCheckEvidence {
                command: "just test -p talos-tui".into(),
                passed: true,
                summary: None,
            }],
            ..Default::default()
        });
        guard.swarm.board_posts = vec![
            sample_post(
                "swarm_1",
                1,
                "coordinator",
                &["@parser"],
                SwarmBoardPostKind::Brief,
                None,
                "Own parser module",
            ),
            sample_post(
                "swarm_1",
                2,
                "parser",
                &["@verifier"],
                SwarmBoardPostKind::Handoff,
                Some(SwarmBoardPostOutcome::Done),
                "Ready for review",
            ),
            landing_post,
        ];
    }

    app.execute_command("/swarm board swarm_1 --after 1 --limit 1")
        .await
        .unwrap();
    {
        let guard = state.lock().unwrap();
        let req = guard.swarm.board_requests.last().unwrap();
        assert_eq!(req.after_seq, Some(1));
        assert_eq!(req.before_seq, None);
        assert_eq!(req.limit, Some(1));
    }
    let transcript = interactive_transcript_text(&app);
    assert!(transcript.contains("#2 [handoff/done] parser -> @verifier"));
    assert!(transcript.contains("more posts available"));

    app.execute_command("/swarm board --before 3 --sender parser --recipient @verifier")
        .await
        .unwrap();
    {
        let guard = state.lock().unwrap();
        let req = guard.swarm.board_requests.last().unwrap();
        assert_eq!(req.before_seq, Some(3));
        assert_eq!(req.sender.as_deref(), Some("parser"));
        assert_eq!(req.recipient.as_deref(), Some("@verifier"));
    }

    // Mutually exclusive --after and --before should report validation error cleanly.
    app.execute_command("/swarm board --after 1 --before 3")
        .await
        .unwrap();
    assert!(interactive_transcript_text(&app).contains("Use either --after or --before, not both."));
}

#[tokio::test]
async fn swarm_msg_model_and_cancel_dispatch_cleanly_without_polluting_board() {
    let (mut app, state) = app_with_session();
    app.execute_command("/swarm Refactor transport")
        .await
        .unwrap();
    app.execute_command("/swarm confirm swarm_1").await.unwrap();
    {
        let mut guard = state.lock().unwrap();
        guard.swarm.members.push(sample_member(
            "swarm_1",
            "worker-a",
            SwarmMemberRole::Worker,
            SwarmWorkspaceMode::Worktree,
            SwarmMemberActivityState::Waiting,
            2,
            None,
            None,
        ));
    }

    // Direct message goes to member session, NOT board.
    app.execute_command("/swarm msg @worker-a Please double-check edge cases")
        .await
        .unwrap();
    {
        let guard = state.lock().unwrap();
        assert_eq!(guard.swarm.direct_messages.len(), 1);
        assert_eq!(guard.swarm.direct_messages[0].member_name, "worker-a");
        assert_eq!(
            guard.swarm.direct_messages[0].message,
            "Please double-check edge cases"
        );
        assert!(guard.swarm.board_posts.is_empty());
    }
    assert!(interactive_transcript_text(&app).contains("not posted to board"));

    // Model switch parses provider/model and updates member.
    app.execute_command("/swarm model @worker-a anthropic/claude-opus-4")
        .await
        .unwrap();
    {
        let guard = state.lock().unwrap();
        assert_eq!(guard.swarm.model_switches.len(), 1);
        let sel = &guard.swarm.model_switches[0].model_selection;
        assert_eq!(sel.model_ref.provider, "anthropic");
        assert_eq!(sel.model_ref.id, "claude-opus-4");
    }
    assert!(interactive_transcript_text(&app)
        .contains("Updated @worker-a model -> anthropic/claude-opus-4"));

    // Cancel with reason preserves members and records reason.
    app.execute_command("/swarm cancel swarm_1 Scope changed by maintainer")
        .await
        .unwrap();
    {
        let guard = state.lock().unwrap();
        assert_eq!(guard.swarm.cancel_requests.len(), 1);
        assert_eq!(guard.swarm.cancel_requests[0].swarm_id, "swarm_1");
        assert_eq!(
            guard.swarm.cancel_requests[0].reason.as_deref(),
            Some("Scope changed by maintainer")
        );
        assert_eq!(guard.swarm.swarms[0].status, SwarmStatus::Cancelled);
        assert_eq!(guard.swarm.members.len(), 1);
    }
    let transcript = interactive_transcript_text(&app);
    assert!(transcript.contains("Swarm cancelled:"));
    assert!(transcript.contains("Scope changed by maintainer"));
    assert!(transcript.contains("preserved"));
}

#[test]
fn swarm_card_notice_renders_pending_and_active_cards_and_deduplicates_replay() {
    let (mut app, _) = app_with_session();

    let pending_notice = TimelineSystemNotice {
        identity: AgentTurnRef::new("sess-test", "turn-1"),
        occurred_at: 10,
        notice: AgentSystemNotice {
            level: TalosTimelineNoticeLevel::Info,
            content: SystemNoticeContent::SwarmCard(SwarmCardNotice {
                swarm_id: "swarm_99".into(),
                title: "Parallel TUI rollout".into(),
                objective: "Build modular TUI swarm commands".into(),
                status: SwarmStatus::PendingConfirmation,
                plan_confirmed: false,
                member_count: 0,
                working_count: 0,
                waiting_count: 0,
                paused_approval_count: 0,
                latest_seq: 0,
                summary: None,
            }),
        },
    };
    let event = TimelineEvent {
        event_id: "ev_100".into(),
        event_seq: 100,
        persisted_at: 10,
        event: TimelineEventPayload::SystemNotice(pending_notice.clone()),
    };
    app.handle_stream_event(event);
    // Duplicate delivery with same event_seq must be deduplicated.
    app.apply_system_notice(100, pending_notice);

    let transcript = interactive_transcript_text(&app);
    assert_eq!(transcript.matches("Parallel TUI rollout").count(), 1);
    assert!(transcript.contains("[PendingConfirmation]"));
    assert!(transcript.contains("run /swarm confirm swarm_99"));
    assert_eq!(app.swarm_panel.active_swarm_id.as_deref(), Some("swarm_99"));

    let active_notice = TimelineSystemNotice {
        identity: AgentTurnRef::new("sess-test", "turn-2"),
        occurred_at: 20,
        notice: AgentSystemNotice {
            level: TalosTimelineNoticeLevel::Info,
            content: SystemNoticeContent::SwarmCard(SwarmCardNotice {
                swarm_id: "swarm_99".into(),
                title: "Parallel TUI rollout".into(),
                objective: "Build modular TUI swarm commands".into(),
                status: SwarmStatus::Active,
                plan_confirmed: true,
                member_count: 3,
                working_count: 2,
                waiting_count: 0,
                paused_approval_count: 1,
                latest_seq: 12,
                summary: Some("Verifier checking final diff".into()),
            }),
        },
    };
    app.apply_system_notice(101, active_notice);

    let transcript = interactive_transcript_text(&app);
    assert!(transcript.contains("[Active]"));
    assert!(transcript.contains("3 members (2 working, 0 waiting) · #12 · 1 pending approval(s)"));
    assert!(transcript.contains("Verifier checking final diff"));
    assert_eq!(app.swarm_panel.pending_approval_count, 1);
    assert_eq!(app.swarm_panel.last_board_seq, Some(12));
}

#[tokio::test]
async fn help_and_command_suggestions_list_swarm() {
    let (mut app, _) = app_with_session();
    app.execute_command("/help").await.unwrap();
    assert!(interactive_transcript_text(&app).contains("/swarm"));
    assert!(CommandSuggestion::all()
        .iter()
        .any(|cmd| cmd.insert_text == "/swarm"));
}

#[test]
fn parser_supports_start_new_and_resume_subcommands() {
    use super::parser::{parse_swarm_command, SwarmSubcommand};

    assert_eq!(
        parse_swarm_command("start Build feature").unwrap(),
        SwarmSubcommand::Start {
            objective: "Build feature".into(),
        }
    );
    assert_eq!(
        parse_swarm_command("Build feature").unwrap(),
        SwarmSubcommand::Start {
            objective: "Build feature".into(),
        }
    );
    assert_eq!(
        parse_swarm_command("new Fresh swarm").unwrap(),
        SwarmSubcommand::New {
            objective: "Fresh swarm".into(),
        }
    );
    assert_eq!(
        parse_swarm_command("resume swarm_1 Follow up").unwrap(),
        SwarmSubcommand::Resume {
            raw_args: "swarm_1 Follow up".into(),
        }
    );
    assert!(parse_swarm_command("start").is_err());
    assert!(parse_swarm_command("new").is_err());
    assert!(parse_swarm_command("resume").is_err());

    let help = super::render::format_swarm_help();
    assert!(help.contains("/swarm start <objective>"));
    assert!(help.contains("/swarm new <objective>"));
    assert!(help.contains("/swarm resume [swarm_id] <objective>"));
}

#[tokio::test]
async fn swarm_start_reuses_terminal_or_active_swarm_while_new_creates_fresh_swarm() {
    let (mut app, state) = app_with_session();

    // 1. Fresh session -> /swarm start creates swarm_1.
    app.execute_command("/swarm start Round 1").await.unwrap();
    app.execute_command("/swarm confirm swarm_1").await.unwrap();
    {
        let mut guard = state.lock().unwrap();
        guard.swarm.swarms[0].status = SwarmStatus::Completed;
        guard.swarm.swarms[0].closed_at = Some(50);
        guard.swarm.members.push(sample_member(
            "swarm_1",
            "verifier",
            SwarmMemberRole::Verifier,
            SwarmWorkspaceMode::Inherit,
            SwarmMemberActivityState::Waiting,
            2,
            None,
            None,
        ));
    }

    // 2. Completed swarm -> /swarm start reuses swarm_1 via resume_swarm!
    app.execute_command("/swarm start Round 2").await.unwrap();
    {
        let guard = state.lock().unwrap();
        assert_eq!(guard.swarm.start_requests.len(), 1);
        assert_eq!(guard.swarm.resume_requests.len(), 1);
        assert_eq!(guard.swarm.resume_requests[0].swarm_id, "swarm_1");
        assert_eq!(guard.swarm.resume_requests[0].objective, "Round 2");
        assert_eq!(guard.swarm.swarms[0].status, SwarmStatus::Active);
    }
    let transcript = interactive_transcript_text(&app);
    assert!(transcript.contains("Swarm resumed:"));
    assert!(transcript.contains("@verifier"));

    // 3. Explicit /swarm resume with explicit swarm_id works on Active/Cancelled swarms.
    app.execute_command("/swarm cancel swarm_1 Done for now")
        .await
        .unwrap();
    app.execute_command("/swarm resume swarm_1 Round 3")
        .await
        .unwrap();
    {
        let guard = state.lock().unwrap();
        assert_eq!(guard.swarm.resume_requests.len(), 2);
        assert_eq!(guard.swarm.resume_requests[1].swarm_id, "swarm_1");
        assert_eq!(guard.swarm.resume_requests[1].objective, "Round 3");
        assert_eq!(guard.swarm.swarms[0].status, SwarmStatus::Active);
    }

    // 4. Explicit /swarm new forces start_swarm when no active/pending swarm exists.
    app.execute_command("/swarm cancel swarm_1 Retire")
        .await
        .unwrap();
    app.execute_command("/swarm new Brand new swarm")
        .await
        .unwrap();
    {
        let guard = state.lock().unwrap();
        assert_eq!(guard.swarm.start_requests.len(), 2);
        assert_eq!(guard.swarm.start_requests[1].objective, "Brand new swarm");
        assert_eq!(guard.swarm.swarms.len(), 2);
    }
}
