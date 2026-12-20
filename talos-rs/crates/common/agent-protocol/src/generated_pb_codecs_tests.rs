use agent_pb as pb;
use pb::{talos_request::Payload, worker_rpc_call::Request as Call};
use talos_error::{ErrorCode, TalosError};
use talos_types::{
    AutomationInputOrigin, AutomationTurnOrigin, BrowserInputMode, DesktopStreamBinding,
    NodeHealth, NodeMode, NodeStatus, ReasoningEffort, ReasoningReplay, SkillsListRequest,
    WorkerDesktopOpen,
};

use crate::{
    automation_pb, connection_pb, desktop_pb, generated_pb_codecs, node_pb, LeaseValidity, NodeAuth,
};

#[test]
fn session_send_roundtrip_preserves_references_and_confirmation() {
    use generated_pb_codecs::*;
    let request = talos_types::SessionSendRequest {
        client_request_id: "request".into(),
        session_id: "destination".into(),
        input: talos_types::SessionSendInput::Forward {
            turn: talos_types::AgentTurnRef::new("source", "original"),
            message_id: "message".into(),
        },
    };
    let reply = talos_types::SessionSendResponse {
        message_id: "input".into(),
        turn: talos_types::AgentTurnRef::new("destination", "active"),
    };
    assert_eq!(
        decode_session_send_request(encode_session_send_request_infallible(request.clone()))
            .unwrap(),
        request
    );
    assert_eq!(
        decode_session_send_response(encode_session_send_response_infallible(reply.clone()))
            .unwrap(),
        reply
    );
    assert!(decode_session_send_request(pb::SessionSendParams::default()).is_err());
}

fn test_invalid() -> TalosError {
    TalosError::new(ErrorCode::InvalidRequest, "invalid test payload")
}

#[test]
fn reasoning_replay_preserves_valid_zero_and_rejects_unknown() {
    assert_eq!(
        generated_pb_codecs::decode_reasoning_replay(0, test_invalid).unwrap(),
        ReasoningReplay::ProtocolDefault
    );
    for (wire, expected) in [
        (0, ReasoningReplay::ProtocolDefault),
        (1, ReasoningReplay::Omit),
        (2, ReasoningReplay::Reasoning),
        (3, ReasoningReplay::ReasoningContent),
    ] {
        assert_eq!(generated_pb_codecs::encode_reasoning_replay(expected), wire);
        assert_eq!(
            generated_pb_codecs::decode_reasoning_replay(wire, test_invalid).unwrap(),
            expected
        );
    }
    for bad in [-1, 4, 99] {
        assert!(generated_pb_codecs::decode_reasoning_replay(bad, test_invalid).is_err());
    }
}

#[test]
fn node_mode_rejects_unspecified_zero_and_unknown_values() {
    for bad in [-1, 0, 3, 99] {
        let err = generated_pb_codecs::decode_node_mode(bad, test_invalid).unwrap_err();
        assert!(err.is_code(ErrorCode::InvalidRequest));
    }
    for mode in [NodeMode::Embedded, NodeMode::Remote] {
        let wire = generated_pb_codecs::encode_node_mode(mode);
        assert_ne!(wire, 0);
        assert_eq!(
            generated_pb_codecs::decode_node_mode(wire, test_invalid).unwrap(),
            mode
        );
    }
}

#[test]
fn reasoning_effort_round_trips_xhigh_variant_alias() {
    let xhigh_wire = generated_pb_codecs::encode_reasoning_effort(ReasoningEffort::XHigh);
    assert_eq!(xhigh_wire, pb::ReasoningEffort::Xhigh as i32);
    assert_eq!(
        generated_pb_codecs::decode_reasoning_effort(xhigh_wire, test_invalid).unwrap(),
        ReasoningEffort::XHigh
    );
    for effort in [
        ReasoningEffort::Light,
        ReasoningEffort::Medium,
        ReasoningEffort::High,
        ReasoningEffort::XHigh,
        ReasoningEffort::Max,
    ] {
        let wire = generated_pb_codecs::encode_reasoning_effort(effort);
        assert_eq!(
            generated_pb_codecs::decode_reasoning_effort(wire, test_invalid).unwrap(),
            effort
        );
    }
    assert!(generated_pb_codecs::decode_reasoning_effort(0, test_invalid).is_err());
    assert!(generated_pb_codecs::decode_reasoning_effort(99, test_invalid).is_err());
}

fn unary_call(payload: Payload, auth: Option<pb::NodeAuth>) -> Call {
    Call::Talos(Box::new(pb::TalosRequest {
        header: auth.map(|auth| pb::RequestHeader {
            auth: Some(auth),
            environment: None,
        }),
        payload: Some(payload),
    }))
}

fn desktop_open() -> Payload {
    Payload::Desktop(pb::DesktopCommand {
        command: Some(pb::desktop_command::Command::DesktopOpen(Box::default())),
    })
}

