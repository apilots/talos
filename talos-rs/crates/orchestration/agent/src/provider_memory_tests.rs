use super::test_support::{context, FakeMode, FakeProvider};
use crate::AgentProvider;
use talos_agent_api::AgentTurnRef;
use talos_error::ErrorCode;

#[tokio::test]
async fn unsupported_memory_formation_does_not_call_a_model_and_preserves_its_code() {
    let provider = FakeProvider::new(FakeMode::Release);
    let error = provider
        .form_dream_memory(
            context(AgentTurnRef::new("session", "maintenance")).session,
            |_| async { panic!("Unsupported formation must not call a model") },
        )
        .await
        .unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::UnsupportedOperation);
    assert_eq!(
        agent_protocol::error_pb::decode_failure(agent_protocol::error_pb::encode_failure(&error))
            .unwrap()
            .to_api_error(),
        error.to_api_error()
    );
}
