use talos_agent_api::{
    AgentMessage, AgentMessageBlock, AgentMessageBlockContent, AgentMessageBlockStatus,
    AgentMessageRole, AgentMessageStatus, AgentUserContent,
};
use talos_config::EffectiveWorkspace;
use talos_types::{ModelRef, ModelSelection, UserPermissionMode};

use crate::{AgentContext, AgentRunIntent, AgentRunParams, AgentSessionContext};

#[test]
fn responding_requires_one_identified_user_action() {
    let mut params = run_params();
    params.intent = AgentRunIntent::RespondUserAction;
    assert!(params.validate().is_err());
    params.input.blocks = vec![response()];
    params.validate().unwrap();
    assert_eq!(params.user_action_response().unwrap().0, "action-1");
    params.input.blocks.push(response());
    assert!(params.validate().is_err());
    params.input.blocks.truncate(1);
    if let AgentMessageBlockContent::UserContent(AgentUserContent::UserActionResponse {
        action_id,
        ..
    }) = &mut params.input.blocks[0].content
    {
        action_id.clear();
    }
    assert!(params.validate().is_err());
}

#[test]
fn starting_cannot_bypass_the_user_action_intent() {
    let mut params = run_params();
    params.input.blocks = vec![response()];
    assert!(params.validate().is_err());
}

#[test]
fn worker_intents_survive_protobuf_without_provider_restore_inputs() {
    let config = talos_config::Config::default().with_workspace_definition(
        talos_config::WorkspaceDefinition::new("workspace-1", "/tmp/workspace-1"),
    );
    for intent in [AgentRunIntent::Start, AgentRunIntent::RespondUserAction] {
        let mut params = run_params();
        params.intent = intent.clone();
        params.context.session.workspace =
            config.resolve_workspace("workspace-1", "user-1").unwrap();
        if intent == AgentRunIntent::RespondUserAction {
            params.input.blocks = vec![response()];
        }
        for private in ["checkpoint", "continuation"] {
            let mut rejected = serde_json::to_value(&params).unwrap();
            rejected
                .as_object_mut()
                .unwrap()
                .insert(private.into(), serde_json::Value::Null);
            assert!(serde_json::from_value::<AgentRunParams>(rejected).is_err());
        }
        let wire = crate::harness_pb::encode_run_params(params.clone()).unwrap();
        assert_eq!(
            crate::harness_pb::decode_run_params(wire.clone(), &config).unwrap(),
            params
        );
        for invalid in [0, 999] {
            let mut malformed = wire.clone();
            malformed.admission = Some(agent_pb::run_params::Admission::Intent(invalid));
            assert!(crate::harness_pb::decode_run_params(malformed, &config)
                .unwrap_err()
                .is_code(talos_error::ErrorCode::InvalidRequest));
        }
    }
}

fn response() -> AgentMessageBlock {
    AgentMessageBlock {
        block_id: "response-1".into(),
        status: AgentMessageBlockStatus::Completed,
        content: AgentMessageBlockContent::UserContent(AgentUserContent::UserActionResponse {
            action_id: "action-1".into(),
            response: talos_types::UserActionResponse::SandboxApproval(
                talos_types::SandboxApprovalDecision::AllowOnce,
            ),
        }),
        started_at: 1,
        completed_at: Some(1),
    }
}

#[test]
fn input_must_be_one_completed_user_message_for_the_same_turn() {
    let mut params = run_params();
    params.input.role = AgentMessageRole::Agent;
    assert!(params.validate().is_err());

    params.input.role = AgentMessageRole::User;
    params.input.turn_id = "another-turn".to_owned();
    assert!(params.validate().is_err());
}

fn run_params() -> AgentRunParams {
    AgentRunParams {
        session_input: None,
        subagent_limit: None,
        command: None,
        automation_origin: None,
        context: AgentContext {
            tree_identity: talos_types::SessionTreeIdentity::Primary,
            history_cursor: None,
            session: AgentSessionContext {
                definition: None,
                agent_id: "default".to_owned(),
                session_id: "session-1".to_owned(),
                workspace: EffectiveWorkspace {
                    workspace_id: "workspace-1".to_owned(),
                    user_id: "user-1".to_owned(),
                    root: "/tmp/workspace-1".into(),
                },
            },
            turn_id: "turn-1".to_owned(),
            project_id: None,
            working_directory: None,
            environment: None,
            model: None,
            model_selection: ModelSelection::without_reasoning(ModelRef {
                provider: "test".to_owned(),
                id: "model".to_owned(),
            }),
            permission_mode: Some(UserPermissionMode::FullAccess),
        },
        input: AgentMessage {
            message_id: "message-user-1".to_owned(),
            turn_id: "turn-1".to_owned(),
            role: AgentMessageRole::User,
            status: AgentMessageStatus::Completed,
            blocks: Vec::new(),
            created_at: 1,
            completed_at: Some(1),
        },
        intent: AgentRunIntent::Start,
    }
}

#[test]
fn retry_carries_the_source_and_older_workers_cannot_decode_it_as_start() {
    use prost::Message;
    #[derive(Clone, PartialEq, Message)]
    struct PreviousRun {
        #[prost(int32, tag = "8")]
        intent: i32,
    }
    let config = talos_config::Config::default().with_workspace_definition(
        talos_config::WorkspaceDefinition::new("workspace-1", "/tmp/workspace-1"),
    );
    let mut params = run_params();
    params.context.session.workspace = config.resolve_workspace("workspace-1", "user-1").unwrap();
    params.intent = AgentRunIntent::Retry {
        retry_of_message_id: "source_with_underscores".into(),
    };
    assert!(params.validate().is_err());
    params.command = Some(crate::AgentCommandIdentity {
        command: talos_types::IdempotentCommand::TurnSubmission,
        idempotency_key: "opaque".into(),
        request_id: "request".into(),
        request_hash: "payload-hash".into(),
    });
    let wire = crate::harness_pb::encode_run_params(params.clone()).unwrap();
    let previous = PreviousRun::decode(wire.encode_to_vec().as_slice()).unwrap();
    assert_eq!(
        previous.intent,
        agent_pb::AgentRunIntent::Unspecified as i32
    );
    assert_eq!(
        crate::harness_pb::decode_run_params(wire.clone(), &config).unwrap(),
        params
    );
    let mut invalid = wire;
    invalid.admission = Some(agent_pb::run_params::Admission::RetryOfMessageId(
        " ".into(),
    ));
    assert!(crate::harness_pb::decode_run_params(invalid, &config).is_err());
}

#[test]
fn legacy_command_identity_defaults_missing_request_hash() {
    let identity = crate::AgentCommandIdentity {
        command: talos_types::IdempotentCommand::TurnSubmission,
        idempotency_key: "key".into(),
        request_id: "request".into(),
        request_hash: "hash".into(),
    };
    let mut value = serde_json::to_value(identity).unwrap();
    value.as_object_mut().unwrap().remove("request_hash");
    let decoded: crate::AgentCommandIdentity = serde_json::from_value(value).unwrap();
    assert!(decoded.request_hash.is_empty());
}
