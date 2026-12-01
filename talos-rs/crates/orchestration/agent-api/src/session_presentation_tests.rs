use super::*;

#[test]
fn full_width_vendor_usage_survives_json_without_javascript_precision_loss() {
    let usage = AgentSessionUsage {
        used: Some(u64::MAX - 1),
        size: Some(u64::MAX),
        cost: None,
        tokens: Some(AgentExternalTokenUsage {
            total_tokens: Some(u64::MAX),
            input_tokens: Some(u64::MAX - 1),
            output_tokens: Some(1),
            thought_tokens: None,
            cached_read_tokens: Some(0),
            cached_write_tokens: None,
        }),
    };
    let value = serde_json::to_value(&usage).unwrap();
    assert_eq!(value["used"], "18446744073709551614");
    assert_eq!(value["size"], "18446744073709551615");
    assert_eq!(value["tokens"]["totalTokens"], "18446744073709551615");
    assert_eq!(
        serde_json::from_value::<AgentSessionUsage>(value).unwrap(),
        usage
    );
}

#[test]
fn foreground_token_usage_does_not_invent_context_window_usage() {
    let usage = AgentSessionUsage {
        used: None,
        size: None,
        cost: None,
        tokens: Some(AgentExternalTokenUsage {
            total_tokens: Some(3),
            input_tokens: Some(1),
            output_tokens: Some(2),
            ..Default::default()
        }),
    };
    let value = serde_json::to_value(&usage).unwrap();
    assert_eq!(value["used"], serde_json::Value::Null);
    assert_eq!(value["size"], serde_json::Value::Null);
    assert_eq!(
        serde_json::from_value::<AgentSessionUsage>(value).unwrap(),
        usage
    );
}

#[test]
fn presentation_rejects_nonfinite_vendor_cost_and_unbounded_recent_notices() {
    let mut presentation = AgentSessionPresentation {
        usage: Some(AgentSessionUsage {
            used: None,
            size: None,
            cost: Some(AgentSessionCost {
                amount: f64::INFINITY,
                currency: "credits".into(),
            }),
            tokens: None,
        }),
        ..Default::default()
    };
    assert!(presentation
        .validate()
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    presentation.usage = None;
    presentation.notices = vec![
        AgentSessionNotice {
            severity: AgentSessionNoticeSeverity::Info,
            title: "Notice".into(),
            description: None
        };
        MAX_SESSION_NOTICES + 1
    ];
    assert!(presentation
        .validate()
        .unwrap_err()
        .is_code(ErrorCode::SessionBudgetExceeded));
}
