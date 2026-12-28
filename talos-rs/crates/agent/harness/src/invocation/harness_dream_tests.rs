use std::sync::{Arc, Mutex, RwLock};

use agent_protocol::{AgentHarness, AgentMemoryModelUsage, DreamMemoryParams};
use talos_error::{ErrorCode, TalosError};

use super::{
    test_support::{
        run_params, session_params, FakeMode, FakeProvider, FakeSession, TEST_AGENT_ID,
    },
    DefaultAgentHarness,
};
use talos_agent::{
    AgentCapabilities, AgentOperationControl, AgentProvider, AgentResult, AgentSessionContext,
    MemoryUsageObserver,
};

#[derive(Default)]
struct CleanupBarrier {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

#[derive(Clone)]
struct MemoryProvider {
    inner: FakeProvider,
    capabilities: AgentCapabilities,
    calls: Arc<Mutex<Vec<std::path::PathBuf>>>,
    failure_after_usage: Option<ErrorCode>,
    block_after_usage: Option<Arc<tokio::sync::Notify>>,
    cleanup_barrier: Option<Arc<CleanupBarrier>>,
}

impl AgentProvider for MemoryProvider {
    type Session = FakeSession;

    fn capabilities(&self) -> &AgentCapabilities {
        &self.capabilities
    }

    async fn session(
        &self,
        context: AgentSessionContext,
        control: AgentOperationControl,
    ) -> AgentResult<Self::Session> {
        self.inner.session(context, control).await
    }

    async fn form_dream_memory(
        &self,
        session: AgentSessionContext,
        observe: MemoryUsageObserver,
        control: AgentOperationControl,
    ) -> AgentResult<Option<u64>> {
        self.calls.lock().unwrap().push(session.workspace.root);
        observe(AgentMemoryModelUsage {
            request_id: "memory-model-call".into(),
            model_ref: talos_types::ModelRef {
                provider: "test".into(),
                id: "memory".into(),
            },
            usage: talos_types::TokenUsage {
                input_tokens: 2,
                output_tokens: 1,
                total_tokens: 3,
                ..Default::default()
            },
            completed_at: 100,
            timezone: "UTC".into(),
        })
        .await?;
        if let Some(barrier) = self.cleanup_barrier.clone() {
            let _task = control
                .tasks()
                .spawn(move |cancel| async move {
                    cancel.requested().await;
                    barrier.entered.notify_one();
                    barrier.release.notified().await;
                    talos_run_control::RunTaskCompletion::CleanupUnconfirmed(())
                })
                .unwrap();
        }
        if let Some(started) = &self.block_after_usage {
            started.notify_one();
            std::future::pending::<()>().await;
        }
        if let Some(code) = self.failure_after_usage {
            return Err(TalosError::new(code, "Memory persistence failed."));
        }
        Ok(Some(2))
    }

