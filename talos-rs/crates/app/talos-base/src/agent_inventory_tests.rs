//! Real outbound inventory reads fresh Worker facts after the node lifecycle guard.
use super::*;
use agent_protocol::{AgentDefinitionCreateParams, WorkerEnvironmentContext};
use talos_store::personal_agent::{AgentCatalogParams, StorageAgentMetadataStore};

#[tokio::test]
async fn delayed_notifications_and_reconnect_keep_the_latest_worker_definitions() {
    let fixture = Fixture::new(None).await;
    let mut ingress = Ingress::new(fixture.control.clone()).await;
    let home = tempfile::tempdir().unwrap();
    let mut config = talos_config::Config::default()
        .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().into()));
    config.apply_derived_paths();
    config.llm.anthropic.api_key = None;
    std::fs::create_dir_all(config.source_path().parent().unwrap()).unwrap();
    let mut value = serde_json::to_value(&config).unwrap();
    value["logging"].as_object_mut().unwrap().remove("file");
    value["storage"]
        .as_object_mut()
        .unwrap()
        .remove("connection_string");
    std::fs::write(config.source_path(), serde_json::to_vec(&value).unwrap()).unwrap();
    let worker = talos_worker::TalosWorker::build(
        config,
        talos_worker::TalosWorkerResources {
            attachment_reader: Arc::new(TestAttachments),
            tool_image_store: Arc::new(TestToolImages),
            agent_control: None,
            automation_control: None,
        },
    )
    .await
    .unwrap();
    create(&worker, "first").await;
    let (rpc, _) = worker
        .start_local(
            talos_error::SessionOwnerKind::Server,
            talos_agent::SessionScanScope::All,
        )
        .await
        .unwrap();
    let adapter = rpc.adapter();
    let observed_adapter = adapter.clone();
    let node_id = fixture.credential.node_id.clone();
    let runner = AgentNodeRunner::new(
        AgentNodeClient::connect_websocket(&ingress.endpoint, ingress.trust.clone())
            .await
            .unwrap(),
        node_id.clone(),
        fixture.credential.token.clone(),
        worker.deployments(),
    )
    .with_lease_observer(Arc::new(move |update| {
        if let Some(update) = update {
            observed_adapter.install_node_registration(
                &update.auth.node_id,
                agent_protocol::Registration {
                    lease_token: update.auth.token,
                    validity: update.validity,
                    owner_user_id: update.owner_user_id,
                },
                update.deadline,
            )?;
        } else {
            observed_adapter.clear_registration();
        }
        Ok(())
    }))
    .with_execution_adapter(adapter)
    .with_agent_inventory(worker.deployment_updates());
    let stop = CancellationToken::new();
    let mut runner_task = tokio::spawn(runner.run(stop.clone()));
    // The first notification has to reverse-call the Worker while Connect serves calls.
    tokio::select! {
        result = &mut runner_task => panic!("Worker connection stopped: {result:?}"),
        _ = await_inventory(&fixture.catalog, &node_id, 1) => {}
    }
    let guard = fixture.control.nodes.lock_lifecycle(&node_id).await;
    create(&worker, "designer").await;
    let reviewer = create(&worker, "reviewer").await;
    drop(guard);
    await_inventory(&fixture.catalog, &node_id, 3).await;
    let guard = fixture.control.nodes.lock_lifecycle(&node_id).await;
    worker
        .environment()
        .delete_agent_definition(
            WorkerEnvironmentContext {
                user_id: "user-1".into(),
                username: None,
                workspace_id: None,
            },
            agent_protocol::AgentDefinitionDeleteParams {
                agent_id: "reviewer".into(),
                expected_definition_revision: reviewer.definition_revision,
            },
        )
        .await
        .unwrap();
    drop(guard);
    await_inventory(&fixture.catalog, &node_id, 2).await;
    let restarted = NodeControlRpc::new(
        fixture.control.nodes.clone(),
        fixture.publisher.clone(),
        CancellationToken::new(),
    );
    ingress.restart(restarted).await;
    create(&worker, "writer").await;
    await_inventory(&fixture.catalog, &node_id, 3).await;
    stop.cancel();
    runner_task.await.unwrap().unwrap();
    ingress.stop.cancel();
    ingress.task.await.unwrap();
    worker.shutdown().await.unwrap();
}

async fn await_inventory(catalog: &StorageAgentMetadataStore, node_id: &str, count: usize) {
    let mut last = Vec::new();
    let result = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let page = catalog
                .query_catalog(AgentCatalogParams {
                    agent_id: None,
                    user_id: "user-1".into(),
                    scope: talos_store::node::NodeListScope::Owner {
                        user_id: "user-1".into(),
                        include_embedded: false,
                    },
                    node_id: Some(node_id.into()),
                    local_alias: None,
                    query: None,
                    after: None,
                    limit: 20,
                })
                .await
                .unwrap();
            last = page
                .data
                .into_iter()
                .map(|agent| agent.agent_ref.agent_id)
                .collect::<Vec<_>>();
            if last.len() == count {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await;
    assert!(result.is_ok(), "Expected {count} agents; observed {last:?}");
}

async fn create(worker: &talos_worker::TalosWorker, id: &str) -> talos_types::AgentDefinitionInfo {
    worker
        .environment()
        .create_agent_definition(
            WorkerEnvironmentContext {
                user_id: "user-1".into(),
                username: None,
                workspace_id: None,
            },
            AgentDefinitionCreateParams {
                agent_id: id.into(),
                name: id.into(),
                enabled: true,
                description: String::new(),
                instructions: String::new(),
                provider_kind: talos_types::AgentProviderKind::Kernel,
            },
        )
        .await
        .unwrap()
}
