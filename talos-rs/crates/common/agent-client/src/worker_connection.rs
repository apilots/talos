//! Shared network setup for the Worker's existing framed execution connection.
use agent_pb as pb;
use futures_util::StreamExt;
use std::time::Duration;
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;

use crate::AgentNodeClient;

pub const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

pub type ControlStream = std::pin::Pin<
    Box<dyn futures_util::Stream<Item = Result<pb::ControlToNodeFrame, tonic::Status>> + Send>,
>;

impl AgentNodeClient {
    /// Open the configured gRPC or WebSocket carrier without dispatching Worker calls.
    pub async fn open_execution_stream(
        &self,
        output: mpsc::Receiver<pb::NodeToControlFrame>,
        stop: CancellationToken,
    ) -> TalosResult<ControlStream> {
        let input: ControlStream = if self.uses_websocket() {
            self.websocket_execution_stream(output, stop.clone())
                .await?
        } else {
            Box::pin(
                tokio::time::timeout(
                    Duration::from_secs(10),
                    pb::agent_node_control_client::AgentNodeControlClient::new(
                        self.channel.clone(),
                    )
                    .connect(ReceiverStream::new(output)),
                )
                .await
                .map_err(|error| {
                    TalosError::from_source(ErrorCode::Timeout, "Agent Connect timed out", error)
                })?
                .map_err(crate::decode_rpc_status)?
                .into_inner(),
            )
        };
        Ok(input)
    }

    async fn websocket_execution_stream(
        &self,
        mut output: mpsc::Receiver<pb::NodeToControlFrame>,
        stop: CancellationToken,
    ) -> TalosResult<ControlStream> {
        use futures_util::SinkExt;
        use prost::Message;
        let (mut sink, input) = self.open_websocket("connect").await?.split();
        let writer_stop = stop.clone();
        tokio::spawn(async move {
            loop {
                let frame = tokio::select! {
                    _ = writer_stop.cancelled() => break,
                    frame = output.recv() => match frame { Some(frame) => frame, None => break },
                };
                if frame.encoded_len() > MAX_FRAME_BYTES {
                    break;
                }
                let send = sink.send(reqwest_websocket::Message::Binary(
                    frame.encode_to_vec().into(),
                ));
                if tokio::select! { _ = writer_stop.cancelled() => true, result = send => result.is_err() }
                {
                    break;
                }
            }
            writer_stop.cancel();
        });
        Ok(Box::pin(input.filter_map(move |message| async move {
            match message {
                Ok(reqwest_websocket::Message::Binary(bytes)) => {
                    Some(pb::ControlToNodeFrame::decode(bytes).map_err(|error| {
                        agent_protocol::error_pb::encode_status(&TalosError::internal_with_source(
                            "Agent WebSocket frame is malformed",
                            error,
                        ))
                    }))
                }
                Ok(reqwest_websocket::Message::Ping(_) | reqwest_websocket::Message::Pong(_)) => {
                    None
                }
                Ok(_) => Some(Err(agent_protocol::error_pb::encode_status(
                    &super::connection_writer::closed(),
                ))),
                Err(error) => Some(Err(agent_protocol::error_pb::encode_status(
                    &crate::node::websocket_error(error),
                ))),
            }
        })))
    }
}
