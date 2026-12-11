//! Product catalog availability combines durable definition facts with live node publication.
use super::*;
use agent_protocol::{Deployment, NodeAuth, RegisterParams};
use talos_store::personal_agent::StorageAgentMetadataStore;
use talos_types::{
    AgentDefinitionInfo, AgentListRequest, AgentProviderKind, CreateNodeRequest, NodeType,
};

#[tokio::test]
async fn catalog_keeps_online_and_offline_remote_agents_and_excludes_system_routes() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let (mut service, _) = test_application_with_storage(
        Arc::new(TestAgentExecution {
            mode: TestAgentExecutionMode::Accepted,
        }),
        Arc::new(TestAgentCoordinator {
            cancel_mode: TestCancelMode::Cancelled,
            cancelled_turn_ids: Arc::new(Mutex::new(Vec::new())),
            compaction_usage: TokenUsage::default(),
            compaction_error: None,
        }),
        configured_test_config(),
        None,
        storage.clone(),
    )
    .await;
    let catalog = Arc::new(StorageAgentMetadataStore::new(storage.clone()));
    let nodes = crate::AgentNodeService::new(Arc::new(
        talos_store::node::DatabaseAgentNodeStore::new(&storage),
    ));
    service.nodes = nodes.clone().into();
    service = service.with_agent_management(catalog.clone());
    let actor = Actor::regular("user-1").with_access_token("user-1");
    let mut expected_online = None;
    for online in [true, false] {
        let created = nodes
            .create_node(
                &actor,
                CreateNodeRequest {
                    display_name: if online { "Online" } else { "Offline" }.into(),
                    endpoint: None,
                    owner_user_id: None,
                    credential_expires_at: chrono::Utc::now().timestamp() + 3600,
                },
            )
            .await
            .unwrap();
        let node_id = created.node.node_id;
        let personal = AgentDefinitionInfo {
            conversation_session_id: None,
            agent_id: "reviewer".into(),
            name: "Reviewer".into(),
            enabled: true,
            description: String::new(),
            instructions: String::new(),
            provider_kind: AgentProviderKind::Kernel,
            definition_revision: 1,
            system: false,
        };
        let mut system = personal.clone();
        system.agent_id = "talos".into();
        system.system = true;
        catalog
            .observe(
                &node_id,
                &[
                    agent_protocol::AgentDefinitionObservation::from(&personal),
                    agent_protocol::AgentDefinitionObservation::from(&system),
                ],
            )
            .await
            .unwrap();
        if online {
            let auth = NodeAuth {
                node_id: node_id.clone(),
                token: created.credential.token,
            };
            let principal = nodes.authenticate_registration(&auth).await.unwrap();
            let registration = nodes
                .register(
                    &principal,
                    RegisterParams {
                        node_type: NodeType::Personal,
                        deployments: vec![Deployment {
                            agent_id: "reviewer".into(),
                        }],
                        system_info: None,
                    },
                )
                .await
                .unwrap();
            nodes
                .mark_registration_published(
                    &NodeAuth {
                        node_id: node_id.clone(),
                        token: registration.lease_token,
                    },
                    Arc::new(|| Box::pin(async {})),
                    Arc::new(|_| Box::pin(async { Ok(()) })),
                )
                .await
                .unwrap();
            expected_online = Some(node_id);
        }
    }
    let page = service
        .list_agents(
            &actor,
            AgentListRequest {
                agent_id: None,
                node_id: None,
                query: None,
                cursor: None,
                limit: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(page.data.len(), 2);
    let online = page
        .data
        .iter()
        .filter(|agent| agent.available)
        .map(|agent| agent.agent_ref.node_id.clone())
        .collect::<Vec<_>>();
    assert_eq!(online, vec![expected_online.unwrap()]);
}
