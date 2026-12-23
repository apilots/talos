use std::sync::Arc;

use agent_protocol::AgentHarness;

use super::super::test_support::{harness_factory, TestHarness};
use super::HarnessRegistry;

#[tokio::test]
async fn registry_rejects_empty_worker_id() {
    let registry = HarnessRegistry::new();

    let error = registry
        .register_node(
            String::new(),
            harness_factory(Arc::new(TestHarness)),
            None,
            Vec::new(),
        )
        .await
        .expect_err("empty Worker id should fail");

    assert!(error.to_string().contains("local Computer"));
}

#[tokio::test]
async fn registry_rejects_empty_deployment_agent_id() {
    let registry = HarnessRegistry::new();

    let error = registry
        .register_node(
            "local".into(),
            harness_factory(Arc::new(TestHarness)),
            None,
            vec![String::new()],
        )
        .await
        .expect_err("empty deployment id should fail");

    assert!(error.to_string().contains("deployment agent ids"));
}

#[tokio::test]
async fn deployment_refresh_keeps_the_registered_worker_endpoint() {
    let registry = HarnessRegistry::new();
    let harness: Arc<dyn AgentHarness> = Arc::new(TestHarness);
    registry
        .register_node(
            "local".into(),
            harness_factory(harness.clone()),
            None,
            vec!["default".into()],
        )
        .await
        .unwrap();

    registry
        .update_deployments("local", vec!["reviewer".into()])
        .await
        .unwrap();

    assert!(!registry.contains_agent("default").await);
    assert!(registry.contains_agent("reviewer").await);
    assert!(Arc::ptr_eq(
        &registry.get("local", "unadvertised").await.unwrap(),
        &harness
    ));
}
