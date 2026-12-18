use std::sync::{Arc, Mutex};

use serde_json::json;
use talos_types::{
    AgentCaller, ModelRef, ModelSelection, SwarmBoardListResponse, SwarmBoardPost,
    SwarmBoardPostArgs, SwarmBoardPostKind, SwarmBoardPostOutcome, SwarmBoardReadArgs,
    SwarmManagementAction, SwarmMemberRole, SwarmWorkspaceMode,
};

use super::*;
use crate::{register_swarm_tools, SwarmControlFuture, ToolDispatchOutcome, ToolRegistry};

struct RecordingSwarmControl {
    requests: Mutex<Vec<SwarmToolRequest>>,
    result: SwarmControlResult,
}

impl SwarmControl for RecordingSwarmControl {
    fn execute(&self, request: SwarmToolRequest) -> SwarmControlFuture<'_> {
        self.requests.lock().unwrap().push(request);
        let result = self.result.clone();
        Box::pin(async move { Ok(result) })
    }
}

fn sample_post(seq: u64, body: String) -> SwarmBoardPost {
    SwarmBoardPost {
        swarm_id: "swarm-1".into(),
        seq,
        sender: "parser".into(),
        recipients: vec!["@verifier".into()],
        kind: SwarmBoardPostKind::Handoff,
        outcome: Some(SwarmBoardPostOutcome::Done),
        reply_to_seq: Some(1),
        body,
        evidence: None,
        created_at: 100,
    }
}

fn recording(result: SwarmControlResult) -> Arc<RecordingSwarmControl> {
    Arc::new(RecordingSwarmControl {
        requests: Mutex::new(Vec::new()),
        result,
    })
}

fn runtime_context(control: Arc<dyn SwarmControl>) -> ToolContext {
    let mut context = ToolContext::new("coord-session", "user-1")
        .with_turn_id("turn-1")
        .with_agent_id("default")
        .with_swarm_control(control);
    context.bind_current_call_id("call-1");
    context
}

#[tokio::test]
async fn swarm_management_variants_forward_trusted_caller_and_actions() {
    let model_selection = ModelSelection::without_reasoning(ModelRef {
        provider: "anthropic".into(),
        id: "claude-sonnet".into(),
    });
    let cases: [(Value, SwarmAction); 7] = [
        (
            json!({
                "type": "planPreview",
                "objective": "Ship Wave 2",
                "successCriteria": ["green nextest"],
                "maxConcurrency": 4
            }),
            SwarmManagementAction::PlanPreview {
                objective: "Ship Wave 2".into(),
                success_criteria: vec!["green nextest".into()],
                members: Vec::new(),
                max_concurrency: Some(4),
                budget: None,
                cost_warning: None,
                rationale: None,
            }
            .into(),
        ),
        (
            json!({
                "type": "add",
                "name": "parser",
                "role": "worker",
                "workspaceMode": "worktree",
                "ownedPaths": ["src/parser.rs"],
                "brief": "Implement parser"
            }),
            SwarmManagementAction::Add {
                name: "parser".into(),
                count: None,
                role: Some(SwarmMemberRole::Worker),
                model_selection: None,
                workspace_mode: Some(SwarmWorkspaceMode::Worktree),
                owned_paths: vec!["src/parser.rs".into()],
                exclusions: Vec::new(),
                dependencies: Vec::new(),
                dod: Vec::new(),
                checks: Vec::new(),
                brief: "Implement parser".into(),
            }
            .into(),
        ),
        (
            json!({"type": "status"}),
            SwarmManagementAction::Status {}.into(),
        ),
        (
            json!({
                "type": "model",
                "memberName": "parser",
                "modelSelection": serde_json::to_value(&model_selection).unwrap()
            }),
            SwarmManagementAction::Model {
                member_name: "parser".into(),
                model_selection,
            }
            .into(),
        ),
        (
            json!({"type": "land", "memberName": "parser", "commitMessage": "Merge parser"}),
            SwarmManagementAction::Land {
                member_name: "parser".into(),
                commit_message: Some("Merge parser".into()),
            }
            .into(),
        ),
        (
            json!({"type": "kill", "memberName": "parser", "forceDiscard": false}),
            SwarmManagementAction::Kill {
                member_name: "parser".into(),
                force_discard: false,
            }
            .into(),
        ),
        (
            json!({"type": "complete", "summary": "All verified", "skippedChecks": ["e2e"]}),
            SwarmManagementAction::Complete {
                summary: "All verified".into(),
                failed: false,
                failed_checks: Vec::new(),
                skipped_checks: vec!["e2e".into()],
                open_blockers: Vec::new(),
                evidence: None,
            }
            .into(),
        ),
    ];

    let control = recording(SwarmControlResult::BoardPost {
        post: sample_post(1, "ok".into()),
    });
    for (input, _) in &cases {
        SwarmTool
            .execute_payload(input.clone(), runtime_context(control.clone()))
            .await
            .unwrap();
    }

    let recorded = control.requests.lock().unwrap();
    assert_eq!(recorded.len(), cases.len());
    for (request, (_, expected_action)) in recorded.iter().zip(cases.iter()) {
        assert_eq!(
            request,
            &SwarmToolRequest {
                caller: AgentCaller {
                    session_id: "coord-session".into(),
                    turn_id: "turn-1".into(),
                    agent_id: "default".into(),
                },
                call_id: "call-1".into(),
                action: expected_action.clone(),
            }
        );
    }
}

