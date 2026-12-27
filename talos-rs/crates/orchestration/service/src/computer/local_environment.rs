//! Local NodeEnvironment wrapper enforcing cancellation, configuration fencing, and durable state reads.
use std::future::Future;
use std::sync::Arc;

use agent_protocol::{AgentFuture, AgentResult, EnvironmentContext, NodeEnvironment};
use futures_util::StreamExt;
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio_util::sync::CancellationToken;

use crate::turns::session_gate::{self, SessionGate};

#[derive(Clone)]
pub struct LocalEnvironment {
    environment: Arc<dyn NodeEnvironment>,
    session_gate: SessionGate,
    execution_store: Option<Arc<talos_store::SqliteExecutionStore>>,
    session_owner: talos_run_control::SessionOwner,
    stopped: CancellationToken,
    management_only: bool,
}

impl LocalEnvironment {
    pub fn build(
        environment: Arc<dyn NodeEnvironment>,
        session_gate: SessionGate,
        execution_store: Option<Arc<talos_store::SqliteExecutionStore>>,
        session_owner: talos_run_control::SessionOwner,
        stopped: CancellationToken,
        management_only: bool,
    ) -> Arc<dyn NodeEnvironment> {
        Arc::new(Self {
            environment,
            session_gate,
            execution_store,
            session_owner,
            stopped,
            management_only,
        })
    }

    fn ensure_active(&self) -> TalosResult<()> {
        if self.stopped.is_cancelled() {
            return Err(service_unavailable());
        }
        Ok(())
    }

    fn authorized_environment(
        &self,
        context: &EnvironmentContext,
    ) -> TalosResult<&dyn NodeEnvironment> {
        self.ensure_active()?;
        if !agent_protocol::valid_environment_context(context) {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Agent request is invalid",
            ));
        }
        Ok(self.environment.as_ref())
    }

    async fn invoke_environment<T, F: Future<Output = TalosResult<T>>>(
        &self,
        reserve: bool,
        operation: impl FnOnce() -> F,
    ) -> TalosResult<T> {
        self.ensure_active()?;
        let _configuration = if reserve {
            Some(self.reserve_configuration().await.map_err(|error| {
                if error.is_code(ErrorCode::ActiveTurnRunning) {
                    TalosError::from_source(
                        ErrorCode::Conflict,
                        "Computer configuration cannot change while execution is active",
                        error,
                    )
                } else {
                    error
                }
            })?)
        } else {
            None
        };
        tokio::select! {
            biased;
            _ = self.stopped.cancelled() => Err(service_unavailable()),
            result = operation() => result,
        }
    }

    async fn reserve_configuration(&self) -> TalosResult<session_gate::Reservation> {
        let reservation = match self.session_gate.reserve_configuration() {
            // Startup may have settled an interrupted Turn in the journal before
            // its marker was reconciled. Retry once after checking active markers.
            Err(error) if error.is_code(ErrorCode::ActiveTurnRunning) => {
                for scope in self.session_gate.active_sessions()? {
                    if self.durable_state(&scope).await?.active_turn.is_some() {
                        return Err(error);
                    }
                }
                self.session_gate.reserve_configuration()?
            }
            result => result?,
        };
        // Keep admission fenced while checking journal-only Turns as well.
        if let Some(store) = &self.execution_store {
            if !store.active_session_ids().await?.is_empty() {
                return Err(TalosError::new(
                    ErrorCode::ActiveTurnRunning,
                    "Execution journal contains unfinished Turns",
                ));
            }
        }
        Ok(reservation)
    }

    async fn durable_state(
        &self,
        session: &agent_protocol::AgentSessionContext,
    ) -> TalosResult<agent_protocol::SessionExecutionState> {
        crate::turns::durable_state_with(
            &self.session_gate,
            Some(&self.session_owner),
            self.execution_store.as_ref(),
            self.management_only,
            session,
        )
        .await
    }
}

macro_rules! local_environment {
    (session_activity, ($param:ident: $ty:ty), $result:ty, $reserve:expr) => {
        fn session_activity(
            &self,
            context: EnvironmentContext,
            $param: $ty,
        ) -> AgentFuture<'_, AgentResult<$result>> {
            Box::pin(async move {
                let environment = self.authorized_environment(&context)?;
                let _maintenance =
                    if $param.action == talos_types::SessionActivityAction::NativeHistory {
                        self.session_gate
                            .reserve_native_history_ingress(&$param.session_id)?
                    } else {
                        None
                    };
                self.invoke_environment(($reserve)(&$param), || {
                    environment.session_activity(context, $param)
                })
                .await
            })
        }
    };
    ($method:ident, ($($param:ident: $ty:ty)?), $result:ty, $reserve:expr) => {
        fn $method(
            &self,
            context: EnvironmentContext,
            $($param: $ty,)?
        ) -> AgentFuture<'_, AgentResult<$result>> {
            Box::pin(async move {
                let environment = self.authorized_environment(&context)?;
                self.invoke_environment(($reserve)(&($($param)?)), || environment.$method(context $(, $param)?)).await
            })
        }
    };
}
macro_rules! expand_local_environment_method {
    ($(($method:ident, ($($params:ty)?), $result:ty, ($reserve:expr)))*) => {
        $(local_environment!($method, ($(params: $params)?), $result, $reserve);)*
    };
}

