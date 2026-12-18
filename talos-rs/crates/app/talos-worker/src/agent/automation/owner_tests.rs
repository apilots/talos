//! A disconnected management client must not own any part of the Agent scan.
use super::*;
use crate::manager::{plugins::PluginManagerService, Manager};
use crate::WorkerRpcHost;
use agent_protocol::{WorkerAutomationAction, WorkerAutomationCommand};
use talos_types::{AutomationAction, AutomationTurnOrigin, GoalAction};

async fn exercise(remote: bool) {
    let home = tempfile::tempdir().unwrap();
    let settings = config(home.path());
    let plugins =
        PluginManagerService::with_manager(talos_plugin::PluginManager::with_state_store(
            settings.read().unwrap().agent.kernel.plugins.clone(),
            talos_plugin::PluginStateStore::new(home.path().join("plugin-state")),
        ));
    let manager =
        Manager::new(settings.clone(), Some(home.path().into())).with_plugin_manager(plugins);
    let store = open_journal(home.path()).await;
    let manager = manager.with_execution_history(store.clone());
    let provider = FakeProvider::new(FakeMode::Release);
    let provider = provider
        .clone()
        .with_capabilities(agent_protocol::AgentCapabilities {
            rich_input: vec![agent_protocol::AgentUserContentKind::SkillSelection],
            ..talos_agent::AgentProvider::capabilities(&provider).clone()
        });
    let harness = create_agent_harness(
        TEST_AGENT_ID.into(),
        provider.clone(),
        store.clone(),
        Default::default(),
    );
    let execution = crate::ingress::WorkerExecution::new(
        embedded_auth().node_id,
        settings,
        vec![(TEST_AGENT_ID.into(), harness)],
    )
    .with_execution_store(store.clone())
    .with_environment(Arc::new(manager));
    execution.install_local_auth(&embedded_auth()).unwrap();
    let host = Arc::new(WorkerRpcHost {
        execution,
        resources: None,
        binder: Arc::new(|_, _, _| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) })),
        finished: CancellationToken::new(),
    });
    let adapter = host.adapter();
    let (lease_tx, lease_rx) = tokio::sync::watch::channel(None);
    adapter.observe_automation_lease(lease_rx);
    let mut server = None;
    let client: Arc<dyn AgentHarness> = if remote {
        adapter
            .install_node_registration(
                &auth().node_id,
                Registration {
                    lease_token: auth().token,
                    validity: LeaseValidity {
                        expires_at: 90,
                        server_at: 0,
                    },
                    owner_user_id: "user-1".into(),
                },
                Instant::now() + Duration::from_secs(90),
            )
            .unwrap();
        lease_tx.send_replace(Some(crate::ingress::AgentNodeLeaseUpdate {
            auth: auth(),
            owner_user_id: "user-1".into(),
            validity: LeaseValidity {
                expires_at: 90,
                server_at: 0,
            },
            deadline: Instant::now() + Duration::from_secs(90),
        }));
        let tls = TlsServer::start(home, |builder| {
            builder.add_service(AgentHarnessRpcServer::new(adapter))
        })
        .await;
        let remote = tls.client(auth()).await;
        server = Some(tls);
        Arc::new(remote)
    } else {
        host.execution
            .local_harness(
                TEST_AGENT_ID.into(),
                embedded_auth(),
                uuid::Uuid::new_v4().to_string(),
                host.local_resources(),
            )
            .unwrap()
    };
    let initial = context(AgentTurnRef::new("autonomous", ""));
    let reply = client
        .automation(
            initial,
            WorkerAutomationCommand {
                owner: "user-1".into(),
                action: WorkerAutomationAction::Execute(AutomationAction::Goal {
                    action: GoalAction::Create {
                        objective: "inspect".into(),
                        token_budget: None,
                    },
                }),
            },
        )
        .await
        .unwrap();
    let goal = reply.snapshot.goal.as_ref().unwrap();
    assert_eq!(
        crate::agent::automation::next_due_at(&reply.snapshot),
        Some(goal.created_at + talos_types::AUTOMATION_INITIAL_DELAY_SECONDS)
    );
    let service = host.execution.automation_service().unwrap();
    if !remote {
        // Exercise an idle settings change and generation reset without
        // deleting the definition or manually scheduling its next Turn.
        let mut changed = context(AgentTurnRef::new("autonomous", ""));
        changed.permission_mode = Some(talos_types::UserPermissionMode::AskForApproval);
        client
            .message_queue(
                changed.clone(),
                agent_protocol::QueueCommand::RefreshBinding,
            )
            .await
            .unwrap();
        let saved = service
            .store
            .binding("autonomous")
            .await
            .unwrap()
            .unwrap()
            .1;
        assert_eq!(saved.permission_mode, changed.permission_mode);
        client
            .clear_session(changed.session, Default::default())
            .await
            .unwrap();
        assert!(store
            .active_turn_state("autonomous")
            .await
            .unwrap()
            .is_none());
    }
    drop(client);
    assert_eq!(
        service.store.active_goal_sessions().await.unwrap(),
        ["autonomous"]
    );
    assert_eq!(
        service
            .store
            .binding("autonomous")
            .await
            .unwrap()
            .unwrap()
            .2,
        remote
    );
    host.start_automation(embedded_auth());
    let identity = tokio::time::timeout(Duration::from_secs(18), async {
        loop {
            if let Some((identity, _)) = store.active_turn_state("autonomous").await.unwrap() {
                break identity;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("Worker should schedule without any further request");
    assert!(
        matches!(store.turn_automation_origin(&identity).await.unwrap().unwrap().origin,AutomationTurnOrigin::Goal{goal_id,..} if goal_id==goal.id)
    );
    let peer = service
        .store
        .binding("autonomous")
        .await
        .unwrap()
        .unwrap()
        .3;
    assert_eq!(
        host.execution
            .durable_state(&context(identity.clone()).session)
            .await
            .unwrap()
            .coordinator_id,
        Some(peer)
    );
    host.finished.cancel();
    provider.release.notify_one();
    wait_until(|| async { store.settlement(&identity).await.unwrap().is_some() }).await;
    wait_until(|| async {
        host.execution
            .automation_service()
            .unwrap()
            .store
            .pending_settlements(Some("autonomous"))
            .await
            .unwrap()
            .is_empty()
    })
    .await;
    if let Some(tls) = server {
        tls.close().await;
    }
}
#[tokio::test]
async fn local_worker_advances_a_goal_without_management_requests() {
    exercise(false).await;
}
#[tokio::test]
async fn registered_worker_advances_a_goal_without_management_requests() {
    exercise(true).await;
}
