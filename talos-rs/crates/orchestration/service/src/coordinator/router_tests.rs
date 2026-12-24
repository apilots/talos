use std::sync::Arc;

use async_trait::async_trait;
use talos_error::TalosResult;
use talos_router::Binding;
use talos_types::talos::{SessionSource, SessionSourceProvider, SessionSourceType};

use super::super::test_support::TestHarness;
use super::super::{LocalAgentAvailability, LocalExecution};
use super::*;

#[derive(Clone)]
struct StaticPolicyRouter {
    target_agent_id: Option<String>,
}

#[async_trait]
impl talos_router::Router for StaticPolicyRouter {
    async fn route(&self, _channel: &str, _user_id: &str) -> TalosResult<Option<String>> {
        Ok(self.target_agent_id.clone())
    }

    async fn add_binding(&self, _binding: Binding) -> TalosResult<()> {
        Ok(())
    }

    async fn remove_binding(&self, _id: &str) -> TalosResult<()> {
        Ok(())
    }

    async fn list_bindings(&self) -> TalosResult<Vec<Binding>> {
        Ok(Vec::new())
    }
}

fn test_source() -> SessionSource {
    SessionSource {
        source_type: SessionSourceType::Http,
        source_provider: SessionSourceProvider::Sdk,
        channel_id: Some("channel-a".to_string()),
        thread_id: None,
        environment: None,
    }
}

fn test_router(policy_target: Option<&str>, agents: Vec<LocalAgentAvailability>) -> AgentRouter {
    let registry = AgentRegistry::with_local(LocalExecution::with_factory(
        super::super::test_support::harness_factory(Arc::new(TestHarness)),
        None,
        agents,
    ))
    .expect("local registry should build");
    AgentRouter::new(
        Arc::new(StaticPolicyRouter {
            target_agent_id: policy_target.map(str::to_string),
        }),
        registry,
    )
}

#[tokio::test]
async fn router_resolves_an_eligible_routing_target() {
    let router = test_router(
        Some("reviewer"),
        vec![LocalAgentAvailability::eligible("reviewer")],
    );

    let selection = router
        .resolve_agent(AgentSelectionParams::for_session_source(
            test_source(),
            "user-1".to_string(),
        ))
        .await
        .expect("policy target should resolve");

    assert_eq!(selection, "reviewer");
}

#[tokio::test]
async fn router_rejects_disabled_or_unavailable_routing_target() {
    let disabled = test_router(
        Some("reviewer"),
        vec![LocalAgentAvailability {
            agent_id: "reviewer".into(),
            enabled: false,
            provider_available: true,
        }],
    );
    let err = disabled
        .resolve_agent(AgentSelectionParams::for_session_source(
            test_source(),
            "user-1".to_string(),
        ))
        .await
        .unwrap_err();
    assert!(err.is_code(talos_error::ErrorCode::Conflict));

    let unavailable = test_router(
        Some("reviewer"),
        vec![LocalAgentAvailability {
            agent_id: "reviewer".into(),
            enabled: true,
            provider_available: false,
        }],
    );
    let err = unavailable
        .resolve_agent(AgentSelectionParams::for_session_source(
            test_source(),
            "user-1".to_string(),
        ))
        .await
        .unwrap_err();
    assert!(err.is_code(talos_error::ErrorCode::ProviderUnavailable));
}

#[tokio::test]
async fn router_rejects_a_missing_composition_root_binding() {
    let router = test_router(
        None,
        vec![
            LocalAgentAvailability::eligible("default"),
            LocalAgentAvailability::eligible("reviewer"),
        ],
    );

    let error = router
        .resolve_agent(AgentSelectionParams::for_session_source(
            test_source(),
            "user-1".to_string(),
        ))
        .await
        .expect_err("Coordinator must not invent a fallback Agent");

    assert!(error.is_code(talos_error::ErrorCode::ResourceNotFound));
}

#[tokio::test]
async fn policy_router_selects_by_trusted_source_and_user_without_fallback() {
    use talos_router::{MatchRule, Router, RouterImpl};

    let policy = Arc::new(RouterImpl::new());
    policy
        .add_binding(Binding {
            id: "default_binding".into(),
            agent_id: "default".into(),
            rule: MatchRule::Default,
            priority: 1,
        })
        .await
        .unwrap();
    policy
        .add_binding(Binding {
            id: "channel_binding".into(),
            agent_id: "reviewer".into(),
            rule: MatchRule::Channel("sdk:channel-a".into()),
            priority: 5,
        })
        .await
        .unwrap();
    policy
        .add_binding(Binding {
            id: "user_binding".into(),
            agent_id: "disabled-agent".into(),
            rule: MatchRule::Peer("bob".into()),
            priority: 10,
        })
        .await
        .unwrap();

    let registry = AgentRegistry::with_local(LocalExecution::with_factory(
        super::super::test_support::harness_factory(Arc::new(TestHarness)),
        None,
        vec![
            LocalAgentAvailability::eligible("default"),
            LocalAgentAvailability::eligible("reviewer"),
            LocalAgentAvailability {
                agent_id: "disabled-agent".into(),
                enabled: false,
                provider_available: true,
            },
        ],
    ))
    .unwrap();
    let router = AgentRouter::new(policy, registry);

    let alice_channel = router
        .resolve_agent(AgentSelectionParams::for_session_source(
            test_source(),
            "alice".into(),
        ))
        .await
        .unwrap();
    assert_eq!(alice_channel, "reviewer");

    let alice_other = router
        .resolve_agent(AgentSelectionParams::for_session_source(
            SessionSource {
                channel_id: None,
                ..test_source()
            },
            "alice".into(),
        ))
        .await
        .unwrap();
    assert_eq!(alice_other, "default");

    let bob_err = router
        .resolve_agent(AgentSelectionParams::for_session_source(
            test_source(),
            "bob".into(),
        ))
        .await
        .unwrap_err();
    assert!(bob_err.is_code(talos_error::ErrorCode::Conflict));
}