impl NodeEnvironment for LocalEnvironment {
    fn prepare_successor(
        &self,
        context: agent_protocol::EnvironmentContext,
        params: agent_protocol::AgentDefinitionCreateParams,
        session_id: String,
        publish: bool,
    ) -> agent_protocol::AgentFuture<'_, TalosResult<talos_types::AgentDefinitionInfo>> {
        Box::pin(async move {
            self.authorized_environment(&context)?
                .prepare_successor(context, params, session_id, publish)
                .await
        })
    }

    fn local_active_session_ids(&self) -> AgentFuture<'_, AgentResult<Vec<String>>> {
        Box::pin(async move {
            self.invoke_environment(false, || async {
                let mut ids: std::collections::HashSet<_> = self
                    .session_gate
                    .active_sessions()?
                    .into_iter()
                    .map(|scope| scope.session_id)
                    .collect();
                if let Some(store) = &self.execution_store {
                    ids.extend(store.active_session_ids().await?);
                }
                Ok(ids.into_iter().collect())
            })
            .await
        })
    }

    agent_protocol::for_each_environment_method!(expand_local_environment_method);

    fn publish_artifact(
        &self,
        context: EnvironmentContext,
        submission: agent_protocol::managed_files::ArtifactSubmission,
        body: agent_protocol::managed_files::FileByteStream,
    ) -> AgentFuture<'_, TalosResult<talos_types::ArtifactPublishResponse>> {
        Box::pin(async move {
            let env = self.authorized_environment(&context)?;
            self.invoke_environment(false, || env.publish_artifact(context, submission, body))
                .await
        })
    }

    fn list_artifacts(
        &self,
        context: EnvironmentContext,
        request: talos_types::ArtifactListRequest,
    ) -> AgentFuture<'_, TalosResult<talos_types::ArtifactListResponse>> {
        Box::pin(async move {
            let env = self.authorized_environment(&context)?;
            self.invoke_environment(false, || env.list_artifacts(context, request))
                .await
        })
    }
    fn upload_file_stream(
        &self,
        context: EnvironmentContext,
        request: talos_types::FileUploadRequest,
        body: agent_protocol::managed_files::FileByteStream,
    ) -> AgentFuture<'_, AgentResult<talos_types::FileUploadResponse>> {
        Box::pin(async move {
            let environment = self.authorized_environment(&context)?;
            self.invoke_environment(false, || {
                environment.upload_file_stream(context, request, body)
            })
            .await
        })
    }

    fn read_file_content(
        &self,
        context: EnvironmentContext,
        request: talos_types::FileReadRequest,
        max_bytes: u64,
    ) -> AgentFuture<'_, AgentResult<agent_protocol::managed_files::FileContent>> {
        Box::pin(async move {
            let environment = self.authorized_environment(&context)?;
            self.invoke_environment(false, || {
                environment.read_file_content(context, request, max_bytes)
            })
            .await
        })
    }

    fn worktree(
        &self,
        context: EnvironmentContext,
        request: talos_types::WorktreeRequest,
    ) -> AgentFuture<'_, AgentResult<agent_protocol::WorktreeUpdateStream>> {
        Box::pin(async move {
            let environment = self.authorized_environment(&context)?;
            let updates = self
                .invoke_environment(false, || environment.worktree(context, request))
                .await?;
            Ok(leased_worktree_updates(self.stopped.clone(), updates))
        })
    }
}

fn service_unavailable() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "Execution entry has stopped.",
    )
}

fn leased_worktree_updates(
    stopped: CancellationToken,
    updates: agent_protocol::WorktreeUpdateStream,
) -> agent_protocol::WorktreeUpdateStream {
    // The workspace producer already applies backpressure. Stop before draining buffered updates.
    Box::pin(futures_util::stream::unfold(
        Some((stopped, updates)),
        |state| async move {
            let (stopped, mut updates) = state?;
            let update = tokio::select! {
                biased;
                _ = stopped.cancelled() => return Some((Err(service_unavailable()), None)),
                update = updates.next() => update?,
            };
            Some((update, Some((stopped, updates))))
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn local_environment_fences_configuration_and_shutdown_in_both_modes() {
        let home = tempfile::tempdir().unwrap();
        for management_only in [false, true] {
            let gate = SessionGate::ephemeral();
            let stopped = CancellationToken::new();
            let environment = LocalEnvironment::build(
                Arc::new(crate::computer::Manager::new(Default::default(), None)),
                gate.clone(),
                None,
                talos_run_control::SessionOwner::new(
                    home.path(),
                    talos_error::SessionOwnerKind::Server,
                ),
                stopped.clone(),
                management_only,
            );
            let context = EnvironmentContext {
                user_id: "owner".into(),
                ..Default::default()
            };
            assert!(environment
                .workspace_info(Default::default())
                .await
                .unwrap_err()
                .is_code(ErrorCode::InvalidRequest));
            let reservation = gate.reserve_configuration().unwrap();
            let reload = || {
                environment.reload_config(
                    context.clone(),
                    talos_types::ConfigReloadRequest { node_id: None },
                )
            };
            assert!(reload().await.unwrap_err().is_code(ErrorCode::Conflict));
            drop(reservation);
            assert!(environment
                .local_active_session_ids()
                .await
                .unwrap()
                .is_empty());
            stopped.cancel();
            assert!(environment
                .local_active_session_ids()
                .await
                .unwrap_err()
                .is_code(ErrorCode::ServiceUnavailable));
            assert!(environment
                .workspace_info(context)
                .await
                .unwrap_err()
                .is_code(ErrorCode::ServiceUnavailable));
        }
    }

    #[tokio::test]
    async fn worktree_stream_reports_shutdown_once_and_drops_its_source() {
        let stopped = CancellationToken::new();
        let mut stream =
            leased_worktree_updates(stopped.clone(), Box::pin(futures_util::stream::pending()));
        assert!(futures_util::poll!(stream.next()).is_pending());
        stopped.cancel();
        assert!(stream
            .next()
            .await
            .unwrap()
            .unwrap_err()
            .is_code(ErrorCode::ServiceUnavailable));
        assert!(stream.next().await.is_none());
    }
}
