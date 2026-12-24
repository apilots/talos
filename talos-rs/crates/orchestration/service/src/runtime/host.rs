//! In-process boundary lifecycle for an existing execution runtime.

use crate::execution::{ExecutionEngine, LocalResourceBinder};
use std::sync::Arc;
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio_util::sync::CancellationToken;

/// Local host execution boundary owning one execution engine instance and its resource ports.
pub struct ExecutionHost {
    pub(crate) execution: ExecutionEngine,
    pub(crate) binder: LocalResourceBinder,
    pub(crate) resources: Option<crate::runtime::resource_binding::ResourceBindings>,
    pub(crate) finished: CancellationToken,
    pub(crate) kind: talos_error::SessionOwnerKind,
}

impl ExecutionHost {
    pub fn session_owner(&self) -> talos_run_control::SessionOwner {
        self.execution.session_owner()
    }

    pub(crate) fn local_resources(&self) -> crate::execution::LocalResourceBinder {
        self.binder.clone()
    }

    pub(crate) fn child_resources(
        &self,
        parent: agent_protocol::AgentSessionContext,
    ) -> crate::execution::LocalResourceBinder {
        let Some(resources) = self.resources.clone() else {
            return self.local_resources();
        };
        let execution = self.execution.clone();
        Arc::new(move |session| {
            let result = execution
                .ensure_active()
                .and_then(|()| resources.inherit(&parent, execution.node_id(), session, None));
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

    pub async fn shutdown(&self) -> TalosResult<()> {
        self.execution.stop();
        self.finished.cancel();
        Ok(())
    }
}

impl Drop for ExecutionHost {
    fn drop(&mut self) {
        self.execution.stop();
        self.finished.cancel();
    }
}

impl crate::runtime::ExecutionRuntime {
    /// Builds a listener-free library entry to these exact Harness instances.
    pub async fn start(
        &self,
        session_kind: talos_error::SessionOwnerKind,
    ) -> TalosResult<Arc<ExecutionHost>> {
        self.execution_host(session_kind, || {
            ExecutionEngine::new(talos_types::LOCAL_COMPUTER_ID.into(), self.config(), vec![])
                .with_session_policy(session_kind)
        })
    }

    pub(crate) fn execution_host(
        &self,
        kind: talos_error::SessionOwnerKind,
        build: impl FnOnce() -> ExecutionEngine,
    ) -> TalosResult<Arc<ExecutionHost>> {
        let mut host_slot = self.execution_host.lock().expect("Execution host lock");
        if let Some(existing) = host_slot.as_ref() {
            if existing.kind != kind {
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
        let execution = build();
        let manager = self.build_manager(Some(execution.session_owner()));
        let execution = execution
            .with_environment(Arc::new(manager))
            .with_runtime_routes(self.harnesses.clone(), self.worktrees.clone())
            .with_execution_store(self.execution_store.clone());
        let finished = execution.stopped_token();
        let host = Arc::new(ExecutionHost {
            execution,
            binder: self.resource_binder(talos_types::LOCAL_COMPUTER_ID),
            resources: Some(self.resource_bindings.clone()),
            finished,
            kind,
        });
        self.resource_bindings
            .host
            .set(Arc::downgrade(&host))
            .map_err(|_| TalosError::internal("Execution host already installed"))?;
        host.start_automation();
        *host_slot = Some(host.clone());
        Ok(host)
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
        let runtime = crate::runtime::ExecutionRuntime::build(
            config,
            crate::runtime::SessionResources {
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
            crate::runtime::ExecutionRuntime::build(
                config.clone(),
                crate::runtime::SessionResources {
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
}

#[cfg(test)]
#[path = "../agent/subagent/control_tests.rs"]
mod control_tests;
