//! A disconnected management client must not own any part of the Agent scan.
use super::*;
use crate::manager::{plugins::PluginManagerService, Manager};
use crate::WorkerRpcHost;
use agent_protocol::{WorkerAutomationAction as Action, WorkerAutomationCommand};
use talos_types::{AutomationAction, AutomationTurnOrigin, GoalAction};

fn worker(
    home: &tempfile::TempDir,
    store: Arc<talos_agent_store::WorkerExecutionStore>,
    agent: &str,
) -> (Arc<WorkerRpcHost>, FakeProvider) {
    let settings = config(home.path());
    let plugins =
        PluginManagerService::with_manager(talos_plugin::PluginManager::with_state_store(
            settings.read().unwrap().agent.kernel.plugins.clone(),
            talos_plugin::PluginStateStore::new(home.path().join("plugin-state")),
        ));
    let manager =
        Manager::new(settings.clone(), Some(home.path().into())).with_plugin_manager(plugins);
    let manager = manager.with_execution_history(store.clone());
    let provider = FakeProvider::new(FakeMode::Release);
    let provider = provider
        .clone()
        .with_capabilities(agent_protocol::AgentCapabilities {
            rich_input: vec![agent_protocol::AgentUserContentKind::SkillSelection],
            ..talos_agent::AgentProvider::capabilities(&provider).clone()
        });
    let harness = create_agent_harness(
        agent.into(),
        provider.clone(),
        store.clone(),
        Default::default(),
    );
    let execution = crate::ingress::WorkerExecution::new(
        embedded_auth().node_id,
        settings,
        vec![(agent.into(), harness)],
    )
    .with_execution_store(store)
    .with_environment(Arc::new(manager));
    execution.install_local_auth(&embedded_auth()).unwrap();
    let host = Arc::new(WorkerRpcHost {
        execution,
        resources: None,
        binder: Arc::new(|_, _, _| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) })),
        finished: CancellationToken::new(),
    });
    (host, provider)
}

fn command(action: Action) -> WorkerAutomationCommand {
    WorkerAutomationCommand {
        owner: "user-1".into(),
        action,
    }
}

fn create_goal() -> WorkerAutomationCommand {
    command(Action::Execute(AutomationAction::Goal {
        action: GoalAction::Create {
            objective: "inspect".into(),
            token_budget: None,
        },
    }))
}