#[test]
fn connection_auth_extracts_auth_across_boxed_and_present_requests() {
    let auth = pb::NodeAuth {
        node_id: "node-1".into(),
        token: "secret-token".into(),
    };
    for request in [
        Call::WorktreeOperation(Box::new(pb::WorktreeOperationRequest {
            header: Some(pb::RequestHeader {
                auth: Some(auth.clone()),
                environment: None,
            }),
            params: None,
        })),
        Call::MessageQueue(Box::new(pb::MessageQueueRequest {
            auth: Some(auth.clone()),
            ..Default::default()
        })),
        Call::ForkSessionHistory(Box::new(pb::ForkSessionHistoryRequest {
            auth: Some(auth.clone()),
            params: None,
            caller: None,
        })),
        unary_call(desktop_open(), Some(auth.clone())),
        unary_call(
            Payload::Skill(pb::SkillCommand {
                command: Some(pb::skill_command::Command::List(Default::default())),
            }),
            Some(auth.clone()),
        ),
    ] {
        assert_eq!(connection_pb::auth(&request), Some(&auth));
    }
    let missing_auth = unary_call(
        Payload::Plugins(pb::PluginCommand {
            command: Some(pb::plugin_command::Command::UpdateMcpCredentials(
                Box::default(),
            )),
        }),
        None,
    );
    assert_eq!(connection_pb::auth(&missing_auth), None);
}

#[test]
fn desktop_skills_automation_and_node_codecs_round_trip_and_validate() {
    let binding = DesktopStreamBinding {
        stream_id: "00000000-0000-4000-8000-000000000001".into(),
        target_id: "managed".into(),
        viewer_id: "00000000-0000-4000-8000-000000000002".into(),
        generation: "00000000-0000-4000-8000-000000000003".into(),
        input_mode: BrowserInputMode::Control,
        controller_id: Some("00000000-0000-4000-8000-000000000002".into()),
        input_epoch: Some(7),
    };
    let open = WorkerDesktopOpen {
        binding: binding.clone(),
        nonce: "00000000-0000-4000-8000-000000000004".into(),
    };
    let encoded_binding = desktop_pb::encode_binding(binding.clone()).unwrap();
    assert_eq!(
        desktop_pb::decode_binding(Some(encoded_binding)).unwrap(),
        binding
    );
    let encoded_open = desktop_pb::encode_desktop_open_params(open.clone()).unwrap();
    let decoded_open = desktop_pb::decode_desktop_open_params(Some(encoded_open)).unwrap();
    assert_eq!(decoded_open.binding, open.binding);
    assert_eq!(decoded_open.nonce, open.nonce);
    assert!(desktop_pb::decode_binding(None).is_err());
    assert!(desktop_pb::encode_binding(DesktopStreamBinding {
        controller_id: Some("not-a-uuid".into()),
        ..binding
    })
    .is_err());

    let skills_req = SkillsListRequest {
        node_id: None,
        include_disabled: true,
    };
    let encoded_skills =
        generated_pb_codecs::encode_skills_list_params(skills_req.clone()).unwrap();
    assert_eq!(
        generated_pb_codecs::decode_skills_list_params(encoded_skills).unwrap(),
        skills_req
    );

    let selector = talos_types::SkillSelector::selection("review", "skills/review");
    let encoded = generated_pb_codecs::encode_skill_selector(selector.clone()).unwrap();
    assert_eq!(
        generated_pb_codecs::decode_skill_selector(encoded).unwrap(),
        selector
    );
    // Read rejects an empty selector, while resolve can report it as a warning.
    let empty = generated_pb_codecs::decode_skill_selector(pb::SkillSelector::default()).unwrap();
    assert!(empty.validate().is_err());

    let origin = AutomationInputOrigin {
        message_id: "msg-1".into(),
        origin: AutomationTurnOrigin::Goal {
            goal_id: "goal-1".into(),
            objective_revision: 3,
        },
    };
    let encoded_origin = automation_pb::encode_input_origin(origin.clone());
    assert_eq!(
        automation_pb::decode_input_origin(encoded_origin).unwrap(),
        origin
    );

    let command = crate::WorkerAutomationCommand {
        owner: "owner".into(),
        action: crate::WorkerAutomationAction::Import(crate::AutomationImport {
            turns: vec![crate::ImportedOrigin {
                turn_id: "turn".into(),
                input: origin,
                accounted_tokens: u64::MAX,
                loop_decision: None,
            }],
            ..Default::default()
        }),
    };
    let encoded = generated_pb_codecs::encode_worker_automation_command_infallible(command.clone());
    assert_eq!(
        generated_pb_codecs::decode_worker_automation_command(encoded).unwrap(),
        command
    );
    let reply = crate::WorkerAutomationReply {
        snapshot: talos_types::SessionAutomationSnapshot {
            session_id: "s".into(),
            goal: None,
            loops: vec![],
        },
        result: None,
        list: None,
        revision: 42,
    };
    let receipt = generated_pb_codecs::encode_worker_automation_reply_infallible(reply.clone());
    assert_eq!(
        generated_pb_codecs::decode_worker_automation_reply(receipt).unwrap(),
        reply
    );

    let auth = NodeAuth {
        node_id: "node-1".into(),
        token: "token-1".into(),
    };
    let decoded_auth = node_pb::decode_auth(Some(node_pb::encode_auth(auth.clone()))).unwrap();
    assert_eq!(decoded_auth.node_id, auth.node_id);
    assert_eq!(decoded_auth.token, auth.token);
    assert!(node_pb::decode_auth(None).is_err());

    let validity = LeaseValidity {
        expires_at: 200,
        server_at: 100,
    };
    let decoded_validity = node_pb::decode_validity(node_pb::encode_validity(validity)).unwrap();
    assert_eq!(decoded_validity.expires_at, validity.expires_at);
    assert_eq!(decoded_validity.server_at, validity.server_at);

    for status in [NodeStatus::Enabled, NodeStatus::Disabled] {
        assert_eq!(
            node_pb::decode_status(node_pb::encode_status(status)).unwrap(),
            status
        );
    }
    for health in [
        NodeHealth::Unknown,
        NodeHealth::Healthy,
        NodeHealth::Degraded,
    ] {
        assert_eq!(
            node_pb::decode_health(node_pb::encode_health(health)).unwrap(),
            health
        );
    }
    assert!(node_pb::decode_status(0).is_err());
    assert!(node_pb::decode_health(0).is_err());
}

