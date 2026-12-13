//! Typed outbound dispatch delegates to the same direct RPC handlers.
use super::*;
use pb::agent_harness_rpc_server::AgentHarnessRpc;
use pb::talos_server_service_server::TalosServerService;
use pb::worker_rpc_call::Request as Call;
use pb::worker_rpc_result::Response as Reply;

impl AgentHarnessRpcAdapter {
    /// Authorize connection control frames against the adapter's current node lease.
    pub fn validate_connection_auth(&self, auth: &NodeAuth) -> TalosResult<()> {
        self.execution.authorize_transport(auth).map(|_| ())
    }

    /// Project the existing Harness RPC through Connect without another business model.
    /// The carrier owns framing, cancellation and bounds; this adapter validates every request.
    pub async fn dispatch_connect(
        &self,
        mut requests: RpcStream<Call>,
    ) -> Result<RpcStream<Reply>, Status> {
        let first = requests
            .next()
            .await
            .transpose()?
            .ok_or_else(|| status_from_error(invalid_request()))?;
        macro_rules! stream {
            ($value:expr, $variant:ident, $method:ident, $reply:ident) => {{
                let first = tokio_stream::once(Ok(*$value));
                let rest = requests.map(|frame| match frame? {
                    Call::$variant(value) => Ok(*value),
                    _ => Err(status_from_error(invalid_request())),
                });
                let response = self
                    .$method(Box::pin(first.chain(rest)))
                    .await?
                    .into_inner();
                return Ok(Box::pin(
                    response.map(|frame| frame.map(|reply| Reply::$reply(Box::new(reply)))),
                ));
            }};
        }
        macro_rules! unary {
            ($value:expr, $method:ident, $reply:ident) => {{
                if requests.next().await.transpose()?.is_some() {
                    return Err(status_from_error(invalid_request()));
                }
                let value = self.$method(Request::new(*$value)).await?.into_inner();
                Ok(
                    Box::pin(tokio_stream::once(Ok(Reply::$reply(Box::new(value)))))
                        as RpcStream<Reply>,
                )
            }};
        }
        macro_rules! dispatch {
            (
                unary: [$(($u_call:ident, $u_method:ident, $u_reply:ident)),* $(,)?],
                bidi: [$(($b_call:ident, $b_method:ident, $b_reply:ident)),* $(,)?],
                server_stream: [$(($s_call:ident, $s_method:ident, $s_reply:ident)),* $(,)?]
            ) => {
                match first {
                    $(Call::$u_call(value) => unary!(value, $u_method, $u_reply),)*
                    $(Call::$b_call(value) => stream!(value, $b_call, $b_method, $b_reply),)*
                    $(Call::$s_call(value) => {
                        if requests.next().await.transpose()?.is_some() {
                            return Err(status_from_error(invalid_request()));
                        }
                        let updates = self
                            .$s_method(Request::new(*value))
                            .await?
                            .into_inner();
                        Ok(Box::pin(
                            updates.map(|update| {
                                update.map(|update| Reply::$s_reply(Box::new(update)))
                            }),
                        ) as RpcStream<Reply>)
                    })*
                }
            };
        }
        agent_protocol::for_each_worker_connect_rpc!(dispatch)
    }

    /// A reconnect cannot admit work before old committed executions finish cleanup.
    /// Unconfirmed cleanup is retained for this runtime's lifetime and requires host recovery.
    pub async fn drain_disconnected(&self) -> TalosResult<()> {
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if let Some(error) = self
                    .execution
                    .cleanup_failure
                    .lock()
                    .expect("Agent cleanup lock poisoned")
                    .clone()
                {
                    return Err(error);
                }
                if self
                    .execution
                    .active
                    .lock()
                    .expect("Agent active lock poisoned")
                    .values()
                    .all(|owner| *owner == AuthorizationOwner::Host)
                {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .map_err(|error| {
            TalosError::from_source(
                ErrorCode::RunCleanupUnconfirmed,
                "Disconnected Agent cleanup could not be confirmed",
                error,
            )
        })?
    }
}
