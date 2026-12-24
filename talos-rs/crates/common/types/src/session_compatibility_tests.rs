use super::*;
use crate::{AgentProviderKind, ModelListRequest, StartTurnRequest};
use serde_json::{json, Value};

fn session_json(provider_kind: &str, bound_agent_id: Option<&str>) -> Value {
    let mut value = json!({
        "providerKind": provider_kind,
        "nodeId": "local", "id": "session-1", "sessionKind": "standard",
        "title": "Conversation", "userId": "user-1",
        "sourceType": "http", "sourceProvider": "sdk",
        "modelSelection": {"modelRef": {"provider": "mock", "id": "test"}, "reasoningEffort": null},
        "configuredDefaultMode": "fullAccess", "effectiveMode": "fullAccess",
        "createdAt": 1, "lastActivity": 2, "messageCount": 0,
        "usage": SessionUsage::default(), "projectId": null,
        "currentDirectory": null, "pinned": false
    });
    if let Some(agent_id) = bound_agent_id {
        value["boundAgentId"] = json!(agent_id);
    }
    value
}

#[test]
fn session_get_and_list_carry_provider_kind_and_derived_bound_agent_id() {
    let get_wire = json!({"session": session_json("kernel", None)});
    let get: SessionGetResponse = serde_json::from_value(get_wire.clone()).unwrap();
    assert_eq!(get.session.provider_kind, AgentProviderKind::Kernel);
    assert_eq!(get.session.bound_agent_id, None);
    assert_eq!(serde_json::to_value(get).unwrap(), get_wire);

    let mut row = session_json("codex", Some("reviewer"));
    row["hasActiveTurn"] = json!(false);
    let list_wire = json!({"sessions": [row]});
    let list: SessionListResponse = serde_json::from_value(list_wire.clone()).unwrap();
    assert_eq!(
        list.sessions[0].session.provider_kind,
        AgentProviderKind::Codex
    );
    assert_eq!(
        list.sessions[0].session.bound_agent_id.as_deref(),
        Some("reviewer")
    );
    assert_eq!(serde_json::to_value(list).unwrap(), list_wire);
}

#[test]
fn start_turn_model_list_and_session_requests_use_provider_kind_and_reject_legacy_fields() {
    let get_wire = json!({"sessionId": "session-1"});
    let get: SessionGetRequest = serde_json::from_value(get_wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(get).unwrap(), get_wire);
    let legacy_get = json!({"sessionId": "session-1", "includeAgentIdentity": true});
    assert!(serde_json::from_value::<SessionGetRequest>(legacy_get).is_err());

    let turn_wire = json!({
        "providerKind": "codex",
        "nodeId": null, "sessionId": "session-1",
        "input": {"content": [{"type": "text", "text": "hello"}]},
        "gitPlacement": null, "modelSelection": null, "userPermissionMode": null,
        "projectId": null, "currentDirectory": null, "clientRequestId": null
    });
    let turn: StartTurnRequest = serde_json::from_value(turn_wire.clone()).unwrap();
    assert_eq!(turn.provider_kind, Some(AgentProviderKind::Codex));
    assert_eq!(serde_json::to_value(turn).unwrap(), turn_wire);

    let legacy_turn_agent = json!({
        "agentId": "reviewer",
        "nodeId": null, "sessionId": "session-1",
        "input": {"content": [{"type": "text", "text": "hello"}]},
        "gitPlacement": null, "modelSelection": null, "userPermissionMode": null,
        "projectId": null, "currentDirectory": null, "clientRequestId": null
    });
    assert!(serde_json::from_value::<StartTurnRequest>(legacy_turn_agent).is_err());

    let legacy_turn_target = json!({
        "target": {"kind": "provider", "provider": "codex"},
        "nodeId": null, "sessionId": "session-1",
        "input": {"content": [{"type": "text", "text": "hello"}]},
        "gitPlacement": null, "modelSelection": null, "userPermissionMode": null,
        "projectId": null, "currentDirectory": null, "clientRequestId": null
    });
    assert!(serde_json::from_value::<StartTurnRequest>(legacy_turn_target).is_err());

    let list_wire = json!({
        "boundAgentId": "reviewer",
        "nodeId": "local", "projectId": null, "limit": null, "offset": null
    });
    let list: SessionListRequest = serde_json::from_value(list_wire.clone()).unwrap();
    assert_eq!(list.bound_agent_id.as_deref(), Some("reviewer"));
    assert_eq!(list.provider_kind, None);
    assert_eq!(serde_json::to_value(list).unwrap(), list_wire);

    let model_provider = serde_json::from_value::<ModelListRequest>(json!({
        "nodeId": null,
        "providerKind": "claude"
    }))
    .unwrap();
    assert_eq!(
        model_provider.provider_kind,
        Some(AgentProviderKind::Claude)
    );
    assert_eq!(model_provider.agent_id, None);

    let model_agent = serde_json::from_value::<ModelListRequest>(json!({
        "agentId": "reviewer"
    }))
    .unwrap();
    assert_eq!(model_agent.agent_id.as_deref(), Some("reviewer"));
    assert_eq!(model_agent.provider_kind, None);

    assert!(serde_json::from_value::<ModelListRequest>(json!({
        "target": {"kind": "provider", "provider": "claude"}
    }))
    .is_err());
}
