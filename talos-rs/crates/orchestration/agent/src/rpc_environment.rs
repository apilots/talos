//! Authenticated environment ingress shares the Harness lease and connection lifecycle.
use super::*;
use std::path::PathBuf;

use talos_types::{ModelListResponse, ProjectStatus, WorkspaceInfoResponse};

use agent_protocol::{AgentFuture, AgentResult};

use agent_protocol::{environment_pb as wire, WorkerEnvironment, WorkerEnvironmentContext};
impl AgentHarnessRpcAdapter {
    #[must_use]
    pub fn with_environment(mut self, environment: Arc<dyn WorkerEnvironment>) -> Self {
        self.environment = Some(environment);
        self
    }
    fn environment_context(
        &self,
        auth: Option<pb::NodeAuth>,
        context: Option<pb::WorkerEnvironmentContext>,
    ) -> TalosResult<(Lease, WorkerEnvironmentContext, Arc<dyn WorkerEnvironment>)> {
        let lease = self.authorize(&node_pb::decode_auth(auth)?)?;
        let context = wire::decode_context(context)?;
        let environment = self.environment.clone().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Worker environment is unavailable",
            )
        })?;
        Ok((lease, context, environment))
    }
}
macro_rules! environment_rpc {
    ($method:ident, $request:ident, $response:ident, $result:ident, $variant:ident, $decode:expr, $encode:expr, $requires_reload:expr) => {
        fn $method<'life0, 'async_trait>(&'life0 self, request: Request<pb::$request>) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Response<pb::$response>, Status>> + Send + 'async_trait>>
        where 'life0: 'async_trait, Self: 'async_trait {
            Box::pin(async move {
            let request = request.into_inner();
            let result = async {
                let (lease, context, environment) = self.environment_context(request.auth, request.context)?;
                let params = ($decode)(request.params)?;
                let _configuration = if ($requires_reload)(&params) {
                    Some(self.session_gate.reserve_configuration()?)
                } else {
                    None
                };
                let operation = environment.$method(context, params);
                let value = tokio::select! { biased; _ = lease.ended() => return Err(unauthenticated()), value = operation => value? };
                ($encode)(value)
            }.await;
            Ok(Response::new(pb::$response { result: Some(match result {
                Ok(value) => pb::$result::Result::$variant(value.into()),
                Err(error) => {
                    talos_logging::report_error(&error);
                    pb::$result::Result::Failure(error_pb::encode_failure(&error).into())
                }
            }) }))
            })
        }
    };
}
macro_rules! expand_standard_environment_rpc {
    ($method:ident, $params_ty:ty, $resp_ty:ty, $request:ident, $response:ident, $result:ident, $variant:ident, $enc_params:expr, $dec_params:expr, $enc_result:expr, $dec_result:expr, $boxed:ident, ($reserve:expr)) => {
        environment_rpc!(
            $method,
            $request,
            $response,
            $result,
            $variant,
            $dec_params,
            $enc_result,
            $reserve
        );
    };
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
    (($payload:ident, $environment:ident, $context:ident, $lease:ident) $(($group:ident, $cmd:ident, $cmd_mod:ident, $reply:ident, $reply_mod:ident) [
        $(($method:ident, $params:ty, $result:ty, $command:ident, $response:ident, $enc:expr, $dec:expr, $er:expr, $dr:expr, $boxed:ident, $command_box:ident))*
    ])*) => {
        match $payload { $(pb::talos_request::Payload::$group(command) => {
            let reply = match command.command.ok_or_else(wire::invalid)? {
                $(pb::$cmd_mod::Command::$command(params) => {
                    let params = ($dec)(Some(submit_params!($command_box, params)))?;
                    let value = tokio::select! {
                        biased;
                        _ = $lease.ended() => return Err(unauthenticated()),
                        value = $environment.$method($context, params) => value?,
                    };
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
            let header = request.header.ok_or_else(wire::invalid)?;
            let (lease, context, environment) =
                self.environment_context(header.auth, header.environment)?;
            let payload = request.payload.ok_or_else(wire::invalid)?;
            agent_protocol::for_each_submit_rpc!(
                submit_dispatch,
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
}

#[tonic::async_trait]
impl pb::worker_environment_rpc_server::WorkerEnvironmentRpc for AgentHarnessRpcAdapter {
    agent_protocol::for_each_standard_environment_rpc!(expand_standard_environment_rpc);
    async fn get_workspace_info(
        &self,
        request: Request<pb::GetWorkspaceInfoRequest>,
    ) -> Result<Response<pb::GetWorkspaceInfoResponse>, Status> {
        let request = request.into_inner();
        let result = async {
            let (lease, context, environment) = self.environment_context(request.auth, request.context)?;
            request.params.ok_or_else(wire::invalid)?;
            let operation = environment.workspace_info(context);
            let value = tokio::select! { biased; _ = lease.ended() => return Err(unauthenticated()), value = operation => value? };
            wire::encode_workspace(value)
        }.await;
        Ok(Response::new(pb::GetWorkspaceInfoResponse {
            result: Some(match result {
                Ok(value) => pb::get_workspace_info_response::Result::Info(value),
                Err(error) => {
                    talos_logging::report_error(&error);
                    pb::get_workspace_info_response::Result::Failure(error_pb::encode_failure(
                        &error,
                    ))
                }
            }),
        }))
    }
    async fn list_worker_models(
        &self,
        request: Request<pb::ListWorkerModelsRequest>,
    ) -> Result<Response<pb::ListWorkerModelsResponse>, Status> {
        let request = request.into_inner();
        let result = async {
            let (lease, context, environment) = self.environment_context(request.auth, request.context)?;
            request.params.ok_or_else(wire::invalid)?;
            let operation = environment.list_models(context);
            let value = tokio::select! { biased; _ = lease.ended() => return Err(unauthenticated()), value = operation => value? };
            wire::encode_catalog(value)
        }.await;
        Ok(Response::new(pb::ListWorkerModelsResponse {
            result: Some(match result {
                Ok(value) => pb::list_worker_models_response::Result::Catalog(value),
                Err(error) => {
                    talos_logging::report_error(&error);
                    pb::list_worker_models_response::Result::Failure(error_pb::encode_failure(
                        &error,
                    ))
                }
            }),
        }))
    }
    async fn get_project_status(
        &self,
        request: Request<pb::GetProjectStatusRequest>,
    ) -> Result<Response<pb::GetProjectStatusResponse>, Status> {
        let request = request.into_inner();
        let result = async {
            let (lease, context, environment) = self.environment_context(request.auth, request.context)?;

            let operation = environment.project_status(context, wire::directory(request.params)?);
            let value = tokio::select! { biased; _ = lease.ended() => return Err(unauthenticated()), value = operation => value? };
            wire::encode_status(value)
        }.await;
        Ok(Response::new(pb::GetProjectStatusResponse {
            result: Some(match result {
                Ok(value) => pb::get_project_status_response::Result::Status(value),
                Err(error) => {
                    talos_logging::report_error(&error);
                    pb::get_project_status_response::Result::Failure(error_pb::encode_failure(
                        &error,
                    ))
                }
            }),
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
            .environment_context(request.auth, request.context)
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

    async fn git_checkout(
        &self,
        request: Request<pb::GitCheckoutRequest>,
    ) -> Result<Response<pb::GitCheckoutResponse>, Status> {
        use pb::git_checkout_response::Result as Outcome;
        let request = request.into_inner();
        let result = async {
            let (lease, context, environment) = self.environment_context(request.auth, request.context)?;
            let operation = environment.git_checkout(context, request.directory.into());
            let value = tokio::select! { biased; _ = lease.ended() => return Err(unauthenticated()), value = operation => value? };
            Ok(wire::encode_git_checkout_result(value))
        }.await;
        Ok(Response::new(pb::GitCheckoutResponse {
            result: Some(match result {
                Ok(value) => Outcome::CheckoutResult(value),
                Err(error) => {
                    talos_logging::report_error(&error);
                    Outcome::Failure(error_pb::encode_failure(&error))
                }
            }),
        }))
    }

    async fn validate_project_directory(
        &self,
        request: Request<pb::ValidateProjectDirectoryRequest>,
    ) -> Result<Response<pb::ValidateProjectDirectoryResponse>, Status> {
        let request = request.into_inner();
        let result = async {
            let (lease, context, environment) = self.environment_context(request.auth, request.context)?;

            let operation = environment.validate_project_directory(context, wire::directory(request.params)?);
            let value = tokio::select! { biased; _ = lease.ended() => return Err(unauthenticated()), value = operation => value? };
            wire::encode_validated(value)
        }.await;
        Ok(Response::new(pb::ValidateProjectDirectoryResponse {
            result: Some(match result {
                Ok(value) => pb::validate_project_directory_response::Result::Directory(value),
                Err(error) => {
                    talos_logging::report_error(&error);
                    pb::validate_project_directory_response::Result::Failure(
                        error_pb::encode_failure(&error),
                    )
                }
            }),
        }))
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
macro_rules! local_environment {
    ($method:ident, ($($param:ident: $ty:ty)?), $result:ty, $reserve:expr) => {
        fn $method(&self, context: WorkerEnvironmentContext, $($param: $ty)?) -> AgentFuture<'_, AgentResult<$result>> {
            Box::pin(async move {
                let lease = self.adapter.authorize(&self.auth)?;
                if context.user_id.trim().is_empty() || context.workspace_id.as_ref().is_some_and(|id| id.trim().is_empty()) { return Err(invalid_request()); }
                let _configuration = if $reserve { Some(self.adapter.session_gate.reserve_configuration()?) } else { None };
                let environment = self.adapter.environment.as_ref().ok_or_else(|| TalosError::new(ErrorCode::ServiceUnavailable, "Worker environment is unavailable"))?;
                tokio::select! { biased; _ = lease.ended() => Err(unauthenticated()), result = environment.$method(context, $($param)?) => result }
            })
        }
    };
}
macro_rules! expand_local_standard_environment {
    ($method:ident, $params_ty:ty, $resp_ty:ty, $request:ident, $response:ident, $result:ident, $variant:ident, $enc_params:expr, $dec_params:expr, $enc_result:expr, $dec_result:expr, $boxed:ident, ($reserve:expr)) => {
        local_environment!($method, (params: $params_ty), $resp_ty, ($reserve)(&params));
    };
}
macro_rules! expand_local_submit_environment {
    (() $(($group:ident, $cmd:ident, $cmd_mod:ident, $reply:ident, $reply_mod:ident) [
        $(($method:ident, $params:ty, $result:ty, $command:ident, $response:ident, $enc:expr, $dec:expr, $er:expr, $dr:expr, $boxed:ident, $command_box:ident))*
    ])*) => {
        $($(local_environment!($method, (params: $params), $result, false);)*)*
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

    agent_protocol::for_each_standard_environment_rpc!(expand_local_standard_environment);
    agent_protocol::for_each_submit_rpc!(expand_local_submit_environment);
    local_environment!(workspace_info, (), WorkspaceInfoResponse, false);
    local_environment!(list_models, (), ModelListResponse, false);
    fn worktree(
        &self,
        context: WorkerEnvironmentContext,
        request: talos_types::WorktreeRequest,
    ) -> AgentFuture<'_, AgentResult<agent_protocol::WorktreeUpdateStream>> {
        Box::pin(async move {
            let (lease, context, environment) = self.adapter.environment_context(
                Some(node_pb::encode_auth(self.auth.clone())),
                Some(context),
            )?;
            let updates = environment.worktree(context, request).await?;
            Ok(leased_worktree_updates(lease, updates))
        })
    }
    local_environment!(git_checkout, (directory: PathBuf), talos_types::GitCheckoutResponse, false);
    local_environment!(project_status, (directory: PathBuf), ProjectStatus, false);
    local_environment!(validate_project_directory, (directory: PathBuf), PathBuf, false);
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
