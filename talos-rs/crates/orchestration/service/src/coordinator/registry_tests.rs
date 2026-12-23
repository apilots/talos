use std::sync::Arc;

use agent_protocol::AgentHarness;
use talos_error::ErrorCode;

use super::super::test_support::{harness_factory, TestHarness};
use super::{HarnessRegistry, LocalAgentAvailability, LocalExecution};

#[tokio::test]
async fn unavailable_registry_rejects_operations_with_service_unavailable() {
    let registry = HarnessRegistry::unavailable();

    assert!(registry
        .ensure_new_session_eligible("default")
        .await
        .unwrap_err()
        .is_code(ErrorCode::ServiceUnavailable));
    assert!(registry
        .harness("default")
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
    let error = HarnessRegistry::with_local(LocalExecution {
        harness_factory: harness_factory(Arc::new(TestHarness)),
        environment: None,
        agent_inventory: vec![LocalAgentAvailability::eligible(String::new())],
    })
    .err()
    .expect("empty inventory id should fail");

    assert!(error.to_string().contains("inventory agent ids"));
}

#[tokio::test]
async fn inventory_refresh_updates_new_session_eligibility_while_keeping_harness_access() {
    let harness: Arc<dyn AgentHarness> = Arc::new(TestHarness);
    let registry = HarnessRegistry::with_local(LocalExecution {
        harness_factory: harness_factory(harness.clone()),
        environment: None,
        agent_inventory: vec![LocalAgentAvailability::eligible("default")],
    })
    .unwrap();

    registry
        .ensure_new_session_eligible("default")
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
        .ensure_new_session_eligible("default")
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert!(registry
        .ensure_new_session_eligible("no-provider")
        .await
        .unwrap_err()
        .is_code(ErrorCode::ProviderUnavailable));
    registry
        .ensure_new_session_eligible("reviewer")
        .await
        .unwrap();
    assert!(Arc::ptr_eq(
        &registry.harness("unadvertised").unwrap(),
        &harness
    ));
}
