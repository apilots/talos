//! Local NodeEnvironment wrapper enforcing cancellation, configuration fencing, and durable state reads.
use std::future::Future;
use std::sync::Arc;

use agent_protocol::{AgentFuture, AgentResult, EnvironmentContext, NodeEnvironment};
use futures_util::StreamExt;
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio_util::sync::CancellationToken;

use crate::turns::session_gate::{self, SessionGate};

#[derive(Clone)]
pub(crate) struct LocalEnvironment {
    environment: Arc<dyn NodeEnvironment>,
    session_gate: SessionGate,
    execution_store: Option<Arc<talos_store::SqliteExecutionStore>>,
    session_owner: talos_run_control::SessionOwner,
    stopped: CancellationToken,
    management_only: bool,
}

impl LocalEnvironment {
    pub(crate) fn build(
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
            Some(&self.environment),
            None,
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

    fn read_session_events(
        &self,
        params: agent_protocol::AgentSessionEventsParams,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::AgentSessionEventsResult>> {
        Box::pin(async move {
            let environment = self.environment.as_ref();
            self.invoke_environment(false, || environment.read_session_events(params))
                .await
        })
    }

    fn read_execution_payload(
        &self,
        params: agent_protocol::AgentExecutionPayloadParams,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::AgentExecutionPayloadResult>> {
        Box::pin(async move {
            let environment = self.environment.as_ref();
            self.invoke_environment(false, || environment.read_execution_payload(params))
                .await
        })
    }

    fn read_session_execution_state(
        &self,
        session: agent_protocol::AgentSessionContext,
    ) -> AgentFuture<'_, TalosResult<Option<agent_protocol::SessionExecutionState>>> {
        Box::pin(async move {
            self.ensure_active()?;
            tokio::select! {
                biased;
                _ = self.stopped.cancelled() => Err(service_unavailable()),
                result = self.durable_state(&session) => result.map(Some),
            }
        })
    }

    fn history_generation(
        &self,
        session: agent_protocol::AgentSessionContext,
    ) -> AgentFuture<'_, TalosResult<Option<u64>>> {
        Box::pin(async move {
            let environment = self.environment.as_ref();
            self.invoke_environment(false, || environment.history_generation(session))
                .await
        })
    }

    agent_protocol::for_each_environment_method!(expand_local_environment_method);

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
            let updates = environment.worktree(context, request).await?;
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

pub(super) fn leased_worktree_updates(
    stopped: CancellationToken,
    mut updates: agent_protocol::WorktreeUpdateStream,
) -> agent_protocol::WorktreeUpdateStream {
    let (sender, receiver) = tokio::sync::mpsc::channel(4);
    tokio::spawn(async move {
        loop {
            let update = tokio::select! {
                biased;
                _ = stopped.cancelled() => {
                    let _ = sender.send(Err(service_unavailable())).await;
                    break;
                }
                update = updates.next() => update,
            };
            match update {
                Some(update) => {
                    if sender.send(update).await.is_err() {
                        break;
                    }
                }
                None => break,
            }
        }
    });
    Box::pin(futures_util::stream::unfold(
        receiver,
        |mut receiver| async move { receiver.recv().await.map(|update| (update, receiver)) },
    ))
}
