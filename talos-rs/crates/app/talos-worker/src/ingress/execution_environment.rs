//! The host owns environment reservations and lease lifetime for both entry points.
use super::*;
// `agent_protocol::for_each_submit_rpc!` emits `agent_pb::*` for public wire types re-exported by `agent_protocol`.
use agent_protocol as agent_pb;
use agent_protocol::{AgentFuture, AgentResult, WorkerEnvironment, WorkerEnvironmentContext};
use futures_util::StreamExt;

struct LocalEnvironment {
    host: WorkerExecution,
    auth: NodeAuth,
}
impl WorkerExecution {
    pub(super) fn environment(&self) -> TalosResult<&Arc<dyn WorkerEnvironment>> {
        self.environment.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Worker environment is unavailable",
            )
        })
    }

    pub(super) async fn invoke_environment<T, F: Future<Output = TalosResult<T>>>(
        &self,
        lease: &Lease,
        reserve: bool,
        operation: impl FnOnce() -> F,
    ) -> TalosResult<T> {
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
            _ = lease.ended() => Err(unauthenticated()),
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
                    "Worker journal contains unfinished Turns",
                ));
            }
        }
        Ok(reservation)
    }

    pub(crate) fn local_environment(
        &self,
        auth: NodeAuth,
    ) -> TalosResult<Arc<dyn WorkerEnvironment>> {
        if self.authorize(&auth)?.owner != AuthorizationOwner::Host {
            return Err(unauthenticated());
        }
        Ok(Arc::new(LocalEnvironment {
            host: self.clone(),
            auth,
        }))
    }
}
impl LocalEnvironment {
    fn authorized_environment(
        &self,
        context: &WorkerEnvironmentContext,
    ) -> TalosResult<(Lease, &dyn WorkerEnvironment)> {
        let lease = self.host.authorize(&self.auth)?;
        if !agent_protocol::valid_environment_context(context) {
            return Err(invalid_request());
        }
        Ok((lease, self.host.environment()?.as_ref()))
    }
}
macro_rules! local_environment {
    ($method:ident, ($($param:ident: $ty:ty)?), $result:ty, $reserve:expr) => {
        fn $method(
            &self,
            context: WorkerEnvironmentContext,
            $($param: $ty,)?
        ) -> AgentFuture<'_, AgentResult<$result>> {
            Box::pin(async move {
                let (lease, environment) = self.authorized_environment(&context)?;
                self.host.invoke_environment(&lease, ($reserve)(&($($param)?)), || environment.$method(context $(, $param)?)).await
            })
        }
    };
}
macro_rules! expand_local_submit_environment {
    (() $($group:tt [
        $(($method:ident, $($params:ty)?, $result:ty, $command:ident, $response:ident,
           $enc:expr, $dec:expr, $er:expr, $dr:expr, $boxed:ident, $command_box:ident, ($reserve:expr)))*
    ])*) => {
        $($(local_environment!($method, ($(params: $params)?), $result, $reserve);)*)*
    };
}
impl WorkerEnvironment for LocalEnvironment {
    fn local_active_session_ids(&self) -> AgentFuture<'_, AgentResult<Vec<String>>> {
        Box::pin(async move {
            let lease = self.host.authorize(&self.auth)?;
            self.host
                .invoke_environment(&lease, false, || async {
                    let mut ids: std::collections::HashSet<_> = self
                        .host
                        .session_gate
                        .active_sessions()?
                        .into_iter()
                        .map(|scope| scope.session_id)
                        .collect();
                    if let Some(store) = &self.host.execution_store {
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
            let lease = self.host.authorize(&self.auth)?;
            let environment = self.host.environment()?;
            self.host
                .invoke_environment(&lease, false, || environment.read_session_events(params))
                .await
        })
    }
    fn read_execution_payload(
        &self,
        params: agent_protocol::AgentExecutionPayloadParams,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::AgentExecutionPayloadResult>> {
        Box::pin(async move {
            let lease = self.host.authorize(&self.auth)?;
            let environment = self.host.environment()?;
            self.host
                .invoke_environment(&lease, false, || environment.read_execution_payload(params))
                .await
        })
    }
    fn read_session_execution_state(
        &self,
        session: agent_protocol::AgentSessionContext,
    ) -> AgentFuture<'_, TalosResult<Option<agent_protocol::SessionExecutionState>>> {
        Box::pin(async move {
            let lease = self.host.authorize(&self.auth)?;
            tokio::select! { biased; _ = lease.ended() => Err(unauthenticated()), result = self.host.durable_state(&session) => result.map(Some) }
        })
    }

    agent_protocol::for_each_submit_rpc!(expand_local_submit_environment);
    fn upload_file_stream(
        &self,
        context: WorkerEnvironmentContext,
        request: talos_types::FileUploadRequest,
        body: agent_protocol::managed_files::FileByteStream,
    ) -> AgentFuture<'_, AgentResult<talos_types::FileUploadResponse>> {
        Box::pin(async move {
            let (lease, environment) = self.authorized_environment(&context)?;
            self.host
                .invoke_environment(&lease, false, || {
                    environment.upload_file_stream(context, request, body)
                })
                .await
        })
    }

    fn read_file_content(
        &self,
        context: WorkerEnvironmentContext,
        request: talos_types::FileReadRequest,
        max_bytes: u64,
    ) -> AgentFuture<'_, AgentResult<agent_protocol::managed_files::FileContent>> {
        Box::pin(async move {
            let (lease, environment) = self.authorized_environment(&context)?;
            self.host
                .invoke_environment(&lease, false, || {
                    environment.read_file_content(context, request, max_bytes)
                })
                .await
        })
    }

    fn worktree(
        &self,
        context: WorkerEnvironmentContext,
        request: talos_types::WorktreeRequest,
    ) -> AgentFuture<'_, AgentResult<agent_protocol::WorktreeUpdateStream>> {
        Box::pin(async move {
            let (lease, environment) = self.authorized_environment(&context)?;
            let updates = environment.worktree(context, request).await?;
            Ok(leased_worktree_updates(lease, updates))
        })
    }
}

pub(super) fn leased_worktree_updates(
    lease: Lease,
    mut updates: agent_protocol::WorktreeUpdateStream,
) -> agent_protocol::WorktreeUpdateStream {
    let (sender, receiver) = tokio::sync::mpsc::channel(4);
    tokio::spawn(async move {
        loop {
            let update = tokio::select! {
                biased;
                _ = lease.ended() => {
                    let _ = sender.send(Err(unauthenticated())).await;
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
