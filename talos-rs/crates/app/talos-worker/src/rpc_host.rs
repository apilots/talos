//! In-process boundary lifecycle for an existing Worker runtime.

use crate::ingress::{AgentHarnessRpcAdapter, AgentInvocationResourceBinder, WorkerExecution};
use agent_protocol::NodeAuth;
use std::sync::Arc;
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio_util::sync::CancellationToken;

pub(crate) struct WorkerBoundary {
    pub(crate) host: Arc<WorkerRpcHost>,
    pub(crate) auth: NodeAuth,
    node_id: String,
    kind: talos_error::SessionOwnerKind,
    pub(crate) embedded: bool,
}

/// Local and remote entries share one execution owner and its resource ports.
pub struct WorkerRpcHost {
    pub(crate) execution: WorkerExecution,
    local_coordinator_id: String,
    pub(crate) binder: AgentInvocationResourceBinder,
    pub(crate) resources: Option<crate::resource_binding::ResourceBindings>,
    pub(crate) finished: CancellationToken,
}

impl WorkerRpcHost {
    pub fn session_owner(&self) -> talos_run_control::SessionOwner {
        self.execution.session_owner()
    }

    pub(crate) fn local_coordinator_id(&self) -> &str {
        &self.local_coordinator_id
    }

    pub(crate) fn local_resources(&self) -> crate::ingress::LocalResourceBinder {
        let bind = self.binder.clone();
        Arc::new(move |auth, session| bind(auth, session, None))
    }

    pub(crate) fn child_resources(
        &self,
        parent: agent_protocol::AgentSessionContext,
    ) -> crate::ingress::LocalResourceBinder {
        let Some(resources) = self.resources.clone() else {
            return self.local_resources();
        };
        let execution = self.execution.clone();
        Arc::new(move |auth, session| {
            let result = execution
                .authorized_account(auth)
                .and_then(|owner| resources.inherit(&parent, auth, session, owner.as_deref()));
            Box::pin(std::future::ready(result))
        })
    }

    pub fn adapter(&self) -> AgentHarnessRpcAdapter {
        AgentHarnessRpcAdapter::new(self.execution.clone())
            .with_resource_binder(self.binder.clone())
    }

    /// Observe local shutdown; embedded execution has no network listener task.
    pub async fn stopped(&self) {
        self.finished.cancelled().await;
    }

    pub fn is_finished(&self) -> bool {
        self.finished.is_cancelled()
    }

    pub async fn shutdown(&self) -> TalosResult<()> {
        self.execution.clear_local_auth();
        self.execution.clear_registration();
        self.finished.cancel();
        Ok(())
    }
}

impl Drop for WorkerRpcHost {
    fn drop(&mut self) {
        self.execution.clear_local_auth();
        self.execution.clear_registration();
        self.finished.cancel();
    }
}

impl crate::TalosWorker {
    /// Builds a listener-free library entry to these exact Harness instances.
    /// The private process credential is not a cloud lease or a public grant.
    pub async fn start_local(
        &self,
        session_kind: talos_error::SessionOwnerKind,
    ) -> TalosResult<(Arc<WorkerRpcHost>, NodeAuth)> {
        self.execution_host("embedded", session_kind, true, || {
            WorkerExecution::new("embedded".into(), self.config(), vec![])
                .with_session_policy(session_kind)
                .with_registration_revocation_hook({
                    let plugins = self.plugin_manager();
                    Arc::new(move || plugins.cancel_remote_mcp_authorizations())
                })
        })
    }

