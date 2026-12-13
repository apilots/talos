//! Direct gRPC and reverse Connect share the same typed Harness messages.
use super::{
    connection::{AgentExecutionConnection, RequestMode},
    transport_stream::RpcStream,
};
use agent_pb as pb;
use futures_util::StreamExt;
use std::{sync::Arc, time::Duration};
use tonic::{transport::Channel, Request, Response, Status};

type Call = pb::worker_rpc_call::Request;
type Reply = pb::worker_rpc_result::Response;
#[derive(Clone)]
pub(crate) enum HarnessTransport {
    Direct(Channel),
    Outbound(Arc<AgentExecutionConnection>),
}

macro_rules! streaming {
    ($client_mod:ident, $client_ty:ident, $method:ident, $request:ident, $response:ident, $call:ident, $reply:ident, $timeout:expr, $mode:ident) => {
        pub(crate) async fn $method(
            &self,
            request: impl tonic::IntoStreamingRequest<Message = pb::$request>,
        ) -> Result<Response<RpcStream<pb::$response>>, Status> {
            match self {
                Self::Direct(channel) => {
                    let reply = pb::$client_mod::$client_ty::new(channel.clone())
                        .$method(request)
                        .await?;
                    Ok(Response::new(RpcStream::new(reply.into_inner())))
                }
                Self::Outbound(connection) => {
                    let requests = request
                        .into_streaming_request()
                        .into_inner()
                        .map(|request| Call::$call(Box::new(request)));
                    let stream = connection
                        .invoke(requests, $timeout, RequestMode::$mode)
                        .await?;
                    Ok(Response::new(stream.map(|reply| match reply {
                        Reply::$reply(reply) => Ok(*reply),
                        _ => Err(malformed_response()),
                    })))
                }
            }
        }
    };
}
macro_rules! server_stream {
    ($client_mod:ident, $client_ty:ident, $method:ident, $request:ident, $response:ident, $call:ident, $reply:ident, $timeout:expr, $mode:ident) => {
        pub(crate) async fn $method(
            &self,
            request: Request<pb::$request>,
        ) -> Result<Response<RpcStream<pb::$response>>, Status> {
            match self {
                Self::Direct(channel) => {
                    let reply = pb::$client_mod::$client_ty::new(channel.clone())
                        .$method(request)
                        .await?;
                    Ok(Response::new(RpcStream::new(reply.into_inner())))
                }
                Self::Outbound(connection) => {
                    let stream = connection
                        .invoke(
                            tokio_stream::once(Call::$call(Box::new(request.into_inner()))),
                            $timeout,
                            RequestMode::$mode,
                        )
                        .await?;
                    Ok(Response::new(stream.map(|reply| match reply {
                        Reply::$reply(reply) => Ok(*reply),
                        _ => Err(malformed_response()),
                    })))
                }
            }
        }
    };
}
macro_rules! direct_unary_timeout {
    (apply_timeout, $request:expr, $timeout:expr) => {
        $request.set_timeout(($timeout)($request.get_ref()));
    };
    (keep_timeout, $request:expr, $timeout:expr) => {};
}
macro_rules! unary {
    ($client_mod:ident, $client_ty:ident, $method:ident, $request:ident, $response:ident, $call:ident, $reply:ident, $timeout:expr, $mode:ident, $timeout_policy:ident) => {
        pub(crate) async fn $method(
            &self,
            #[allow(unused_mut)] mut request: Request<pb::$request>,
        ) -> Result<Response<pb::$response>, Status> {
            match self {
                Self::Direct(channel) => {
                    direct_unary_timeout!($timeout_policy, request, $timeout);
                    pb::$client_mod::$client_ty::new(channel.clone())
                        .$method(request)
                        .await
                }
                Self::Outbound(connection) => {
                    let request = request.into_inner();
                    let timeout: Duration = ($timeout)(&request);
                    let mut stream = connection
                        .invoke(
                            tokio_stream::once(Call::$call(Box::new(request))),
                            u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
                            RequestMode::$mode,
                        )
                        .await?;
                    let reply = stream.message().await?.ok_or_else(|| {
                        agent_protocol::error_pb::encode_status(&super::connection_writer::closed())
                    })?;
                    let Reply::$reply(reply) = reply else {
                        return Err(malformed_response());
                    };
                    if stream.message().await?.is_some() {
                        return Err(malformed_response());
                    }
                    Ok(Response::new(*reply))
                }
            }
        }
    };
}
macro_rules! expand_transport {
    (
        unary: [$(($u_mod:ident, $u_client:ident, $u_method:ident, $u_req:ident, $u_resp:ident, $u_call:ident, $u_reply:ident, ($u_timeout:expr), $u_mode:ident, $u_timeout_policy:ident)),* $(,)?],
        bidi: [$(($b_mod:ident, $b_client:ident, $b_method:ident, $b_req:ident, $b_resp:ident, $b_call:ident, $b_reply:ident, $b_timeout:expr, $b_mode:ident)),* $(,)?],
        server_stream: [$(($s_mod:ident, $s_client:ident, $s_method:ident, $s_req:ident, $s_resp:ident, $s_call:ident, $s_reply:ident, $s_timeout:expr, $s_mode:ident)),* $(,)?]
    ) => {
        impl HarnessTransport {
            $(unary!($u_mod, $u_client, $u_method, $u_req, $u_resp, $u_call, $u_reply, $u_timeout, $u_mode, $u_timeout_policy);)*
            $(streaming!($b_mod, $b_client, $b_method, $b_req, $b_resp, $b_call, $b_reply, $b_timeout, $b_mode);)*
            $(server_stream!($s_mod, $s_client, $s_method, $s_req, $s_resp, $s_call, $s_reply, $s_timeout, $s_mode);)*
        }
    };
}
agent_protocol::for_each_worker_transport_rpc!(expand_transport);

fn malformed_response() -> Status {
    agent_protocol::error_pb::encode_status(&talos_error::TalosError::internal(
        "Agent RPC response is malformed",
    ))
}
