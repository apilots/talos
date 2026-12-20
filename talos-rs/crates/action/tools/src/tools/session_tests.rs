use super::*;

#[test]
fn schema_exposes_session_actions_with_strict_validation() {
    let schema = SessionTool.parameters_schema().unwrap();
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["additionalProperties"], false);
    assert!(schema.get("oneOf").is_none());
    assert_eq!(schema["required"], json!(["action"]));
    assert_eq!(
        schema["properties"]["action"]["enum"],
        json!(["list", "search", "read", "send"])
    );
    assert_eq!(schema["properties"]["limit"]["minimum"], 1);
    assert_eq!(
        schema["properties"]["projectId"]["type"],
        json!(["string", "null"])
    );
    assert_eq!(
        schema["properties"]["cursor"]["type"],
        json!(["string", "null"])
    );
    assert_eq!(
        schema["properties"]["sessionId"]["type"],
        json!(["string", "null"])
    );
    assert_eq!(schema["properties"]["query"]["type"], "string");
    assert!(schema["properties"].get("title").is_none());
    let send = json!({"action":"send","sessionId":"target","input":{"type":"text","text":"hello"}});
    for input in [
        send.clone(),
        json!({"action": "list"}),
        json!({"action": "list", "sessionId":"s1"}),
        json!({"action": "list", "sessionId":"s1", "projectId":"p1"}),
        json!({"action": "search", "query":"substring","projectId":"p1","cursor":"c","limit":1}),
        json!({"action": "read", "sessionId": "s1"}),
        json!({
            "action": "read",
            "sessionId": "s1",
            "cursor": "cur-1",
            "limit": 10
        }),
    ] {
        assert!(SessionTool.validate_input(&input).is_ok(), "{input}");
    }
    let forged = [
        "caller",
        "userId",
        "callId",
        "policy",
        "approval",
        "generation",
        "ruleId",
    ]
    .map(|field| {
        let mut input = send.clone();
        input[field] = json!("forged");
        input
    });
    for input in [
        json!({"action": "send", "sessionId": "s1"}),
        json!({"action":"send","sessionId":"target","input":{"type":"text","text":"  "}}),
        json!({"action":"send","sessionId":"target","input":{"type":"forward","turn":{"sessionId":"source","turnId":""},"messageId":"m"}}),
        json!({"action":"send","sessionId":"target","input":{"type":"wake","ruleId":"forged"}}),
        json!({"action": "list", "userId": "bob"}),
        json!({"action": "list", "sessionId": "  "}),
        json!({"action": "list", "title": "T"}),
        json!({"action": "list", "query": "T"}),
        json!({"action": "search"}),
        json!({"action": "search", "query":"  "}),
        json!({"action": "search", "query":"T", "projectId":" "}),
        json!({"action": "search", "query":"T", "sessionId":"s1"}),
        json!({"action": "read", "title": "T"}),
        json!({"action": "read", "title": "T", "sessionId": "s1"}),
        json!({"action":"send","title":"T","input":{"type":"text","text":"hello"}}),
        json!({"action":"send","sessionId":"target","title":"T","input":{"type":"text","text":"hello"}}),
        json!({"action": "list", "limit": 0}),
        json!({"action": "list", "projectId": "   "}),
        json!({"action": "read"}),
        json!({"action": "read", "sessionId": ""}),
        json!({"action": "read", "sessionId": "   "}),
        json!({"action": "read", "sessionId": "s1", "projectId": "p1"}),
        json!({"action": "read", "sessionId": "s1", "userId": "bob"}),
        json!({"action": "read", "sessionId": "s1", "limit": 0}),
    ].into_iter().chain(forged) {
        assert!(
            SessionTool
                .validate_input(&input)
                .unwrap_err()
                .is_code(ErrorCode::InvalidRequest),
            "{input}"
        );
    }
    for input in [
        json!({"action": "list", "cursor": ""}),
        json!({"action": "read", "sessionId": "s1", "cursor": ""}),
        json!({"action": "read", "sessionId": "s1", "cursor": "   "}),
    ] {
        assert!(
            SessionTool
                .validate_input(&input)
                .unwrap_err()
                .is_code(ErrorCode::InvalidCursor),
            "{input}"
        );
    }
}

#[tokio::test]
async fn reads_require_a_trusted_caller() {
    for args in [
        json!({"action":"list"}),
        json!({"action":"read","sessionId":"target"}),
    ] {
        let result = SessionTool
            .execute_payload(args, ToolContext::new("source", "alice"))
            .await;
        assert!(result.unwrap_err().is_code(ErrorCode::PermissionDenied));
    }
}

#[test]
fn rejects_oversize_payload_or_envelope() {
    for (text, budget) in [
        ("x".repeat(MAX_SESSION_RESULT_BYTES), MAX_MODEL_TOOL_BYTES),
        ("small".to_owned(), 4),
    ] {
        assert!(encode_session_result(&text, budget, "Session read")
            .unwrap_err()
            .is_code(ErrorCode::ToolExecutionFailed));
    }
}
