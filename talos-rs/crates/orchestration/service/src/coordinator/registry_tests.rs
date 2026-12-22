use std::sync::Arc;

use agent_protocol::AgentHarness;

use super::super::test_support::{harness_factory, TestHarness};
use super::HarnessRegistry;

#[tokio::test]
async fn registry_rejects_empty_worker_id() {
    let registry = HarnessRegistry::new();

    let error = registry
        .register_worker(
            String::new(),
            harness_factory(Arc::new(TestHarness)),
            None,
            Vec::new(),
        )
        .await
        .expect_err("empty Worker id should fail");

    assert!(error.to_string().contains("node_id"));
}

#[tokio::test]
async fn registry_rejects_empty_deployment_agent_id() {
    let registry = HarnessRegistry::new();

    let error = registry
        .register_worker(
            "embedded".into(),
            harness_factory(Arc::new(TestHarness)),
            None,
            vec![agent_protocol::Deployment {
                agent_id: String::new(),
            }],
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
        .register_worker(
            "embedded".into(),
            harness_factory(harness.clone()),
            None,
            vec![agent_protocol::Deployment {
                agent_id: "default".into(),
            }],
        )
        .await
        .unwrap();

    registry
        .update_deployments(
            "embedded",
            vec![agent_protocol::Deployment {
                agent_id: "reviewer".into(),
            }],
        )
        .await
        .unwrap();

    assert!(!registry.contains_agent("default").await);
    assert!(registry.contains_agent("reviewer").await);
    assert!(Arc::ptr_eq(
        &registry.get("embedded", "unadvertised").await.unwrap(),
        &harness
    ));
}