#[test]
fn control_call_and_capability_routing_cover_control_and_module_variants() {
    use crate::worker_capability;

    for control_req in [
        Call::SubmitInput(Box::default()),
        Call::Interrupt(Box::default()),
        Call::Shutdown(Box::default()),
        Call::SetRegistrationAdmission(Box::default()),
    ] {
        assert!(connection_pb::is_control_call(&control_req));
    }
    for normal_req in [
        Call::Start(Box::default()),
        Call::CompactSession(Box::default()),
        Call::WorktreeOperation(Box::default()),
    ] {
        assert!(!connection_pb::is_control_call(&normal_req));
    }

    for (payload, expected) in [
        (
            Payload::Skill(pb::SkillCommand {
                command: Some(pb::skill_command::Command::List(Default::default())),
            }),
            worker_capability::SKILLS,
        ),
        (
            Payload::Browser(pb::BrowserCommand {
                command: Some(pb::browser_command::Command::Execute(Default::default())),
            }),
            worker_capability::BROWSER,
        ),
        (
            Payload::Plugins(pb::PluginCommand {
                command: Some(pb::plugin_command::Command::ListPlugins(Box::default())),
            }),
            worker_capability::PLUGINS,
        ),
        (
            Payload::Environment(pb::EnvironmentCommand {
                command: Some(pb::environment_command::Command::WorkspaceInfo(
                    Box::default(),
                )),
            }),
            worker_capability::ENVIRONMENT,
        ),
        (
            Payload::Config(pb::ConfigCommand {
                command: Some(pb::config_command::Command::GetConfig(Box::default())),
            }),
            worker_capability::CONFIG,
        ),
        (
            Payload::Memory(pb::MemoryCommand {
                command: Some(pb::memory_command::Command::GetMemory(Box::default())),
            }),
            worker_capability::MEMORY,
        ),
        (desktop_open(), worker_capability::DESKTOP),
    ] {
        let call = unary_call(payload, None);
        assert!(!connection_pb::is_control_call(&call));
        assert_eq!(
            worker_capability::required_capability_for_call(&call),
            expected
        );
    }

    for (command, seconds) in [
        (pb::plugin_command::Command::ListPlugins(Box::default()), 10),
        (
            pb::plugin_command::Command::AddPluginSource(Box::default()),
            60,
        ),
        (
            pb::plugin_command::Command::PreparePluginChange(Box::default()),
            600,
        ),
        (
            pb::plugin_command::Command::InstallPlugin(Box::default()),
            300,
        ),
        (
            pb::plugin_command::Command::StartMcpAuthentication(Box::default()),
            60,
        ),
    ] {
        let request = pb::TalosRequest {
            header: None,
            payload: Some(pb::talos_request::Payload::Plugins(pb::PluginCommand {
                command: Some(command),
            })),
        };
        assert_eq!(
            connection_pb::submit_request_timeout(&request),
            std::time::Duration::from_secs(seconds)
        );
    }

    assert_eq!(
        worker_capability::required_capability_for_call(&Call::Start(Box::default())),
        worker_capability::HARNESS
    );
    assert_eq!(
        worker_capability::required_capability_for_call(&Call::SubmitInput(Box::default())),
        worker_capability::HARNESS
    );
    assert_eq!(
        worker_capability::required_capability_for_call(&Call::ReadSessionExecutionState(
            Box::default()
        )),
        worker_capability::RESOURCES
    );
    assert_eq!(
        worker_capability::required_capability_for_call(&Call::WorktreeOperation(Box::default())),
        worker_capability::ENVIRONMENT
    );
}
