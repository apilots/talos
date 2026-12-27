//! In-process boundary lifecycle for an existing execution runtime.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_service::automation::SessionAutomationService;
use talos_service::turns::{
    ExecutionCapabilities, JournalCapabilities, LocalExecutionPort, LocalResourceBinder,
    ResourceBindings, SessionGate,
};
use tokio_util::sync::CancellationToken;

/// Local host execution boundary owning one execution lifecycle and its resource ports.
pub struct ExecutionHost {
    pub(crate) attached: AtomicBool,
    pub(crate) delivery_drain: tokio::sync::OnceCell<TalosResult<()>>,
    pub(crate) session_owner: talos_run_control::SessionOwner,
    pub(crate) session_gate: SessionGate,
    pub(crate) environment: Arc<dyn agent_protocol::NodeEnvironment>,
    pub(crate) binder: LocalResourceBinder,
    pub(crate) resources: Option<ResourceBindings>,
    pub(crate) finished: CancellationToken,
    pub(crate) kind: talos_error::SessionOwnerKind,
    pub(crate) scheduler_stop: CancellationToken,
    pub(crate) scheduler: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl ExecutionHost {
    pub fn session_owner(&self) -> talos_run_control::SessionOwner {
        self.session_owner.clone()
    }

    pub(crate) fn local_resources(&self) -> LocalResourceBinder {
        self.binder.clone()
    }

    pub(crate) fn child_resources(
        &self,
        parent: agent_protocol::AgentSessionContext,
    ) -> LocalResourceBinder {
        let Some(resources) = self.resources.clone() else {
            return self.local_resources();
        };
        let finished = self.finished.clone();
        Arc::new(move |session| {
            let result = if finished.is_cancelled() {
                Err(TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Execution entry has stopped.",
                ))
            } else {
                resources.inherit(&parent, talos_types::LOCAL_COMPUTER_ID, session, None)
            };
            Box::pin(std::future::ready(result))
        })
    }

    /// Observe local shutdown; embedded execution has no network listener task.
    pub async fn stopped(&self) {
        self.finished.cancelled().await;
    }

    pub fn is_finished(&self) -> bool {
        self.finished.is_cancelled()
    }

    pub fn has_automation_scheduler(&self) -> bool {
        self.scheduler
            .lock()
            .expect("automation scheduler lock")
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
    }

    /// Stop the single Session automation scheduler and await any in-flight scan tick.
    pub async fn stop_automation(&self) -> TalosResult<()> {
        self.scheduler_stop.cancel();
        let handle = self
            .scheduler
            .lock()
            .expect("automation scheduler lock")
            .take();
        if let Some(handle) = handle {
            if let Err(error) = handle.await {
                if error.is_panic() {
                    return Err(TalosError::internal_with_source(
                        "Session automation scheduler task panicked.",
                        error,
                    ));
                }
            }
        }
        Ok(())
    }

    pub async fn shutdown(&self) -> TalosResult<()> {
        self.finished.cancel();
        self.stop_automation().await
    }

    pub(crate) fn start_automation(self: &Arc<Self>, automation: Arc<SessionAutomationService>) {
        let mut slot = self.scheduler.lock().expect("automation scheduler lock");
        if self.finished.is_cancelled() || self.scheduler_stop.is_cancelled() || slot.is_some() {
            return;
        }
        let weak_host = Arc::downgrade(self);
        let weak_automation = Arc::downgrade(&automation);
        let stopped = self.scheduler_stop.clone();
        let handle = tokio::spawn(async move {
            let mut timer = tokio::time::interval(std::time::Duration::from_secs(1));
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            timer.tick().await;
            loop {
                tokio::select! {
                    _ = stopped.cancelled() => return,
                    _ = timer.tick() => {}
                }
                let (Some(host), Some(automation)) =
                    (weak_host.upgrade(), weak_automation.upgrade())
                else {
                    return;
                };
                if let Err(error) = automation
                    .scan_automation_at(&host.binder, chrono::Utc::now().timestamp())
                    .await
                {
                    talos_logging::report_error(&error);
                }
            }
        });
        *slot = Some(handle);
    }
}

impl LocalExecutionPort for ExecutionHost {
    fn is_finished(&self) -> bool {
        ExecutionHost::is_finished(self)
    }

    fn local_resources(&self) -> LocalResourceBinder {
        ExecutionHost::local_resources(self)
    }

    fn child_resources(&self, parent: agent_protocol::AgentSessionContext) -> LocalResourceBinder {
        ExecutionHost::child_resources(self, parent)
    }

    fn has_automation_scheduler(&self) -> bool {
        self.has_automation_scheduler()
    }

    fn start_automation(self: Arc<Self>, automation: Arc<SessionAutomationService>) {
        ExecutionHost::start_automation(&self, automation);
    }
}

