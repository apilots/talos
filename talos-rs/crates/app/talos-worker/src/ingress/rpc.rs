//! Network projection of the existing in-process Harness contract.
use super::*;
use agent_pb as pb;
use agent_protocol::{error_pb, harness_pb, node_pb, Registration};
use std::pin::Pin;
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::StreamExt;
use tonic::{Request, Response, Status, Streaming};

#[path = "rpc_connect.rs"]
mod connect;
#[path = "rpc_environment.rs"]
mod environment;
#[path = "rpc_execution_state.rs"]
mod execution_state;
#[path = "rpc_history.rs"]
mod history;
#[path = "rpc_registration.rs"]
mod registration;
#[path = "rpc_service.rs"]
mod service;
#[path = "rpc_streams.rs"]
mod streams;

#[path = "rpc_dream.rs"]
mod dream;

type RpcStream<T> = Pin<Box<dyn tokio_stream::Stream<Item = Result<T, Status>> + Send>>;
type CommitFuture = Pin<Box<dyn Future<Output = TalosResult<()>> + Send>>;
/// Transport adapters bind immutable existing resource ports after reservation
/// and retain the returned guard until execution cleanup. The Harness SPI and
/// business Params do not carry network objects or coordinator policy.
pub type AgentInvocationResourceBinder = Arc<
    dyn Fn(
            &NodeAuth,
            &agent_protocol::AgentSessionContext,
            Option<&pb::CoordinatorCallContext>,
        ) -> ResourceGuardFuture
        + Send
        + Sync,
>;

impl Lease {
    // Backpressure must never prevent the lease from stopping execution.
    async fn send<T>(&self, sender: &mpsc::Sender<T>, frame: T) -> Result<(), ()> {
        tokio::select! {
            biased;
            _ = self.ended() => Err(()),
            result = sender.send(frame) => result.map_err(|_| ()),
        }
    }
}

#[derive(Clone)]
pub struct AgentHarnessRpcAdapter {
    execution: WorkerExecution,
    resource_binder: Option<AgentInvocationResourceBinder>,
    connection_end: CancellationToken,
}
impl AgentHarnessRpcAdapter {
    pub(crate) fn observe_automation_lease(
        &self,
        updates: tokio::sync::watch::Receiver<Option<crate::ingress::AgentNodeLeaseUpdate>>,
    ) {
        *self
            .execution
            .automation_lease
            .lock()
            .expect("lease observer") = Some(updates);
    }

    pub fn new(execution: WorkerExecution) -> Self {
        Self {
            execution,
            resource_binder: None,
            connection_end: CancellationToken::new(),
        }
    }
    #[cfg(test)]
    pub(crate) fn execution(&self) -> &WorkerExecution {
        &self.execution
    }
    pub(crate) fn on_connection(mut self, end: CancellationToken) -> Self {
        self.connection_end = end;
        self
    }
    pub fn clear_registration(&self) {
        self.execution.clear_registration();
    }

    /// Bind the Worker-owned ports after Harness reservation and before permit
    /// consumption. Errors reject the invocation; the guard survives cleanup.
    #[must_use]
    pub(crate) fn with_resource_binder(mut self, binder: AgentInvocationResourceBinder) -> Self {
        self.resource_binder = Some(binder);
        self
    }
    fn bind_resources(
        &self,
        auth: &NodeAuth,
        context: &agent_protocol::AgentSessionContext,
        caller: Option<&pb::CoordinatorCallContext>,
    ) -> ResourceGuardFuture {
        if let Some(binder) = &self.resource_binder {
            return binder(auth, context, caller);
        }
        Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) })
    }

    fn session_context(
        &self,
        auth: Option<pb::NodeAuth>,
        context: Option<pb::SessionContext>,
    ) -> TalosResult<(NodeAuth, agent_protocol::AgentSessionContext)> {
        let auth = node_pb::decode_auth(auth)?;
        let lease = self.execution.authorize(&auth)?;
        let session = harness_pb::decode_session_context(
            context,
            &self
                .execution
                .config
                .read()
                .expect("Worker config lock poisoned"),
        )?;
        self.execution
            .session_gate
            .check_owner(&session, lease.account())?;
        Ok((auth, session))
    }
}