async fn exercise(remote: bool) {
    let home = tempfile::tempdir().unwrap();
    let store = open_journal(home.path()).await;
    let (host, provider) = worker(&home, store.clone(), TEST_AGENT_ID);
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
    let reply = client.automation(initial, create_goal()).await.unwrap();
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
    let origin = store
        .turn_automation_origin(&identity)
        .await
        .unwrap()
        .unwrap()
        .origin;
    assert!(matches!(origin, AutomationTurnOrigin::Goal { goal_id, .. } if goal_id == goal.id));
    let (_, _, registered, peer) = service.store.binding("autonomous").await.unwrap().unwrap();
    assert_eq!(registered, remote);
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
        service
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

#[tokio::test]
async fn cli_management_joins_live_and_closed_worker_without_admitting_turns() {
    use agent_protocol::QueueCommand;
    use talos_types::{GoalStatus, LoopAction, LoopStatus};
    let home = tempfile::tempdir().unwrap();
    let settings = config(home.path()).read().unwrap().clone();
    let peer = uuid::Uuid::new_v4().to_string();
    let (lease, journal) = crate::WorkerStartup::personal(&settings)
        .await
        .unwrap()
        .initialize()
        .await
        .unwrap();
    let (host, _) = worker(&home, journal, "default");
    let executor = &host.execution;
    let store = &executor.automation_service().unwrap().store;
    let live = executor
        .local_harness(
            "default".into(),
            embedded_auth(),
            peer.clone(),
            host.local_resources(),
        )
        .unwrap();
    let entry = crate::WorkerManagement::open(&settings, peer.clone())
        .await
        .unwrap()
        .unwrap();
    let client = entry.harness("default").unwrap();
    let mut goal = context(AgentTurnRef::new("goal", ""));
    goal.session.agent_id = "default".into();
    let mut task = goal.clone();
    task.session.session_id = "loop".into();
    let goal_id = live
        .automation(goal.clone(), create_goal())
        .await
        .unwrap()
        .snapshot
        .goal
        .unwrap()
        .id;
    let create_loop = command(Action::Execute(AutomationAction::Loop {
        action: LoopAction::Create {
            prompt: "review".into(),
            schedule: talos_types::LoopSchedule::ModelDecided {},
        },
    }));
    let loop_id = live
        .automation(task.clone(), create_loop)
        .await
        .unwrap()
        .snapshot
        .loops
        .remove(0)
        .id;
    let held = executor.session_owner().pin("goal").unwrap();
    let paused = client
        .automation(
            goal.clone(),
            command(Action::Execute(AutomationAction::Goal {
                action: GoalAction::Pause { goal_id },
            })),
        )
        .await
        .unwrap();
    assert_eq!(paused.snapshot.goal.unwrap().status, GoalStatus::Paused);
    assert!(client
        .message_queue(goal.clone(), QueueCommand::RefreshBinding)
        .await
        .unwrap_err()
        .is_code(ErrorCode::SessionHeld));
    task.model_selection.model_ref.id = "changed".into();
    client
        .message_queue(task.clone(), QueueCommand::RefreshBinding)
        .await
        .unwrap();
    assert_eq!(
        store
            .binding("loop")
            .await
            .unwrap()
            .unwrap()
            .1
            .model_selection,
        task.model_selection
    );
    drop(held);
    let held = executor.session_owner().pin("loop").unwrap();
    client
        .automation(
            task,
            command(Action::Execute(AutomationAction::Loop {
                action: LoopAction::Stop {
                    loop_id: loop_id.clone(),
                },
            })),
        )
        .await
        .unwrap();
    assert_eq!(
        store.loop_task(&loop_id).await.unwrap().status,
        LoopStatus::Stopped
    );
    let mut forbidden = run_params(AgentTurnRef::new("goal", "forbidden"), "message");
    forbidden.context.session = goal.session.clone();
    assert!(client.start(forbidden).await.is_err());
    drop((held, client, entry, live, host, lease));
    let reopened = crate::WorkerManagement::open(&settings, peer)
        .await
        .unwrap()
        .unwrap();
    let snapshot = reopened
        .harness("default")
        .unwrap()
        .automation(goal, command(Action::Snapshot))
        .await
        .unwrap()
        .snapshot;
    assert_eq!(snapshot.goal.unwrap().status, GoalStatus::Paused);
}

#[tokio::test]
async fn failed_binding_updates_keep_queued_dispatch_automation_and_pin() {
    use agent_protocol::{QueueCommand, SessionDisplayRequest, SessionSettings};
    use talos_types::UserPermissionMode;
    let home = tempfile::tempdir().unwrap();
    let store = open_journal(home.path()).await;
    let (host, _) = worker(&home, store.clone(), TEST_AGENT_ID);
    let peer = uuid::Uuid::new_v4().to_string();
    let client = host
        .execution
        .local_harness(
            TEST_AGENT_ID.into(),
            embedded_auth(),
            peer.clone(),
            host.local_resources(),
        )
        .unwrap();
    let initial = context(AgentTurnRef::new("patch", ""));
    client
        .automation(initial.clone(), create_goal())
        .await
        .unwrap();
    let request = SessionDisplayRequest {
        session_id: initial.session.session_id.clone(),
        agent_id: initial.session.agent_id.clone(),
        settings: Some(SessionSettings::default()),
        ..Default::default()
    };
    let user = &initial.session.workspace.user_id;
    store.session_display(user, request.clone()).await.unwrap();
    let patch = |mode, pin| {
        let mut changed = initial.clone();
        changed.permission_mode = Some(mode);
        client.message_queue(
            changed,
            QueueCommand::PatchBinding {
                expected: Box::default(),
                settings: Box::new(SessionSettings {
                    permission_mode: Some(
                        agent_protocol::generated_pb_codecs::encode_permission_mode(mode),
                    ),
                    ..Default::default()
                }),
                generation: 0,
                pinned: Some(pin),
            },
        )
    };
    host.execution
        .message_queue
        .add(
            "patch",
            talos_types::AgentUserInput {
                content: vec![talos_types::AgentUserContent::Text {
                    text: "queued".into(),
                }],
            },
        )
        .unwrap();
    let winner = UserPermissionMode::AskForApproval;
    assert_eq!(patch(winner, true).await.unwrap().pinned, Some(true));
    let mut committed = initial.clone();
    committed.permission_mode = Some(winner);
    let binding = host
        .execution
        .bind_session(&embedded_auth(), committed, &peer)
        .unwrap();
    assert!(patch(UserPermissionMode::FullAccess, false)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert!(host.execution.current_queue_binding(&binding));

    // A rejected queue command must leave both the gate and the pending dispatch untouched.
    assert!(client
        .message_queue(initial.clone(), QueueCommand::Delete("missing".into()))
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    assert!(host.execution.current_queue_binding(&binding));

    // Fail a plain refresh after the idle gate has installed the candidate binding.
    let db = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new().filename(home.path().join("worker.sqlite")),
    )
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER reject_refresh BEFORE UPDATE ON automation_sessions
        BEGIN SELECT RAISE(FAIL, 'automation write failed'); END",
    )
    .execute(&db)
    .await
    .unwrap();
    assert!(client
        .message_queue(initial.clone(), QueueCommand::RefreshBinding)
        .await
        .unwrap_err()
        .is_code(ErrorCode::InternalError));
    assert!(host.execution.current_queue_binding(&binding));

    // An automation can retain a live binding when the user queue is empty.
    let queued = host.execution.message_queue.list("patch").unwrap();
    let reply = client
        .message_queue(
            binding.context().clone(),
            QueueCommand::Delete(queued.messages[0].id.clone()),
        )
        .await
        .unwrap();
    assert!(reply.queue.messages.is_empty());
    assert!(host.execution.current_queue_binding(&binding));
    assert!(patch(UserPermissionMode::FullAccess, false)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert!(host.execution.current_queue_binding(&binding));
    assert!(client
        .message_queue(initial.clone(), QueueCommand::RefreshBinding)
        .await
        .unwrap_err()
        .is_code(ErrorCode::InternalError));
    assert!(host.execution.current_queue_binding(&binding));
    let saved = host
        .execution
        .automation_service()
        .unwrap()
        .store
        .binding("patch")
        .await
        .unwrap()
        .unwrap()
        .1;
    assert_eq!(saved.permission_mode, Some(winner));
    let display = store.session_display(user, request).await.unwrap();
    assert!(display.pinned);
    assert_eq!(
        display.settings.unwrap().permission_mode,
        Some(agent_protocol::generated_pb_codecs::encode_permission_mode(
            winner
        ))
    );
}
