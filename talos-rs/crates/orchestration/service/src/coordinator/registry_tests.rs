use std::sync::Arc;

use agent_protocol::AgentHarness;
use talos_error::ErrorCode;

use super::super::test_support::{harness_factory, TestHarness};
use super::{AgentRegistry, LocalAgentAvailability, LocalExecution};

#[tokio::test]
async fn unavailable_registry_rejects_operations_with_service_unavailable() {
    let registry = AgentRegistry::unavailable();

    assert!(registry
        .ensure_new_session_eligible(talos_types::AgentProviderKind::Kernel, None)
        .await
        .unwrap_err()
        .is_code(ErrorCode::ServiceUnavailable));
    assert!(registry
        .harness(talos_types::AgentProviderKind::Kernel, None)
        .err()
        .unwrap()
        .is_code(ErrorCode::ServiceUnavailable));
    assert!(registry
        .environment("local")
        .err()
        .unwrap()
        .is_code(ErrorCode::ServiceUnavailable));
    assert!(registry
        .refresh_agent_inventory(Vec::new())
        .await
        .unwrap_err()
        .is_code(ErrorCode::ServiceUnavailable));
}

#[test]
fn registry_rejects_empty_inventory_agent_id() {
    let error = AgentRegistry::with_local(LocalExecution::with_factory(
        harness_factory(Arc::new(TestHarness)),
        None,
        vec![LocalAgentAvailability::eligible(String::new())],
    ))
    .err()
    .expect("empty inventory id should fail");

    assert!(error.to_string().contains("inventory agent ids"));
}

#[tokio::test]
async fn inventory_refresh_updates_new_session_eligibility_while_keeping_harness_access() {
    let harness: Arc<dyn AgentHarness> = Arc::new(TestHarness);
    let registry = AgentRegistry::with_local(LocalExecution::with_factory(
        harness_factory(harness.clone()),
        None,
        vec![LocalAgentAvailability::eligible("default")],
    ))
    .unwrap();

    registry
        .ensure_new_session_eligible(talos_types::AgentProviderKind::Kernel, Some("default"))
        .await
        .unwrap();

    registry
        .refresh_agent_inventory(vec![
            LocalAgentAvailability {
                agent_id: "default".into(),
                enabled: false,
                provider_available: true,
            },
            LocalAgentAvailability {
                agent_id: "no-provider".into(),
                enabled: true,
                provider_available: false,
            },
            LocalAgentAvailability::eligible("reviewer"),
        ])
        .await
        .unwrap();

    assert!(registry
        .ensure_new_session_eligible(talos_types::AgentProviderKind::Kernel, Some("default"))
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert!(registry
        .ensure_new_session_eligible(talos_types::AgentProviderKind::Kernel, Some("no-provider"))
        .await
        .unwrap_err()
        .is_code(ErrorCode::ProviderUnavailable));
    registry
        .ensure_new_session_eligible(talos_types::AgentProviderKind::Kernel, Some("reviewer"))
        .await
        .unwrap();
    assert!(Arc::ptr_eq(
        &registry
            .harness(talos_types::AgentProviderKind::Kernel, Some("unadvertised"))
            .unwrap(),
        &harness
    ));
}
