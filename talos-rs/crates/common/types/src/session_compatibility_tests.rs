use super::*;
use crate::StartTurnRequest;
use serde_json::{json, Value};

fn legacy_session() -> Value {
    json!({
        "nodeId": "embedded", "id": "session-1", "sessionKind": "standard",
        "title": "Legacy conversation", "userId": "user-1",
        "sourceType": "http", "sourceProvider": "sdk",
        "modelSelection": {"modelRef": {"provider": "mock", "id": "test"}, "reasoningEffort": null},
        "configuredDefaultMode": "fullAccess", "effectiveMode": "fullAccess",
        "createdAt": 1, "lastActivity": 2, "messageCount": 0,
        "usage": SessionUsage::default(), "projectId": null,
        "currentDirectory": null, "pinned": false
    })
}

#[test]
fn ordinary_session_get_and_list_preserve_legacy_wire_shape() {
    let get_wire = json!({"session": legacy_session()});
    let get: SessionGetResponse = serde_json::from_value(get_wire.clone()).unwrap();
    assert_eq!(get.session.agent_id, None);
    assert_eq!(serde_json::to_value(get).unwrap(), get_wire);

    let mut row = legacy_session();
    row["hasActiveTurn"] = json!(false);
    let list_wire = json!({"sessions": [row]});
    let list: SessionListResponse = serde_json::from_value(list_wire.clone()).unwrap();
    assert_eq!(list.sessions[0].session.agent_id, None);
    assert_eq!(serde_json::to_value(list).unwrap(), list_wire);
}

#[test]
fn personal_agent_identity_survives_session_wire_roundtrip() {
    let mut wire = legacy_session();
    wire["agentId"] = json!("reviewer");
    let session: SessionInfo = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(session.agent_id.as_deref(), Some("reviewer"));
    assert_eq!(serde_json::to_value(session).unwrap(), wire);
}

#[test]
fn ordinary_turn_and_list_requests_preserve_legacy_wire_shape() {
    let legacy_get = json!({"sessionId": "session-1"});
    let get: SessionGetRequest = serde_json::from_value(legacy_get.clone()).unwrap();
    assert!(!get.include_agent_identity);
    assert_eq!(serde_json::to_value(get.clone()).unwrap(), legacy_get);
    let opted_in_get = SessionGetRequest {
        include_agent_identity: true,
        ..get
    };
    assert_eq!(
        serde_json::to_value(opted_in_get).unwrap(),
        json!({"sessionId": "session-1", "includeAgentIdentity": true})
    );
    let legacy_turn = json!({
        "nodeId": null, "sessionId": "session-1", "input": {"content": [{"type": "text", "text": "hello"}]},
        "gitPlacement": null, "modelSelection": null, "userPermissionMode": null,
        "projectId": null, "currentDirectory": null, "clientRequestId": null
    });
    let turn: StartTurnRequest = serde_json::from_value(legacy_turn.clone()).unwrap();
    assert_eq!(turn.agent_id, None);
    assert_eq!(serde_json::to_value(turn.clone()).unwrap(), legacy_turn);
    let mut explicit_null = legacy_turn.clone();
    explicit_null["agentId"] = Value::Null;
    assert_eq!(
        serde_json::from_value::<StartTurnRequest>(explicit_null).unwrap(),
        turn
    );

    let legacy_list = json!({"nodeId": null, "projectId": null, "limit": null, "offset": null});
    let list: SessionListRequest = serde_json::from_value(legacy_list.clone()).unwrap();
    assert!(!list.include_agent_identity);
    assert_eq!(serde_json::to_value(list.clone()).unwrap(), legacy_list);
    let mut expected_list = legacy_list;
    expected_list["includeAgentIdentity"] = json!(true);
    assert_eq!(
        serde_json::to_value(SessionListRequest {
            include_agent_identity: true,
            ..list
        })
        .unwrap(),
        expected_list
    );

    let mut selected_turn = turn;
    selected_turn.agent_id = Some("reviewer".into());
    let mut expected_turn = legacy_turn;
    expected_turn["agentId"] = json!("reviewer");
    assert_eq!(serde_json::to_value(selected_turn).unwrap(), expected_turn);
}