#[tokio::test]
async fn board_post_and_board_read_dispatch_through_registry_without_sandbox_prompts() {
    let registry = ToolRegistry::new();
    register_swarm_tools(&registry);
    let post_control = recording(SwarmControlResult::BoardPost {
        post: sample_post(4, "Ready for review".into()),
    });

    let post_call = registry
        .build_function_invocation(
            "call-post",
            "board_post",
            json!({
                "recipients": ["@verifier"],
                "kind": "handoff",
                "outcome": "done",
                "replyToSeq": 1,
                "body": "Ready for review"
            }),
        )
        .unwrap();
    let context = registry
        .build_context("member-session-1", "user-1", None)
        .with_turn_id("member-turn-2")
        .with_agent_id("default")
        .with_swarm_control(post_control.clone());
    let ToolDispatchOutcome::Executed { payload } = registry
        .execute_invocation_with_context(post_call, context)
        .await
        .unwrap()
    else {
        panic!("board_post must execute without sandbox approval prompts");
    };
    assert_eq!(
        payload.structured_content().unwrap()["operation"],
        "boardPost"
    );
    assert_eq!(
        *post_control.requests.lock().unwrap(),
        vec![SwarmToolRequest {
            caller: AgentCaller {
                session_id: "member-session-1".into(),
                turn_id: "member-turn-2".into(),
                agent_id: "default".into(),
            },
            call_id: "call-post".into(),
            action: SwarmBoardPostArgs {
                recipients: vec!["@verifier".into()],
                kind: SwarmBoardPostKind::Handoff,
                outcome: Some(SwarmBoardPostOutcome::Done),
                reply_to_seq: Some(1),
                body: "Ready for review".into(),
                evidence: None,
            }
            .into(),
        }]
    );

    let read_control = recording(SwarmControlResult::BoardRead {
        page: SwarmBoardListResponse {
            swarm_id: "swarm-1".into(),
            latest_seq: 4,
            posts: vec![sample_post(4, "Ready for review".into())],
            has_more: false,
        },
    });
    let read_call = registry
        .build_function_invocation(
            "call-read",
            "board_read",
            json!({"afterSeq": 1, "limit": 20, "recipient": "@verifier"}),
        )
        .unwrap();
    let read_ctx = registry
        .build_context("member-session-1", "user-1", None)
        .with_turn_id("member-turn-2")
        .with_agent_id("default")
        .with_swarm_control(read_control.clone());
    let ToolDispatchOutcome::Executed { payload } = registry
        .execute_invocation_with_context(read_call, read_ctx)
        .await
        .unwrap()
    else {
        panic!("board_read must execute without sandbox approval prompts");
    };
    assert_eq!(
        payload.structured_content().unwrap()["operation"],
        "boardRead"
    );
    assert_eq!(
        *read_control.requests.lock().unwrap(),
        vec![SwarmToolRequest {
            caller: AgentCaller {
                session_id: "member-session-1".into(),
                turn_id: "member-turn-2".into(),
                agent_id: "default".into(),
            },
            call_id: "call-read".into(),
            action: SwarmBoardReadArgs {
                after_seq: Some(1),
                before_seq: None,
                limit: Some(20),
                sender: None,
                recipient: Some("@verifier".into()),
            }
            .into(),
        }]
    );
}

#[tokio::test]
async fn rejects_spoofed_caller_fields_board_variants_on_swarm_and_missing_runtime_identity() {
    let control = recording(SwarmControlResult::BoardPost {
        post: sample_post(5, "ok".into()),
    });
    let registry = ToolRegistry::new();
    register_swarm_tools(&registry);

    for (tool_name, invalid_args) in [
        ("swarm", json!({"type": "boardRead", "limit": 5})),
        (
            "swarm",
            json!({"type": "boardPost", "kind": "update", "body": "hi"}),
        ),
        (
            "swarm",
            json!({"type": "status", "caller": {"sessionId": "spoof"}}),
        ),
        (
            "board_post",
            json!({"kind": "update", "body": "hi", "sender": "monitor"}),
        ),
        ("board_read", json!({"limit": 10, "sessionId": "spoof"})),
    ] {
        let call = registry
            .build_function_invocation("bad", tool_name, invalid_args)
            .unwrap();
        let failure = registry
            .execute_invocation_with_context(call, runtime_context(control.clone()))
            .await
            .unwrap_err();
        assert!(failure.error().is_code(ErrorCode::ToolExecutionFailed));
    }
    assert!(control.requests.lock().unwrap().is_empty());

    let missing_turn = ToolContext::new("coord-session", "user-1")
        .with_agent_id("default")
        .with_swarm_control(control);
    let err = BoardReadTool
        .execute_payload(json!({}), missing_turn)
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::ToolExecutionFailed));
}

#[test]
fn schemas_preserve_top_level_object_and_bound_oversized_results_to_32kb() {
    let swarm_schema = SwarmTool.parameters_schema().unwrap();
    assert_eq!(swarm_schema["type"], "object");
    assert_eq!(swarm_schema["required"], json!(["type"]));
    let expected_types = json!([
        "planPreview",
        "add",
        "status",
        "model",
        "land",
        "kill",
        "complete"
    ]);
    assert_eq!(swarm_schema["properties"]["type"]["enum"], expected_types);
    let post_schema = BoardPostTool.parameters_schema().unwrap();
    assert!(post_schema["properties"].get("sender").is_none());

    let huge = SwarmControlResult::BoardRead {
        page: SwarmBoardListResponse {
            swarm_id: "swarm-1".into(),
            latest_seq: 64,
            posts: (1..=64)
                .map(|seq| sample_post(seq, "board-entry ".repeat(200)))
                .collect(),
            has_more: true,
        },
    };
    let payload = swarm_payload(huge).unwrap();
    let value = payload.structured_content().unwrap();
    assert_eq!(value["operation"], "boardRead");
    assert_eq!(value["truncated"], true);
    assert!(value.to_string().len() <= RESULT_BYTES);
}
