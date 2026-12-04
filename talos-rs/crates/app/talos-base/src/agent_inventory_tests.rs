//! Real outbound inventory reads fresh Worker facts after the node lifecycle guard.
use super::*;
use agent_protocol::{AgentDefinitionCreateParams, WorkerEnvironmentContext};
use futures_util::StreamExt;
use std::time::Duration;
use talos_store::personal_agent::{AgentCatalogParams, StorageAgentMetadataStore};
use talos_types::{
    AgentAvatar, AgentAvatarColor, AgentAvatarShape, AgentCreateRequest, AgentListRequest,
    AgentProviderKind, AgentRef, CreateNodeRequest, NodeType,
};

#[tokio::test]
async fn delayed_notifications_and_reconnect_keep_the_latest_worker_definitions() {
    let fixture = Fixture::new(None).await;
    let mut ingress = Ingress::new(fixture.control.clone()).await;
    let home = tempfile::tempdir().unwrap();
    let worker = inventory_test_worker(inventory_test_config(home.path())).await;
    create(&worker, "first").await;
    let (rpc, _) = worker
        .start_local(
            talos_error::SessionOwnerKind::Server,
            talos_agent::SessionHold::Turn,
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
    for id in ["designer", "reviewer"] {
        create(&worker, id).await;
    }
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
                expected_definition_revision: 1,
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

#[tokio::test]
async fn in_flight_inventory_snapshot_finishes_before_confirmed_agent_save() {
    let mut fixture = RemoteAgentFixture::connect().await;
    create(&fixture.worker, "sibling").await;

    // Capture the old Worker snapshot, then delay its reply while a save starts.
    let mut refresh = tokio::spawn({
        let control = fixture.control.clone();
        let auth = node_pb::encode_auth(fixture.auth.clone());
        async move {
            control
                .refresh_agent_inventory_request(pb::PublishAgentDefinitionsRequest {
                    auth: Some(auth),
                    params: Some(pb::Empty {}),
                })
                .await
        }
    });
    let snapshot = tokio::select! {
        result = &mut refresh => panic!("Inventory returned before reaching the Worker: {result:?}"),
        request = next_call(&mut fixture.input) => request,
    };
    assert!(matches!(
        snapshot.request,
        Some(pb::worker_rpc_call::Request::ListAgentDefinitions(_))
    ));
    let snapshot_id = snapshot.call_id;
    let stale_reply = worker_reply(&fixture.adapter, snapshot).await;

    let mut save = tokio::spawn({
        let service = fixture.runtime.service.clone();
        let actor = fixture.actor.clone();
        let request = agent_create_request(&fixture.auth.node_id, "reviewer", "Reviewer");
        async move { service.create_agent(&actor, request).await }
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(100), next_call(&mut fixture.input))
            .await
            .is_err(),
        "A save must not reach the Worker before the older snapshot commits"
    );
    send_worker_reply(&fixture.sender, snapshot_id, stale_reply).await;
    refresh.await.unwrap().unwrap();

    let mutation = tokio::select! {
        result = &mut save => panic!("Save returned before reaching the Worker: {result:?}"),
        request = next_call(&mut fixture.input) => request,
    };
    assert!(matches!(
        mutation.request,
        Some(pb::worker_rpc_call::Request::CreateAgentDefinition(_))
    ));
    let mutation_id = mutation.call_id;
    let reply = worker_reply(&fixture.adapter, mutation).await;
    send_worker_reply(&fixture.sender, mutation_id, reply).await;
    let saved = tokio::select! {
        result = save => result.unwrap().unwrap(),
        request = next_call(&mut fixture.input) => panic!("Unexpected second RPC during save: {request:?}"),
    };
    assert_eq!(saved.error, None);
    let mut catalog = fixture
        .runtime
        .service
        .list_agents(
            &fixture.actor,
            AgentListRequest {
                node_id: Some(fixture.auth.node_id.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .data;
    catalog.sort_by(|left, right| left.agent_ref.agent_id.cmp(&right.agent_ref.agent_id));
    assert_eq!(catalog.len(), 2);
    assert_eq!(catalog[0], saved.agent.summary);
    assert_eq!(catalog[1].agent_ref.agent_id, "sibling");

    drop(fixture.sender);
    drop(fixture.input);
    fixture.worker.shutdown().await.unwrap();
    fixture.ingress.close().await;
    fixture.runtime.shutdown().await.unwrap();
}

fn inventory_test_config(home: &std::path::Path) -> talos_config::Config {
    let mut config = talos_config::Config::default()
        .with_runtime_paths(talos_config::TalosPaths::from_home(home.into()));
    config.storage.connection_string = home.join("product.sqlite").to_string_lossy().into_owned();
    config.llm.anthropic.api_key = None;
    std::fs::create_dir_all(config.source_path().parent().unwrap()).unwrap();
    let mut value = serde_json::to_value(&config).unwrap();
    value["logging"].as_object_mut().unwrap().remove("file");
    value["storage"]
        .as_object_mut()
        .unwrap()
        .remove("connection_string");
    std::fs::write(config.source_path(), serde_json::to_vec(&value).unwrap()).unwrap();
    config
}

async fn inventory_test_worker(config: talos_config::Config) -> talos_worker::TalosWorker {
    talos_worker::TalosWorker::build(
        config,
        talos_worker::TalosWorkerResources {
            attachment_reader: Arc::new(TestAttachments),
            tool_image_store: Arc::new(TestToolImages),
            agent_control: None,
            automation_control: None,
        },
    )
    .await
    .unwrap()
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
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(result.is_ok(), "Expected {count} agents; observed {last:?}");
}

async fn create(worker: &talos_worker::TalosWorker, id: &str) {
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
        .unwrap();
}

pub(super) struct RemoteAgentFixture {
    pub runtime: crate::TalosApplicationRuntime,
    pub actor: Actor,
    pub worker: talos_worker::TalosWorker,
    pub adapter: talos_agent::AgentHarnessRpcAdapter,
    pub client: AgentNodeClient,
    pub control: NodeControlRpc,
    pub auth: NodeAuth,
    pub ingress: Ingress,
    pub sender: mpsc::Sender<pb::NodeToControlFrame>,
    pub input: tonic::Streaming<pb::ControlToNodeFrame>,
    pub worker_config_path: std::path::PathBuf,
    pub _server_home: tempfile::TempDir,
    pub _worker_home: tempfile::TempDir,
}

impl RemoteAgentFixture {
    pub(super) async fn connect() -> Self {
        let server_home = tempfile::tempdir().unwrap();
        let mut config = inventory_test_config(server_home.path());
        config.agent_node.embedded_worker = true;
        config.gateway.auth = false;
        let runtime = crate::application_runtime::build_application_runtime_with_policy(
            config,
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../../conf/migrations/sqlite"),
            Default::default(),
            NodeType::Managed,
        )
        .await
        .unwrap();
        // The fixture provisions its own authenticated Server directory actor.
        // Resolved Computer identities are local to this test's control plane.
        runtime.service.set_management_host(std::sync::Weak::<
            crate::application_host::ApplicationHost,
        >::new());
        let nodes = runtime.node_service.as_ref().unwrap();
        let actor = Actor::regular("agent-inventory").with_role(talos_auth::UserRole::Admin);
        let credential = nodes
            .create_node(
                &actor,
                CreateNodeRequest {
                    display_name: "Remote Worker".into(),
                    endpoint: None,
                    owner_user_id: None,
                    credential_expires_at: chrono::Utc::now().timestamp() + 3600,
                },
            )
            .await
            .unwrap()
            .credential;
        let home = tempfile::tempdir().unwrap();
        let worker_config = inventory_test_config(home.path());
        let worker_config_path = worker_config.source_path();
        let worker = inventory_test_worker(worker_config).await;
        let (rpc, _) = worker
            .start_local(
                talos_error::SessionOwnerKind::Server,
                talos_agent::SessionHold::Turn,
            )
            .await
            .unwrap();
        let adapter = rpc.adapter();
        let control = NodeControlRpc::new(
            nodes.clone(),
            runtime.remote_publisher.clone(),
            CancellationToken::new(),
        );
        let ingress = Ingress::new(control.clone()).await;
        let client = AgentNodeClient::connect(&ingress.endpoint, ingress.trust.clone())
            .await
            .unwrap();
        let registration = client
            .register(agent_protocol::NodeRequest {
                auth: NodeAuth {
                    node_id: credential.node_id.clone(),
                    token: credential.token,
                },
                params: agent_protocol::RegisterParams {
                    node_type: NodeType::Managed,
                    deployments: worker.deployments(),
                    system_info: None,
                },
            })
            .await
            .unwrap();
        let auth = NodeAuth {
            node_id: credential.node_id,
            token: registration.lease_token.clone(),
        };
        client
            .heartbeat(agent_protocol::NodeRequest {
                auth: auth.clone(),
                params: agent_protocol::HeartbeatParams {
                    health: talos_types::NodeHealth::Healthy,
                },
            })
            .await
            .unwrap();
        adapter
            .install_node_registration(
                &auth.node_id,
                registration,
                tokio::time::Instant::now() + Duration::from_secs(60),
            )
            .unwrap();
        let (sender, mut input) = ingress
            .connect(node_pb::encode_auth(auth.clone()))
            .await
            .unwrap();
        ready(&mut input).await;

        Self {
            runtime,
            actor,
            worker,
            adapter,
            client,
            control,
            auth,
            ingress,
            sender,
            input,
            worker_config_path,
            _server_home: server_home,
            _worker_home: home,
        }
    }
}

pub(super) async fn next_call(
    input: &mut tonic::Streaming<pb::ControlToNodeFrame>,
) -> pb::WorkerRpcCall {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let frame = input.message().await.unwrap().unwrap();
            if let Some(pb::control_to_node_frame::Body::Call(call)) = frame.body {
                return call;
            }
        }
    })
    .await
    .expect("Server must send the Worker call")
}

pub(super) async fn worker_reply(
    adapter: &talos_agent::AgentHarnessRpcAdapter,
    call: pb::WorkerRpcCall,
) -> pb::worker_rpc_result::Response {
    let mut responses = adapter
        .dispatch_connect(Box::pin(tokio_stream::once(Ok(call.request.unwrap()))))
        .await
        .unwrap();
    let response = responses.next().await.unwrap().unwrap();
    assert!(responses.next().await.is_none());
    response
}

async fn send_worker_reply(
    sender: &mpsc::Sender<pb::NodeToControlFrame>,
    call_id: u64,
    response: pb::worker_rpc_result::Response,
) {
    for (sequence, response, completed) in [(1, Some(response), false), (2, None, true)] {
        sender
            .send(pb::NodeToControlFrame {
                body: Some(pb::node_to_control_frame::Body::Result(
                    pb::WorkerRpcResult {
                        call_id,
                        sequence,
                        completed,
                        response,
                    },
                )),
            })
            .await
            .unwrap();
    }
}

pub(super) fn agent_create_request(
    node_id: &str,
    agent_id: &str,
    name: &str,
) -> AgentCreateRequest {
    AgentCreateRequest {
        agent_ref: AgentRef {
            node_id: node_id.into(),
            agent_id: agent_id.into(),
        },
        name: name.into(),
        enabled: true,
        description: String::new(),
        instructions: "Help with the task.".into(),
        provider_kind: AgentProviderKind::Kernel,
        avatar: AgentAvatar::Preset {
            shape: AgentAvatarShape::Orbit,
            color: AgentAvatarColor::Ink,
        },
        model_selection: None,
    }
}
