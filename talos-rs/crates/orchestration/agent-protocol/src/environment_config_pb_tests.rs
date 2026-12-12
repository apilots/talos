use super::*;

#[test]
fn session_message_send_policy_roundtrips_through_worker_config() {
    let request = ConfigGetRequest {
        node_id: None,
        path: ConfigPath::SessionMessageSendPolicy,
    };
    assert_eq!(
        decode_get_config_params(Some(encode_get_config_params(request.clone()).unwrap())).unwrap(),
        request
    );
    for policy in [
        SessionMessageSendPolicy::Queue,
        SessionMessageSendPolicy::Steer,
    ] {
        let update = ConfigUpdateRequest {
            node_id: None,
            value: ConfigValue::SessionMessageSendPolicy(policy),
        };
        assert_eq!(
            decode_update_config_params(Some(encode_update_config_params(update.clone()).unwrap()))
                .unwrap(),
            update
        );
        let result = ConfigResponse::SessionMessageSendPolicy { policy };
        assert_eq!(
            decode_config_result(encode_config_result(result.clone()).unwrap()).unwrap(),
            result
        );
    }
}

#[test]
fn custom_connections_and_nested_parameters_roundtrip_without_losing_identity() {
    let llm: LlmConfig = serde_json::from_value(serde_json::json!({
        "provider":"llm-gateway", "model":"model",
        "openai":{"http_retry":{"max_attempts":2,"default_delay_seconds":1,"max_delay_seconds":3},"tls_insecure_skip_verify":true,"http_timeouts":{"connect_secs":2,"response_secs":15,"stream_idle_secs":20,"stream_total_secs":45}},
        "anthropic":{"http_timeouts":{"stream_total_secs":240}},
        "custom_providers": {
            "llm-gateway": {"name":"LLM Gateway","http_retry":{"max_attempts":4,"default_delay_seconds":2,"max_delay_seconds":5},"tls_insecure_skip_verify":true,"http_timeouts":{"connect_secs":5,"response_secs":90,"stream_idle_secs":60,"stream_total_secs":600},"protocol":"chat","base_url":"http://localhost:8000/v1","models":[{"id":"model","request_parameters":{"chat_template_kwargs":{"enable_thinking":true},"thinking_budget":2048,"extra":[null,false,"x"]}}]},
            "local-inference": {"name":"Local Inference","protocol":"chat","base_url":"http://localhost:8001/v1","models":[{"id":"model"}]}
        }
    })).unwrap();
    assert_eq!(decode_llm(encode_llm(llm.clone())).unwrap(), llm);
}

#[test]
fn configured_reasoning_replay_survives_all_model_projections() {
    for replay in ["protocol_default", "omit", "reasoning", "reasoning_content"] {
        let llm: LlmConfig = serde_json::from_value(serde_json::json!({
            "provider":"custom-service", "model":"opaque-7f82", "custom_providers": {
                "custom-service": {"name":"Connection", "protocol":"chat", "base_url":"http://localhost:8000/v1", "models":[{"id":"opaque-7f82", "reasoning_replay":replay}]}
            }
        })).unwrap();
        let decoded = decode_llm(encode_llm(llm.clone())).unwrap();
        assert_eq!(decoded, llm);
        assert_eq!(
            decoded.custom_providers["custom-service"].config.models[0].reasoning_replay,
            llm.custom_providers["custom-service"].config.models[0].reasoning_replay
        );
    }
}

#[test]
fn reasoning_effort_declarations_preserve_absent_empty_and_explicit_over_rpc() {
    for efforts in [
        serde_json::Value::Null,
        serde_json::json!([]),
        serde_json::json!(["light", "medium", "xhigh", "max"]),
    ] {
        let llm: LlmConfig = serde_json::from_value(serde_json::json!({
            "provider":"custom-service", "model":"opaque", "custom_providers": {
                "custom-service":{"name":"Connection","protocol":"chat","base_url":"http://localhost:8000/v1","models":[{"id":"opaque","reasoning":true,"reasoning_efforts":efforts}]}
            }
        })).unwrap();
        assert_eq!(decode_llm(encode_llm(llm.clone())).unwrap(), llm);
    }
}
