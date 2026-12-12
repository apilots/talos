//! Authenticated environment ingress shares the Harness lease and connection lifecycle.
use super::*;
use agent_protocol::{
    environment_pb as wire, AgentFuture, AgentResult, WorkerEnvironment, WorkerEnvironmentContext,
};

impl AgentHarnessRpcAdapter {
    #[must_use]
    pub fn with_environment(mut self, environment: Arc<dyn WorkerEnvironment>) -> Self {
        self.environment = Some(environment);
        self
    }
    fn environment_context(
        &self,
        header: Option<pb::RequestHeader>,
    ) -> TalosResult<(Lease, WorkerEnvironmentContext, Arc<dyn WorkerEnvironment>)> {
        let header = header.ok_or_else(wire::invalid)?;
        let lease = self.authorize(&node_pb::decode_auth(header.auth)?)?;
        let context = wire::decode_context(header.environment)?;
        let environment = self.environment.clone().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Worker environment is unavailable",
            )
        })?;
        Ok((lease, context, environment))
    }
}

// Keep the configuration reservation alive through the operation on both transports.
macro_rules! invoke_environment {
    ($adapter:expr, $lease:ident, $reserve:expr, $operation:expr) => {{
        let _configuration = if $reserve {
            Some($adapter.session_gate.reserve_configuration()?)
        } else {
            None
        };
        tokio::select! {
            biased;
            _ = $lease.ended() => Err(unauthenticated()),
            result = $operation => result,
        }
    }};
}

macro_rules! submit_params {
    (boxed, $params:ident) => {
        *$params
    };
    (unboxed, $params:ident) => {
        $params
    };
}
macro_rules! submit_dispatch {
    (@call $env:ident, $method:ident, $context:ident, $arg:ident, $ty:ty) => {
        $env.$method($context, $arg)
    };
    (@call $env:ident, $method:ident, $context:ident, $arg:ident,) => {
        $env.$method($context)
    };
    (($adapter:ident, $payload:ident, $environment:ident, $context:ident, $lease:ident)
        $(($group:ident, $cmd:ident, $cmd_mod:ident, $reply:ident, $reply_mod:ident) [
            $(($method:ident, $($params:ty)?, $result:ty, $command:ident, $response:ident,
               $enc:expr, $dec:expr, $er:expr, $dr:expr, $boxed:ident, $command_box:ident, ($reserve:expr)))*
        ])*
    ) => {
        match $payload { $(pb::talos_request::Payload::$group(command) => {
            let reply = match command.command.ok_or_else(wire::invalid)? {
                $(pb::$cmd_mod::Command::$command(params) => {
                    let params = ($dec)(Some(submit_params!($command_box, params)))?;
                    let value = invoke_environment!(
                        $adapter,
                        $lease,
                        ($reserve)(&params),
                        submit_dispatch!(@call $environment, $method, $context, params, $($params)?)
                    )?;
                    pb::$reply_mod::Reply::$response(($er)(value)?.into())
                })*
            };
            Ok(pb::talos_response::Result::$group(Box::new(pb::$reply { reply: Some(reply) })))
        })* }
    };
}

#[tonic::async_trait]
impl pb::talos_server_service_server::TalosServerService for AgentHarnessRpcAdapter {
    async fn submit_request(
        &self,
        request: Request<pb::TalosRequest>,
    ) -> Result<Response<pb::TalosResponse>, Status> {
        let request = request.into_inner();
        let result: TalosResult<pb::talos_response::Result> = async {
            let (lease, context, environment) = self.environment_context(request.header)?;
            let payload = request.payload.ok_or_else(wire::invalid)?;
            agent_protocol::for_each_submit_rpc!(
                submit_dispatch,
                self,
                payload,
                environment,
                context,
                lease
            )
        }
        .await;
        let result = match result {
            Ok(value) => value,
            Err(error) => {
                talos_logging::report_error(&error);
                pb::talos_response::Result::Failure(Box::new(error_pb::encode_failure(&error)))
            }
        };
        Ok(Response::new(pb::TalosResponse {
            header: Some(pb::ResponseHeader {}),
            result: Some(result),
        }))
    }