impl Drop for ExecutionHost {
    fn drop(&mut self) {
        self.scheduler_stop.cancel();
        self.finished.cancel();
    }
}

impl crate::assembly::ExecutionRuntime {
    /// Builds a listener-free library entry to these exact Harness instances.
    pub async fn start(
        &self,
        session_kind: talos_error::SessionOwnerKind,
    ) -> TalosResult<Arc<ExecutionHost>> {
        let mut host_slot = self.execution_host.lock().expect("Execution host lock");
        if let Some(existing) = host_slot.as_ref() {
            if existing.kind != session_kind {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Execution entry policy is already fixed.",
                ));
            }
            if existing.is_finished() {
                return Err(TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Execution entry has stopped.",
                ));
            }
            return Ok(existing.clone());
        }
        let data_dir = self
            .config()
            .read()
            .expect("Execution config lock")
            .talos_paths()
            .data_dir
            .clone();
        let session_owner =
            talos_run_control::SessionOwner::new(data_dir.join("session-locks"), session_kind);
        let session_gate = SessionGate::new(data_dir.join("execution-admission"));
        let manager = Arc::new(self.build_manager(Some(session_owner.clone())));
        let host = Arc::new(ExecutionHost {
            attached: AtomicBool::new(false),
            delivery_drain: Default::default(),
            session_owner,
            session_gate,
            environment: manager,
            binder: self.resource_binder(talos_types::LOCAL_COMPUTER_ID),
            resources: Some(self.resource_bindings.clone()),
            finished: CancellationToken::new(),
            kind: session_kind,
            scheduler_stop: CancellationToken::new(),
            scheduler: Mutex::new(None),
        });
        let host_port: Arc<dyn LocalExecutionPort> = host.clone();
        self.resource_bindings
            .attachment
            .attach_host(&host_port)
            .map_err(|_| TalosError::internal("Execution host already installed"))?;
        *host_slot = Some(host.clone());
        Ok(host)
    }

    pub fn execution_capabilities(
        &self,
        host: &Arc<ExecutionHost>,
        peer_id: &str,
    ) -> TalosResult<ExecutionCapabilities> {
        self.ensure_execution_host(host)?;
        if host.is_finished() {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Execution entry has stopped.",
            ));
        }
        if host.attached.swap(true, Ordering::AcqRel) {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Execution entry is already attached.",
            ));
        }
        Ok(ExecutionCapabilities::live(
            JournalCapabilities {
                execution_store: self.execution_store.clone(),
                config: self.config(),
                worktrees: self.worktrees.clone(),
                session_gate: host.session_gate.clone(),
                session_owner: host.session_owner(),
                environment: self.local_environment(host)?,
                peer_id: peer_id.to_owned(),
            },
            self.harnesses.clone(),
            host.local_resources(),
            self.llm_provider_router.clone(),
            host.finished.clone(),
            host.clone(),
            self.resource_bindings.attachment.clone(),
        ))
    }

    pub(crate) fn retained_turns(&self) -> Vec<talos_types::AgentTurnRef> {
        self.execution_host
            .lock()
            .expect("Execution host lock")
            .as_ref()
            .map(|host| host.session_owner().retained_turns())
            .unwrap_or_default()
    }

    pub(crate) async fn stop_execution_host(&self) -> TalosResult<()> {
        let host = {
            self.execution_host
                .lock()
                .expect("Execution host lock")
                .as_ref()
                .cloned()
        };
        if let Some(host) = host {
            host.shutdown().await?;
        }
        Ok(())
    }

    pub(crate) fn ensure_execution_host(&self, host: &ExecutionHost) -> TalosResult<()> {
        let host_slot = self.execution_host.lock().expect("Execution host lock");
        if !host_slot
            .as_ref()
            .is_some_and(|entry| std::ptr::eq(entry.as_ref(), host))
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Execution entry belongs to a different runtime instance.",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::assembly::runtime_tests::test_storage_with_migrations;
    use talos_fs::FileSystem;
    pub(crate) struct UnusedFiles;
    impl agent_protocol::AttachmentReader for UnusedFiles {
        fn read<'a>(
            &'a self,
            _: &'a agent_protocol::TurnFileScope,
            _: &'a [String],
        ) -> talos_agent::AgentFuture<'a, TalosResult<Vec<agent_protocol::ResolvedAttachment>>>
        {
            Box::pin(async { Ok(vec![]) })
        }
    }
    impl talos_tools::ToolImageStore for UnusedFiles {
        fn save<'a>(
            &'a self,
            _: &'a str,
            _: Vec<talos_llm_provider::Attachment>,
        ) -> talos_agent::AgentFuture<'a, TalosResult<Vec<talos_types::FileInfo>>> {
            Box::pin(async { Ok(vec![]) })
        }
        fn read<'a>(
            &'a self,
            _: &'a str,
            _: &'a [String],
        ) -> talos_agent::AgentFuture<'a, TalosResult<Vec<talos_llm_provider::Attachment>>>
        {
            Box::pin(async { Ok(vec![]) })
        }
    }

    #[tokio::test]
    async fn repeated_entries_share_one_boundary_and_adapter_retains_namespace_ownership() {
        let home = tempfile::tempdir().unwrap();
        let config = talos_config::Config::default()
            .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().to_owned()));
        let lock = config.talos_paths().data_dir.join("execution.lock");
        let runtime = crate::assembly::ExecutionRuntime::build(
            config,
            crate::assembly::SessionResources {
                attachment_reader: Arc::new(UnusedFiles),
                tool_image_store: Arc::new(UnusedFiles),
                session_owner: None,
            },
        )
        .await
        .unwrap();
        let first = runtime
            .start(talos_error::SessionOwnerKind::Server)
            .await
            .unwrap();
        let second = runtime
            .clone()
            .start(talos_error::SessionOwnerKind::Server)
            .await
            .unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert!(runtime
            .start(talos_error::SessionOwnerKind::Tui)
            .await
            .err()
            .unwrap()
            .is_code(ErrorCode::Conflict));
        let retained = first.local_resources();
        drop(first);
        drop(second);
        drop(runtime);
        assert!(talos_fs::std_fs().try_file_lock(&lock).unwrap().is_none());
        drop(retained);
        assert!(talos_fs::std_fs().try_file_lock(&lock).unwrap().is_some());
    }
    #[tokio::test]
    async fn another_namespace_owner_is_reported_as_held_and_releases_on_drop() {
        let home = tempfile::tempdir().unwrap();
        let config = talos_config::Config::default()
            .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().to_owned()));
        let build = || {
            crate::assembly::ExecutionRuntime::build(
                config.clone(),
                crate::assembly::SessionResources {
                    attachment_reader: Arc::new(UnusedFiles),
                    tool_image_store: Arc::new(UnusedFiles),
                    session_owner: None,
                },
            )
        };
        let first = build().await.unwrap();
        assert!(build().await.err().unwrap().is_code(ErrorCode::SessionHeld));
        drop(first);
        let reopened = build().await.unwrap();
        drop(reopened);
    }

    #[tokio::test]
    async fn single_attachment_rejects_second_attach_and_shutdown_cancels_turn_admission() {
        let home = tempfile::tempdir().unwrap();
        let config = talos_config::Config::default()
            .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().to_owned()));
        let runtime = crate::assembly::ExecutionRuntime::build(
            config.clone(),
            crate::assembly::SessionResources {
                attachment_reader: Arc::new(UnusedFiles),
                tool_image_store: Arc::new(UnusedFiles),
                session_owner: None,
            },
        )
        .await
        .unwrap();
        let host = runtime
            .start(talos_error::SessionOwnerKind::Server)
            .await
            .unwrap();
        let capabilities = runtime
            .execution_capabilities(&host, "11111111-1111-4111-8111-111111111111")
            .unwrap();
        assert!(runtime
            .execution_capabilities(&host, "22222222-2222-4222-8222-222222222222")
            .err()
            .unwrap()
            .is_code(ErrorCode::Conflict));

        let storage = test_storage_with_migrations().await;
        let sessions = Arc::new(
            talos_store::session::SqliteSessionStore::new(storage.clone())
                .await
                .unwrap(),
        );
        let projects = Arc::new(
            talos_store::project::SqliteProjectStore::new(storage.clone())
                .await
                .unwrap(),
        );
        let node_store = Arc::new(talos_store::node::SqliteNodeStore::new(&storage));
        talos_store::node::NodeStore::upsert_local(
            node_store.as_ref(),
            talos_types::NodeStatus::Enabled,
            1,
        )
        .await
        .unwrap();
        let auth = Arc::new(crate::assembly::runtime_tests::TestAuthService);
        let assemble = |capabilities| {
            talos_service::TalosService::with_execution_capabilities(
                talos_service::NodeAccess::local(node_store.clone(), Default::default()),
                sessions.clone(),
                projects.clone(),
                Arc::new(talos_service::TimelineEventService::new()),
                config.clone(),
                auth.clone(),
                auth.clone(),
                capabilities,
            )
        };
        let service = assemble(capabilities.clone()).unwrap();
        assert!(assemble(capabilities)
            .err()
            .unwrap()
            .is_code(ErrorCode::Conflict));
        service.start_session_automation().unwrap();
        assert!(host.has_automation_scheduler());
        host.shutdown().await.unwrap();
        let err = service
            .start_turn(
                &talos_service::Actor::regular("member-user"),
                talos_types::talos::SessionSource::http(),
                crate::assembly::runtime_tests::start_turn_request("stopped-session", "hello"),
                None,
            )
            .await
            .unwrap_err();
        assert!(err.is_code(ErrorCode::ServiceUnavailable));
    }
}