    async fn shutdown(&self, control: AgentOperationControl) -> AgentResult<()> {
        self.inner.shutdown(control).await
    }
}

async fn run_dream_policy(
    journal: &Arc<talos_store::SqliteExecutionStore>,
    harness: Option<&Arc<dyn AgentHarness>>,
    params: DreamMemoryParams,
) -> talos_error::TalosResult<agent_protocol::DreamMemoryResult> {
    let stop = tokio_util::sync::CancellationToken::new();
    crate::dream::form_dream_memory_with(
        journal,
        params,
        |_| {
            harness
                .cloned()
                .ok_or_else(|| TalosError::internal("harness must not be called"))
        },
        |_| async { Ok(Box::new(()) as Box<dyn Send>) },
        &stop,
        None,
    )
    .await
}

#[tokio::test]
async fn dream_provider_uses_the_current_agent_workspace_or_denies_a_missing_definition() {
    use talos_agent::{AgentHarnessBinding, AgentHarnessServices};
    use talos_config::{AgentDefinitionConfig, AgentWorkspaceScope, Config, WorkspaceDefinition};

    let (dir, journal) = super::test_support::execution_store().await;
    let prefix = dir.path().join("relocated");
    let mut config = Config::default()
        .with_workspace_definition(WorkspaceDefinition::new("workspace-1", &prefix));
    config.agent.agents = vec![AgentDefinitionConfig {
        id: TEST_AGENT_ID.into(),
        workspace_scope: AgentWorkspaceScope::Agent,
        ..Default::default()
    }];
    let live = Arc::new(RwLock::new(config));
    let inner = FakeProvider::new(FakeMode::Release);
    let calls = Arc::new(Mutex::new(Vec::new()));
    let harness = DefaultAgentHarness::new(
        talos_agent::ProviderInstanceKey::Agent(TEST_AGENT_ID.into()),
        MemoryProvider {
            capabilities: AgentCapabilities {
                dream_memory: true,
                ..inner.capabilities().clone()
            },
            inner,
            calls: calls.clone(),
            failure_after_usage: None,
            block_after_usage: None,
            cleanup_barrier: None,
        },
        journal,
    )
    .with_services(AgentHarnessServices {
        binding: Some(AgentHarnessBinding {
            config: live.clone(),
            definition: None,
        }),
        ..Default::default()
    });
    let form = || {
        harness.run_session_memory(
            session_params(),
            Box::new(|_| Box::pin(async { Ok(()) })),
            tokio_util::sync::CancellationToken::new(),
        )
    };
    assert_eq!(form().await.unwrap(), Some(2));
    live.write().unwrap().agent.agents.clear();
    assert!(form()
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    assert_eq!(
        *calls.lock().unwrap(),
        [prefix.join("user-1/agents").join(TEST_AGENT_ID)]
    );
}

#[tokio::test]
async fn memory_formation_retains_usage_and_replays_without_another_provider_call() {
    for fail_after_usage in [false, true] {
        let (directory, journal) = super::test_support::execution_store().await;
        let inner = FakeProvider::new(FakeMode::Release);
        let calls = Arc::new(Mutex::new(Vec::new()));
        let harness: Arc<dyn AgentHarness> = Arc::new(DefaultAgentHarness::new(
            talos_agent::ProviderInstanceKey::Agent(TEST_AGENT_ID.into()),
            MemoryProvider {
                inner: inner.clone(),
                capabilities: AgentCapabilities {
                    dream_memory: true,
                    ..inner.capabilities().clone()
                },
                calls: calls.clone(),
                failure_after_usage: fail_after_usage.then_some(ErrorCode::ServiceUnavailable),
                block_after_usage: None,
                cleanup_barrier: None,
            },
            journal.clone(),
        ));
        let execution = harness
            .start(run_params(
                talos_agent_api::AgentTurnRef::new("session-1", "memory-turn"),
                "message-1",
            ))
            .await
            .unwrap();
        execution.admission.permit.consume().await.unwrap();
        inner.release.notify_one();
        execution.settlement.recv().await.unwrap();
        let params = DreamMemoryParams {
            session: session_params(),
            after_cursor: None,
            managed: false,
            acknowledge: false,
        };
        let path = directory.path().join("execution-admission");
        let gate = crate::SessionGate::new(path.clone());
        let owner = talos_run_control::SessionOwner::new(
            directory.path().join("locks"),
            talos_error::SessionOwnerKind::Server,
        );
        let lease = owner.pin(&params.session.session_id).unwrap();
        let reservation = gate
            .reflection(&params.session, &uuid::Uuid::new_v4().to_string())
            .unwrap();
        let result = crate::dream::form_dream_memory_with(
            &journal,
            params.clone(),
            |_| Ok(harness.clone()),
            |_| async { Ok(Box::new(()) as Box<dyn Send>) },
            &tokio_util::sync::CancellationToken::new(),
            Some((
                reservation,
                Some(lease),
                tokio_util::task::TaskTracker::new().token(),
            )),
        )
        .await
        .unwrap();
        drop((gate, owner));
        let marker = std::fs::read_dir(&path)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let marker: serde_json::Value =
            serde_json::from_slice(&std::fs::read(marker).unwrap()).unwrap();
        if fail_after_usage {
            assert!(marker["pending"]["completion"].is_null());
        } else {
            let pending = &marker["pending"];
            assert_eq!(pending["completion"]["operation"], "Dream");
            assert_eq!(pending["completion"]["id"], pending["id"]);
            assert_eq!(
                pending["completion"]["session_id"],
                params.session.session_id
            );
        }
        let restarted = crate::SessionGate::new(path);
        assert!(restarted.read(&params.session).unwrap().handoff_ready);
        let journal = super::test_support::open_journal(directory.path()).await;
        let formation = result.formation.as_ref().unwrap();
        assert_eq!(formation.model_usage.request_id, "memory-model-call");
        assert_eq!(formation.model_usage.usage.total_tokens, 3);
        assert_eq!(
            formation.covers_until_seq,
            if fail_after_usage { None } else { Some(2) }
        );
        assert_eq!(
            formation.failure.as_ref().map(|failure| failure.code),
            if fail_after_usage {
                Some(ErrorCode::ServiceUnavailable)
            } else {
                None
            }
        );
        // Replay and pure acknowledge bypass the Harness completely.
        assert_eq!(
            run_dream_policy(&journal, None, params).await.unwrap(),
            result
        );
        let ack = run_dream_policy(
            &journal,
            None,
            DreamMemoryParams {
                session: session_params(),
                after_cursor: Some(result.next_cursor.clone()),
                managed: true,
                acknowledge: true,
            },
        )
        .await
        .unwrap();
        assert!(ack.formation.is_none());
        assert_eq!(ack.next_cursor, result.next_cursor);
        assert_eq!(calls.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn unsupported_dream_memory_capability_skips_provider_without_error() {
    let (_directory, journal) = super::test_support::execution_store().await;
    let inner = FakeProvider::new(FakeMode::Release);
    let calls = Arc::new(Mutex::new(Vec::new()));
    let harness: Arc<dyn AgentHarness> = Arc::new(DefaultAgentHarness::new(
        talos_agent::ProviderInstanceKey::Agent(TEST_AGENT_ID.into()),
        MemoryProvider {
            inner: inner.clone(),
            capabilities: AgentCapabilities {
                dream_memory: false,
                ..inner.capabilities().clone()
            },
            calls: calls.clone(),
            failure_after_usage: None,
            block_after_usage: None,
            cleanup_barrier: None,
        },
        journal.clone(),
    ));
    let execution = harness
        .start(run_params(
            talos_agent_api::AgentTurnRef::new("session-1", "memory-turn"),
            "message-1",
        ))
        .await
        .unwrap();
    execution.admission.permit.consume().await.unwrap();
    inner.release.notify_one();
    execution.settlement.recv().await.unwrap();
    let result = run_dream_policy(
        &journal,
        Some(&harness),
        DreamMemoryParams {
            session: session_params(),
            after_cursor: None,
            managed: false,
            acknowledge: false,
        },
    )
    .await
    .unwrap();
    assert!(result.formation.is_none());
    assert_eq!(calls.lock().unwrap().len(), 0);
}

#[tokio::test]
async fn memory_cancellation_keeps_usage_and_excludes_session_maintenance() {
    for shutdown in [false, true] {
        let (_directory, journal) = super::test_support::execution_store().await;
        let inner = FakeProvider::new(FakeMode::Release);
        let started = Arc::new(tokio::sync::Notify::new());
        let raw = DefaultAgentHarness::new(
            talos_agent::ProviderInstanceKey::Agent(TEST_AGENT_ID.into()),
            MemoryProvider {
                inner: inner.clone(),
                capabilities: AgentCapabilities {
                    dream_memory: true,
                    ..inner.capabilities().clone()
                },
                calls: Default::default(),
                failure_after_usage: None,
                block_after_usage: Some(started.clone()),
                cleanup_barrier: None,
            },
            journal.clone(),
        );
        let harness: Arc<dyn AgentHarness> = Arc::new(raw.clone());
        let execution = harness
            .start(run_params(
                talos_agent_api::AgentTurnRef::new("session-1", "memory-turn"),
                "message-1",
            ))
            .await
            .unwrap();
        execution.admission.permit.consume().await.unwrap();
        inner.release.notify_one();
        execution.settlement.recv().await.unwrap();
        let params = DreamMemoryParams {
            session: session_params(),
            after_cursor: None,
            managed: false,
            acknowledge: false,
        };
        let operation = tokio::spawn({
            let harness = harness.clone();
            let journal = journal.clone();
            let params = params.clone();
            async move { run_dream_policy(&journal, Some(&harness), params).await }
        });
        started.notified().await;
        assert!(raw
            .clear_session(session_params())
            .await
            .unwrap_err()
            .is_code(ErrorCode::InternalError));
        assert!(raw
            .close_session(session_params())
            .await
            .unwrap_err()
            .is_code(ErrorCode::InternalError));
        let result = if shutdown {
            raw.shutdown(std::time::Duration::from_secs(2))
                .await
                .unwrap();
            operation.await.unwrap().unwrap()
        } else {
            operation.abort();
            assert!(operation.await.unwrap_err().is_cancelled());
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                loop {
                    let settled = journal
                        .read_dream_formation(&params)
                        .await
                        .unwrap()
                        .formation
                        .as_ref()
                        .and_then(|f| f.failure.as_ref())
                        .is_some_and(|f| f.code == ErrorCode::Cancelled);
                    if raw.inner.active.is_empty() && settled {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            journal.read_dream_formation(&params).await.unwrap()
        };
        assert_eq!(
            result
                .formation
                .as_ref()
                .unwrap()
                .failure
                .as_ref()
                .unwrap()
                .code,
            ErrorCode::Cancelled
        );
        assert_eq!(journal.read_dream_formation(&params).await.unwrap(), result);
        assert!(raw.inner.active.is_empty());
    }
}

#[tokio::test]
async fn cancelled_dream_holds_lease_until_cleanup_and_fences_unconfirmed_restart() {
    use crate::SessionGate;
    use sqlx::Connection;
    use std::time::Duration;
    use talos_error::SessionOwnerKind;
    use talos_run_control::SessionOwner;

    let (directory, journal) = super::test_support::execution_store().await;
    let started = Arc::new(tokio::sync::Notify::new());
    let barrier = Arc::new(CleanupBarrier::default());
    let inner = FakeProvider::new(FakeMode::Release);
    let harness: Arc<dyn AgentHarness> = Arc::new(DefaultAgentHarness::new(
        talos_agent::ProviderInstanceKey::Agent(TEST_AGENT_ID.into()),
        MemoryProvider {
            inner: inner.clone(),
            capabilities: AgentCapabilities {
                dream_memory: true,
                ..inner.capabilities().clone()
            },
            calls: Default::default(),
            failure_after_usage: None,
            block_after_usage: Some(started.clone()),
            cleanup_barrier: Some(barrier.clone()),
        },
        journal.clone(),
    ));
    let execution = harness
        .start(run_params(
            talos_agent_api::AgentTurnRef::new("session-1", "memory-turn"),
            "message-1",
        ))
        .await
        .unwrap();
    execution.admission.permit.consume().await.unwrap();
    inner.release.notify_one();
    execution.settlement.recv().await.unwrap();

    let path = directory.path().join("execution-admission");
    let gate = SessionGate::new(path.clone());
    let owner = SessionOwner::new(directory.path().join("locks"), SessionOwnerKind::Server);
    let peer = SessionOwner::new(directory.path().join("locks"), SessionOwnerKind::Tui);
    let session = session_params();
    let lease = owner.pin(&session.session_id).unwrap();
    let reservation = gate
        .reflection(&session, &uuid::Uuid::new_v4().to_string())
        .unwrap();
    let params = DreamMemoryParams {
        session: session.clone(),
        after_cursor: None,
        managed: false,
        acknowledge: false,
    };
    let tracker = tokio_util::task::TaskTracker::new();
    let admission = tracker.token();
    let operation = tokio::spawn(async move {
        crate::dream::form_dream_memory_with(
            &journal,
            params,
            |_| Ok(harness),
            |_| async { Ok(Box::new(()) as Box<dyn Send>) },
            &tokio_util::sync::CancellationToken::new(),
            Some((reservation, Some(lease), admission)),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .unwrap();
    operation.abort();
    assert!(operation.await.unwrap_err().is_cancelled());
    tokio::time::timeout(Duration::from_secs(2), barrier.entered.notified())
        .await
        .unwrap();
    assert!(gate.is_reserved(&session.session_id));
    assert!(peer.try_pin(&session.session_id).unwrap().is_none());
    tracker.close();
    let mut drain = std::pin::pin!(tracker.wait());
    assert!(futures_util::poll!(&mut drain).is_pending());
    // Block the final SQLite write after Provider cancellation. The owner
    // must remain tracked even though the calling future has been dropped.
    let mut writer = sqlx::SqliteConnection::connect_with(
        &sqlx::sqlite::SqliteConnectOptions::new()
            .filename(directory.path().join("execution.sqlite")),
    )
    .await
    .unwrap();
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut writer)
        .await
        .unwrap();
    barrier.release.notify_one();
    assert!(tokio::time::timeout(Duration::from_millis(100), &mut drain)
        .await
        .is_err());
    assert!(peer.try_pin(&session.session_id).unwrap().is_none());
    sqlx::query("COMMIT").execute(&mut writer).await.unwrap();
    writer.close().await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), &mut drain)
        .await
        .unwrap();
    let _lease = peer.pin(&session.session_id).unwrap();
    // Open the actual SQLite file and the on-disk marker from a fresh owner.
    // The cancelled call's usage remains replayable without invoking a model.
    drop(owner);
    drop(gate);
    let journal = super::test_support::open_journal(directory.path()).await;
    let retained = journal
        .read_dream_formation(&DreamMemoryParams {
            session: session.clone(),
            after_cursor: None,
            managed: false,
            acknowledge: false,
        })
        .await
        .unwrap()
        .formation
        .unwrap();
    assert_eq!(retained.model_usage.request_id, "memory-model-call");
    assert_eq!(
        retained.failure.unwrap().code,
        ErrorCode::RunCleanupUnconfirmed
    );
    let restarted = SessionGate::new(path);
    let observed = restarted.read(&session).unwrap();
    let cursor = journal
        .execution_state(&session)
        .await
        .unwrap()
        .unwrap()
        .into_idle_cursor()
        .unwrap();
    restarted
        .reconcile_idle_journal(&session, &observed, &cursor, &peer)
        .unwrap();
    let stale = talos_agent_api::AgentTurnRef::new(&session.session_id, "memory-turn");
    assert!(restarted.settled(&session, &stale, cursor).is_err());
    assert!(!restarted.read(&session).unwrap().handoff_ready);
    assert!(restarted
        .reserve_maintenance_with_token(
            &session.session_id,
            restarted.next_operation_token(),
            Some(crate::SessionMaintenance::Clear),
        )
        .unwrap_err()
        .is_code(ErrorCode::RunCleanupUnconfirmed));
}

#[tokio::test]
async fn dream_owner_exit_after_settlement_preserves_usage_without_second_model_call() {
    use crate::{session_gate::CleanupOperation, SessionGate};
    use talos_error::SessionOwnerKind;
    use talos_run_control::SessionOwner;

    const CHILD: &str = "TALOS_TEST_DREAM_CLEANUP_HOME";
    const OUTCOME: &str = "TALOS_TEST_DREAM_OUTCOME";
    let session = session_params();
    if let Some(home) = std::env::var_os(CHILD).map(std::path::PathBuf::from) {
        let failure_after_usage = match std::env::var(OUTCOME).unwrap().as_str() {
            "success" => None,
            "failure" => Some(ErrorCode::ServiceUnavailable),
            "cancelled" => Some(ErrorCode::Cancelled),
            "unknown" => Some(ErrorCode::RunCleanupUnconfirmed),
            _ => unreachable!(),
        };
        let journal = super::test_support::open_journal(&home).await;
        let inner = FakeProvider::new(FakeMode::Release);
        let harness = DefaultAgentHarness::new(
            talos_agent::ProviderInstanceKey::Agent(TEST_AGENT_ID.into()),
            MemoryProvider {
                capabilities: AgentCapabilities {
                    dream_memory: true,
                    ..inner.capabilities().clone()
                },
                inner,
                calls: Default::default(),
                failure_after_usage,
                block_after_usage: None,
                cleanup_barrier: None,
            },
            journal.clone(),
        );
        let owner = SessionOwner::new(&home, SessionOwnerKind::Server);
        let _lease = owner.pin(&session.session_id).unwrap();
        let gate = SessionGate::new(home.join("gate"));
        let reservation = gate
            .reflection(&session, &uuid::Uuid::new_v4().to_string())
            .unwrap();
        let observe: MemoryUsageObserver = Box::new(move |usage| {
            Box::pin(async move {
                journal
                    .append_dream_formation(
                        &session_params(),
                        &agent_protocol::DreamMemoryFormation {
                            model_usage: usage,
                            covers_until_seq: None,
                            failure: Some(
                                TalosError::new(ErrorCode::ServiceUnavailable, "Interrupted")
                                    .to_api_error(),
                            ),
                        },
                    )
                    .await?;
                Ok(())
            })
        });
        reservation
            .track_cleanup::<()>(CleanupOperation::Dream, async {
                let result = harness
                    .form_session_memory(session, observe, Default::default())
                    .await;
                assert_eq!(
                    result.err().map(|error| error.error_code()),
                    failure_after_usage
                );
                // No return to track_cleanup, final formation write or destructor.
                std::process::exit(42)
            })
            .await
            .unwrap();
        unreachable!();
    }
    for outcome in ["success", "failure", "cancelled", "unknown"] {
        let (directory, journal) = super::test_support::execution_store().await;
        journal.clear(&session, 0).await.unwrap();
        drop(journal);
        let status = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env(CHILD, directory.path())
            .env(OUTCOME, outcome)
            .kill_on_drop(true)
            .status()
            .await
            .unwrap();
        assert_eq!(status.code(), Some(42));
        let owner = SessionOwner::new(directory.path(), SessionOwnerKind::Tui);
        let _lease = owner.pin(&session.session_id).unwrap();
        let gate = SessionGate::new(directory.path().join("gate"));
        assert_eq!(
            gate.read(&session).unwrap().handoff_ready,
            outcome != "unknown",
            "{outcome}"
        );
        if outcome == "unknown" {
            continue;
        }
        let journal = super::test_support::open_journal(directory.path()).await;
        let retained = run_dream_policy(
            &journal,
            None,
            DreamMemoryParams {
                session: session.clone(),
                after_cursor: None,
                managed: false,
                acknowledge: false,
            },
        )
        .await
        .unwrap()
        .formation
        .unwrap();
        assert_eq!(retained.model_usage.request_id, "memory-model-call");
        assert_eq!(
            retained.failure.unwrap().code,
            ErrorCode::ServiceUnavailable
        );
        assert_eq!(retained.covers_until_seq, None);
        let usage: (i64, i64) = sqlx::query_as(
            "SELECT COUNT(*), SUM(total_tokens) FROM turn_usage WHERE session_id = ?",
        )
        .bind(&session.session_id)
        .fetch_one(talos_store::test_fixtures::pool(&journal))
        .await
        .unwrap();
        assert_eq!(usage, (1, 3));
    }
}