    type WorktreeOperationStream = RpcStream<pb::WorktreeOperationResponse>;

    async fn worktree_operation(
        &self,
        request: Request<pb::WorktreeOperationRequest>,
    ) -> Result<Response<Self::WorktreeOperationStream>, Status> {
        use agent_protocol::environment_worktree_operation_pb as worktree_wire;
        let request = request.into_inner();
        let (lease, context, environment) = self
            .environment_context(request.header)
            .map_err(status_from_error)?;
        let params = worktree_wire::decode_worktree_request(
            request
                .params
                .ok_or_else(|| status_from_error(wire::invalid()))?,
        )
        .map_err(status_from_error)?;
        let updates = environment
            .worktree(context, params)
            .await
            .map_err(status_from_error)?;
        let output = leased_worktree_updates(lease, updates).map(|update| {
            let update = update.and_then(worktree_wire::encode_worktree_update);
            Ok(pb::WorktreeOperationResponse {
                update: Some(match update {
                    Ok(update) => update,
                    Err(error) => {
                        talos_logging::report_error(&error);
                        pb::worktree_operation_response::Update::Failure(error_pb::encode_failure(
                            &error,
                        ))
                    }
                }),
            })
        });
        Ok(Response::new(Box::pin(output)))
    }
}

// Local callers use the existing environment owner and the same configuration
// reservation as RPC. Nothing below encodes requests or starts a listener.
struct LocalEnvironment {
    adapter: AgentHarnessRpcAdapter,
    auth: NodeAuth,
}
impl AgentHarnessRpcAdapter {
    pub fn local_environment(&self, auth: NodeAuth) -> TalosResult<Arc<dyn WorkerEnvironment>> {
        if self.authorize(&auth)?.owner != AuthorizationOwner::Host {
            return Err(unauthenticated());
        }
        Ok(Arc::new(LocalEnvironment {
            adapter: self.clone(),
            auth,
        }))
    }
}
impl LocalEnvironment {
    fn authorized_environment(
        &self,
        context: &WorkerEnvironmentContext,
    ) -> TalosResult<(Lease, &dyn WorkerEnvironment)> {
        let lease = self.adapter.authorize(&self.auth)?;
        wire::validate_context(context).map_err(|_| invalid_request())?;
        let environment = self.adapter.environment.as_deref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Worker environment is unavailable",
            )
        })?;
        Ok((lease, environment))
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
                invoke_environment!(self.adapter, lease, ($reserve)(&($($param)?)), environment.$method(context $(, $param)?))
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
    fn read_session_events(
        &self,
        params: agent_protocol::AgentSessionEventsParams,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::AgentSessionEventsResult>> {
        Box::pin(async move {
            let lease = self.adapter.authorize(&self.auth)?;
            let environment = self.adapter.environment.as_ref().ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Worker environment is unavailable.",
                )
            })?;
            tokio::select! { biased; _ = lease.ended() => Err(unauthenticated()), result = environment.read_session_events(params) => result }
        })
    }
    fn read_execution_payload(
        &self,
        params: agent_protocol::AgentExecutionPayloadParams,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::AgentExecutionPayloadResult>> {
        Box::pin(async move {
            let lease = self.adapter.authorize(&self.auth)?;
            let environment = self.adapter.environment.as_ref().ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Worker environment is unavailable.",
                )
            })?;
            tokio::select! { biased; _ = lease.ended() => Err(unauthenticated()), result = environment.read_execution_payload(params) => result }
        })
    }
    fn read_session_execution_state(
        &self,
        session: agent_protocol::AgentSessionContext,
    ) -> AgentFuture<'_, TalosResult<Option<agent_protocol::SessionExecutionState>>> {
        Box::pin(async move {
            let lease = self.adapter.authorize(&self.auth)?;
            tokio::select! { biased; _ = lease.ended() => Err(unauthenticated()), result = self.adapter.durable_state(&session) => result.map(Some) }
        })
    }

    agent_protocol::for_each_submit_rpc!(expand_local_submit_environment);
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

fn leased_worktree_updates(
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
    Box::pin(tokio_stream::wrappers::ReceiverStream::new(receiver))
}
