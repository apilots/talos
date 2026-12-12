//! Concrete network clients behind the shared Agent contracts.

mod management;
mod node;
mod remote;
mod resources;
mod tls;

pub use node::AgentNodeClient;
pub use remote::RemoteAgentClient;
pub use resources::AgentSessionDataClient;
pub use tls::AgentTlsTrust;

mod connection;
pub mod connection_writer;
mod harness_transport;
pub mod response_window;
pub mod transport_stream;
pub mod worker_connection;
pub use connection::AgentExecutionConnection;

/// Preserve structured business failures; classify bare proxy/HTTP2 errors at transport ingress.
pub fn decode_rpc_status(status: tonic::Status) -> talos_error::TalosError {
    if status.details().is_empty()
        && matches!(
            status.code(),
            tonic::Code::Unknown | tonic::Code::Internal | tonic::Code::Unavailable
        )
    {
        talos_error::TalosError::from_source(
            talos_error::ErrorCode::ServiceUnavailable,
            "Agent RPC transport is unavailable",
            status,
        )
    } else {
        agent_protocol::error_pb::decode_status(status)
    }
}

mod environment;
pub use environment::AgentEnvironmentClient;
mod desktop;
pub use desktop::DesktopReservation;
