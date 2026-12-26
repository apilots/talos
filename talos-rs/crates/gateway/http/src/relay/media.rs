use std::{sync::Arc, time::Duration};
use talos_error::{ErrorCode, TalosError, TalosResult};

pub struct RelayHostMediaChannel {
    pub tx: tokio::sync::mpsc::Sender<Vec<u8>>,
    pub rx: tokio::sync::mpsc::Receiver<TalosResult<axum::body::Bytes>>,
    pub cancel: tokio_util::sync::CancellationToken,
    ready: Option<tokio::sync::oneshot::Sender<()>>,
}

impl RelayHostMediaChannel {
    pub(super) fn new(
        tx: tokio::sync::mpsc::Sender<Vec<u8>>,
        rx: tokio::sync::mpsc::Receiver<TalosResult<axum::body::Bytes>>,
        cancel: tokio_util::sync::CancellationToken,
        ready: tokio::sync::oneshot::Sender<()>,
    ) -> Self {
        Self {
            tx,
            rx,
            cancel,
            ready: Some(ready),
        }
    }

    /// Signal that ticket & admission checks succeeded and the host is ready to stream media.
    pub fn accept(&mut self) {
        if let Some(ready) = self.ready.take() {
            let _ = ready.send(());
        }
    }
}

pub type RelayMediaHandler = Arc<
    dyn Fn(
            talos_app_protocol::relay::RelayMediaOpen,
            RelayHostMediaChannel,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = TalosResult<()>> + Send>>
        + Send
        + Sync,
>;

/// Accept Relay media only after the local Gateway admits the delegated viewer.
pub fn desktop_media_handler(gateway: Arc<talos_gateway::Gateway>) -> RelayMediaHandler {
    Arc::new(move |open, mut channel| {
        let gateway = gateway.clone();
        Box::pin(async move {
            if open.kind != talos_app_protocol::relay::RelayMediaKind::Desktop {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Unsupported relay media kind.",
                ));
            }
            let identity = open.identity.0;
            if identity.auth_disabled
                || identity.access_token.is_some()
                || identity.user_id.trim().is_empty()
            {
                return Err(TalosError::new(
                    ErrorCode::PermissionDenied,
                    "Desktop media identity is invalid.",
                ));
            }
            let actor = talos_auth::Actor::regular(identity.user_id)
                .with_username(identity.username)
                .with_role(identity.role)
                .with_user_type(identity.user_type)
                .with_request_origin(talos_auth::RequestOrigin::RelayDelegated);
            let mut transport = gateway
                .consume_desktop_ticket(&actor, open.ticket, Some(open.media_stream_id.as_str()))
                .await?;
            // Ticket and live desktop admission succeeded; notify Connections that streaming is ready.
            channel.accept();
            let result = async {
                loop {
                    tokio::select! {
                        biased;
                        _ = transport.stopped.cancelled() => break,
                        _ = channel.cancel.cancelled() => break,
                        incoming = channel.rx.recv() => {
                            let Some(incoming) = incoming else { break; };
                            let bytes = incoming?.to_vec();
                            if bytes.is_empty() || bytes.len() > 64 * 1024 {
                                return Err(TalosError::new(
                                    ErrorCode::PermissionDenied,
                                    "Desktop media frame size is invalid.",
                                ));
                            }
                            tokio::time::timeout(
                                Duration::from_secs(2),
                                transport.outgoing.send(bytes),
                            )
                            .await
                            .map_err(|error| {
                                TalosError::from_source(
                                    ErrorCode::Timeout,
                                    "Desktop viewer input exceeded bounded queue.",
                                    error,
                                )
                            })?
                            .map_err(|_| {
                                TalosError::new(
                                    ErrorCode::ServiceUnavailable,
                                    "Desktop media stream closed.",
                                )
                            })?;
                        }
                        outgoing = transport.incoming.recv() => {
                            let Some(outgoing) = outgoing else { break; };
                            let bytes = outgoing?;
                            if bytes.is_empty() || bytes.len() > 64 * 1024 {
                                return Err(TalosError::new(
                                    ErrorCode::InvalidRequest,
                                    "Desktop host frame size is invalid.",
                                ));
                            }
                            tokio::time::timeout(
                                Duration::from_secs(2),
                                channel.tx.send(bytes),
                            )
                            .await
                            .map_err(|error| {
                                TalosError::from_source(
                                    ErrorCode::Timeout,
                                    "Desktop relay consumer exceeded bounded queue.",
                                    error,
                                )
                            })?
                            .map_err(|_| {
                                TalosError::new(
                                    ErrorCode::ServiceUnavailable,
                                    "Desktop relay transport closed.",
                                )
                            })?;
                        }
                    }
                }
                Ok::<_, TalosError>(())
            }
            .await;
            transport.stopped.cancel();
            result
        })
    })
}
