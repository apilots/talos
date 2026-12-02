use crate::requests::{ClientRequest, ClientRequestParams};
use crate::ClientMethod;
use serde_json::json;

#[test]
fn native_management_retains_the_page_proof_and_typed_setup() {
    let value = json!({
        "sessionId":"empty-destination",
        "command":{"type":"fork","target":{"type":"listEntry","sessionId":"native-source","pageCursor":"","archived":"only"},
        "cursorId":"announced-cursor","configOptions":[{"configId":"enabled","value":{"type":"boolean","value":false}}]}
    });
    let request = ClientRequest::decode("session/manageNative", Some(value.clone())).unwrap();
    assert_eq!(request.method, ClientMethod::SessionManageNative);
    assert_eq!(request.params.method(), ClientMethod::SessionManageNative);
    let ClientRequestParams::SessionManageNative(body) = request.params else {
        panic!("native management request");
    };
    assert_eq!(serde_json::to_value(body).unwrap(), value);
}

#[test]
fn empty_creation_is_typed_and_keeps_authoritative_computer_scope() {
    let value = json!({"nodeId":"computer-a","sessionId":"destination","modelSelection":null,"userPermissionMode":null,"projectId":null,"currentDirectory":"/workspace"});
    let mut request = ClientRequest::decode("session/create", Some(value.clone())).unwrap();
    assert_eq!(request.method, ClientMethod::SessionCreate);
    assert_eq!(request.params.computer_target(), Some("computer-a"));
    assert!(request.params.bind_computer_target("computer-b").is_err());
    let ClientRequestParams::SessionCreate(body) = request.params else {
        panic!("empty creation request");
    };
    assert_eq!(serde_json::to_value(body).unwrap(), value);
    let mut with_input = value;
    with_input["input"] = json!({"content":[]});
    assert!(ClientRequest::decode("session/create", Some(with_input)).is_err());
}
