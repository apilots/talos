//! One ACP V1 turn over pipes whose process lifetime belongs to the caller.
use std::path::Path;

use agent_client_protocol::{ByteStreams, ConnectTo};
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{mpsc, watch};
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

use super::prompt::{Event, Prompt, UserEcho};
use super::{disconnected, schema, v1, ClientSetup, Handle, Routes, SessionWork};

/// Start a fresh session, cancel interactive requests and return only assistant text.
/// The caller owns isolation, timeout and process cleanup, including on cancellation.
pub async fn run_dedicated_turn(
    stdin: ChildStdin,
    stdout: ChildStdout,
    cwd: &Path,
    prompt: String,
    before_prompt: impl std::future::Future<Output = TalosResult<()>>,
) -> TalosResult<String> {
    let (ready, mut peers) = mpsc::channel(1);
    let routes = Routes::default();
    let client = v1::Client(ClientSetup {
        ready,
        routes: routes.clone(),
        v1_concurrent_prompt: false,
    });
    let streams = ByteStreams::new(stdin.compat_write(), stdout.compat());
    // Poll the driver inline so dropping the turn also drops both pipes.
    let turn = async {
        let handle = Handle {
            peer: peers.recv().await.ok_or_else(disconnected)?,
            routes,
            auth_update: watch::channel(None).0,
        };
        let mut native = handle.create(cwd, SessionWork::default(), None).await?;
        let mut request = Prompt::default();
        before_prompt.await?;
        request.submit(&native.session, vec![prompt.into()], UserEcho::Optional)?;
        let mut text = String::new();
        loop {
            match request.next(&mut native).await? {
                Event::Update(update) => {
                    let schema::SessionUpdate::AgentMessageChunk(chunk) = *update else {
                        continue;
                    };
                    if let schema::ContentBlock::Text(block) = chunk.content {
                        if text.len().saturating_add(block.text.len()) > 1024 * 1024 {
                            return Err(TalosError::new(
                                ErrorCode::ProviderUnavailable,
                                "ACP response exceeded the text limit.",
                            ));
                        }
                        text.push_str(&block.text);
                    }
                }
                Event::Interaction(interaction) => {
                    interaction.cancel().map_err(crate::sdk_error)?
                }
                Event::Completed(idle) => {
                    return match idle.stop_reason {
                        Some(schema::StopReason::EndTurn) => Ok(text),
                        Some(schema::StopReason::Cancelled) => Err(crate::cancelled()),
                        reason => Err(TalosError::new(
                            ErrorCode::ProviderUnavailable,
                            format!("ACP turn stopped before completion: {reason:?}"),
                        )),
                    }
                }
                Event::CancellationSent | Event::Acknowledged => {}
            }
        }
    };
    tokio::select! {
        result = turn => result,
        result = client.connect_to(streams) => {
            result.map_err(crate::sdk_error)?;
            Err(disconnected())
        }
    }
}