fn input_failure(error: TalosError) -> pb::InputResponse {
    pb::InputResponse {
        result: Some(pb::input_response::Result::Failure(failure(&error))),
    }
}

fn empty_response(result: TalosResult<()>) -> pb::EmptyResponse {
    pb::EmptyResponse {
        result: Some(match result {
            Ok(()) => pb::empty_response::Result::Completed(pb::Empty {}),
            Err(error) => pb::empty_response::Result::Failure(failure(&error)),
        }),
    }
}

async fn read_commit<T>(
    mut inbound: RpcStream<T>,
    extract: fn(T) -> TalosResult<NodeAuth>,
    adapter: AgentHarnessRpcAdapter,
    original: Lease,
) -> TalosResult<()>
where
    T: prost::Message + Default + Send + 'static,
{
    tokio::select! {
        biased;
        _ = original.ended() => Err(unauthenticated()),
        result = async {
    let frame = tokio::time::timeout(Duration::from_secs(30), inbound.next())
        .await
        .map_err(|_| TalosError::new(ErrorCode::Timeout, "Agent admission commit timed out"))?
        .transpose().map_err(transport_error)?
        .ok_or_else(invalid_request)?;
    let auth = extract(frame)?;
    let current = adapter.execution.authorize(&auth)?;
    if !bool::from(current.token_hash.ct_eq(&original.token_hash))
        || original.revoked.is_cancelled()
    {
        return Err(unauthenticated());
    }
    let extra = tokio::time::timeout(Duration::from_secs(30), inbound.next())
        .await
        .map_err(|_| {
            TalosError::new(
                ErrorCode::Timeout,
                "Agent admission commit stream did not close",
            )
        })?
        .transpose().map_err(transport_error)?;
    if extra.is_some() {
        return Err(invalid_request());
    }
    Ok(())
        } => result,
    }
}

fn start_commit(frame: pb::StartRequest) -> TalosResult<NodeAuth> {
    let auth = node_pb::decode_auth(frame.auth)?;
    if !matches!(
        frame.params.and_then(|params| params.body),
        Some(pb::start_params::Body::Commit(_))
    ) {
        return Err(invalid_request());
    }
    Ok(auth)
}

fn compact_commit(frame: pb::CompactSessionRequest) -> TalosResult<NodeAuth> {
    let auth = node_pb::decode_auth(frame.auth)?;
    if !matches!(
        frame.params.and_then(|params| params.body),
        Some(pb::compact_session_params::Body::Commit(_))
    ) {
        return Err(invalid_request());
    }
    Ok(auth)
}

fn input_commit(frame: pb::SubmitInputRequest) -> TalosResult<NodeAuth> {
    let auth = node_pb::decode_auth(frame.auth)?;
    if !matches!(
        frame.params.and_then(|params| params.body),
        Some(pb::submit_input_params::Body::Commit(_))
    ) {
        return Err(invalid_request());
    }
    Ok(auth)
}

fn transport_error(error: Status) -> TalosError {
    TalosError::from_source(
        ErrorCode::ServiceUnavailable,
        "Agent RPC stream did not complete",
        error,
    )
}

fn run_failure(error: TalosError) -> pb::RunResponse {
    pb::RunResponse {
        result: Some(pb::run_response::Result::Failure(Box::new(failure(&error)))),
    }
}

fn failure(error: &TalosError) -> pb::Failure {
    talos_logging::report_error(error);
    error_pb::encode_failure(error)
}

fn status_from_error(error: TalosError) -> Status {
    talos_logging::report_error(&error);
    error_pb::encode_status(&error)
}

#[cfg(test)]
#[path = "rpc_backpressure_tests.rs"]
mod backpressure_tests;
