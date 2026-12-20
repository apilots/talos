//! Authenticated environment ingress shares the Harness lease and connection lifecycle.
use super::*;
use crate::ingress::execution::environment::leased_worktree_updates;
use agent_protocol::{environment_pb as wire, WorkerEnvironment, WorkerEnvironmentContext};

impl AgentHarnessRpcAdapter {
    fn environment_context(
        &self,
        header: Option<pb::RequestHeader>,
    ) -> TalosResult<(Lease, WorkerEnvironmentContext, Arc<dyn WorkerEnvironment>)> {
        let header = header.ok_or_else(wire::invalid)?;
        let lease = self
            .execution
            .authorize(&node_pb::decode_auth(header.auth)?)?;
        let context = wire::decode_context(header.environment)?;
        let environment = self.execution.environment()?.clone();
        Ok((lease, context, environment))
    }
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
                    let value = $adapter.invoke_environment(
                        &$lease, ($reserve)(&params),
                        || submit_dispatch!(@call $environment, $method, $context, params, $($params)?)
                    ).await?;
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
            if let Some(owner) = lease.account() {
                match &payload {
                    pb::talos_request::Payload::Files(_) if owner != context.user_id => {
                        return Err(TalosError::authorization_denied());
                    }
                    pb::talos_request::Payload::Environment(command) => {
                        if let Some(pb::environment_command::Command::ImportHandoff(batch)) =
                            command.command.as_ref()
                        {
                            validate_remote_handoff(owner, &context.user_id, batch)?;
                        }
                    }
                    _ => {}
                }
            }
            let execution = &self.execution;
            agent_protocol::for_each_submit_rpc!(
                submit_dispatch,
                execution,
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

fn validate_remote_handoff(
    owner: &str,
    actor: &str,
    batch: &agent_protocol::HandoffBatch,
) -> TalosResult<()> {
    if owner != actor {
        return Err(TalosError::authorization_denied());
    }
    let data: serde_json::Value =
        serde_json::from_str(&batch.payload).map_err(|_| wire::invalid())?;
    if !matches!(batch.kind.as_str(), "project" | "agent") && data["user"].as_str() != Some(owner) {
        return Err(TalosError::authorization_denied());
    }
    if matches!(batch.kind.as_str(), "session" | "tree") && data["remote"].as_i64() != Some(1) {
        return Err(TalosError::authorization_denied());
    }
    Ok(())
}

#[test]
fn remote_handoff_cannot_substitute_an_account_or_a_local_namespace() {
    let mut batch = agent_protocol::HandoffBatch {
        kind: "session".into(),
        payload: r#"{"user":"alice","remote":1}"#.into(),
        ..Default::default()
    };
    assert!(validate_remote_handoff("alice", "alice", &batch).is_ok());
    assert!(validate_remote_handoff("alice", "bob", &batch).is_err());
    assert!(validate_remote_handoff("bob", "bob", &batch).is_err());
    batch.payload = r#"{"user":"alice","remote":0}"#.into();
    assert!(validate_remote_handoff("alice", "alice", &batch).is_err());
}