    pub(crate) async fn ensure_local_execution(
        &self,
        preferred_kind: Option<talos_error::SessionOwnerKind>,
    ) -> TalosResult<(Arc<WorkerRpcHost>, NodeAuth)> {
        let existing = {
            let boundary = self
                .execution_boundary
                .lock()
                .expect("Worker boundary lock");
            boundary.as_ref().map(|entry| {
                (
                    entry.host.clone(),
                    entry.auth.clone(),
                    entry.kind,
                    entry.embedded,
                )
            })
        };
        if let Some((host, auth, kind, embedded)) = existing {
            if !embedded {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Local session delivery is only supported on embedded Worker hosts.",
                ));
            }
            if preferred_kind.is_some_and(|wanted| wanted != kind) {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Worker execution entry policy is already fixed.",
                ));
            }
            if host.is_finished() {
                return Err(TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Worker execution entry has stopped.",
                ));
            }
            return Ok((host, auth));
        }
        self.start_local(preferred_kind.unwrap_or(talos_error::SessionOwnerKind::Server))
            .await
    }

    pub(crate) fn execution_host(
        &self,
        node_id: &str,
        kind: talos_error::SessionOwnerKind,
        embedded: bool,
        build: impl FnOnce() -> WorkerExecution,
    ) -> TalosResult<(Arc<WorkerRpcHost>, NodeAuth)> {
        let mut boundary = self
            .execution_boundary
            .lock()
            .expect("Worker boundary lock");
        if let Some(existing) = boundary.as_ref() {
            if existing.node_id != node_id || existing.kind != kind || existing.embedded != embedded
            {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Worker execution entry policy is already fixed.",
                ));
            }
            if existing.host.is_finished() {
                return Err(TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Worker execution entry has stopped.",
                ));
            }
            return Ok((existing.host.clone(), existing.auth.clone()));
        }
        let execution = build();
        let manager = self.build_manager(Some(execution.session_owner()));
        let execution = execution
            .with_environment(Arc::new(manager))
            .with_router(self.router.clone())
            .with_execution_store(self.execution_store.clone());
        let execution = if embedded {
            let drain_for_idle = self.delivery_drain.clone();
            execution.with_session_idle_hook(Arc::new(move |session_id| {
                drain_for_idle.notify_session_ready(session_id);
            }))
        } else {
            execution
        };
        let auth = NodeAuth {
            node_id: node_id.into(),
            token: format!(
                "{}{}",
                uuid::Uuid::new_v4().simple(),
                uuid::Uuid::new_v4().simple()
            ),
        };
        execution.install_local_auth(&auth)?;
        let host = Arc::new(WorkerRpcHost {
            execution,
            binder: self.resource_binder(),
            local_coordinator_id: uuid::Uuid::new_v4().to_string(),
            resources: Some(self.resource_bindings.clone()),
            finished: CancellationToken::new(),
        });
        self.resource_bindings
            .host
            .set(Arc::downgrade(&host))
            .map_err(|_| TalosError::internal("Worker execution host already installed"))?;
        host.start_automation(auth.clone());
        *boundary = Some(WorkerBoundary {
            host: host.clone(),
            auth: auth.clone(),
            node_id: node_id.into(),
            kind,
            embedded,
        });
        drop(boundary);
        if embedded {
            self.delivery_drain.wake_all();
        }
        Ok((host, auth))
    }

    pub(crate) fn retained_turns(&self) -> Vec<talos_types::AgentTurnRef> {
        self.execution_boundary
            .lock()
            .expect("Worker boundary lock")
            .as_ref()
            .map(|boundary| boundary.host.session_owner().retained_turns())
            .unwrap_or_default()
    }

    pub(crate) async fn stop_execution_host(&self) -> TalosResult<()> {
        let host = {
            self.execution_boundary
                .lock()
                .expect("Worker boundary lock")
                .as_ref()
                .map(|boundary| boundary.host.clone())
        };
        if let Some(host) = host {
            host.shutdown().await?;
        }
        Ok(())
    }

    pub(crate) fn ensure_execution_host(&self, host: &WorkerRpcHost) -> TalosResult<()> {
        let boundary = self
            .execution_boundary
            .lock()
            .expect("Worker boundary lock");
        if !boundary
            .as_ref()
            .is_some_and(|entry| std::ptr::eq(entry.host.as_ref(), host))
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Execution entry belongs to a different Worker instance.",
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
        let lock = config.talos_paths().data_dir.join("worker/execution.lock");
        let worker = crate::TalosWorker::build(
            config,
            crate::TalosWorkerResources {
                attachment_reader: Arc::new(UnusedFiles),
                tool_image_store: Arc::new(UnusedFiles),
                session_owner: None,
            },
        )
        .await
        .unwrap();
        let (first, auth) = worker
            .start_local(talos_error::SessionOwnerKind::Server)
            .await
            .unwrap();
        let (second, second_auth) = worker
            .clone()
            .start_local(talos_error::SessionOwnerKind::Server)
            .await
            .unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert!(auth.node_id == second_auth.node_id && auth.token == second_auth.token);
        assert!(worker
            .start_local(talos_error::SessionOwnerKind::Tui)
            .await
            .err()
            .unwrap()
            .is_code(ErrorCode::Conflict));
        let adapter = first.adapter();
        drop(first);
        drop(second);
        drop(worker);
        assert!(talos_fs::std_fs().try_file_lock(&lock).unwrap().is_none());
        drop(adapter);
        assert!(talos_fs::std_fs().try_file_lock(&lock).unwrap().is_some());
    }
    #[tokio::test]
    async fn another_namespace_owner_is_reported_as_held_and_releases_on_drop() {
        let home = tempfile::tempdir().unwrap();
        let config = talos_config::Config::default()
            .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().to_owned()));
        let build = || {
            crate::TalosWorker::build(
                config.clone(),
                crate::TalosWorkerResources {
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
#[path = "agent/subagent/control_tests.rs"]
mod control_tests;
