//! Bounded desktop media channels shared by clients and Worker integrations.
use talos_error::TalosResult;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub struct DesktopTransport {
    pub incoming: mpsc::Receiver<TalosResult<Vec<u8>>>,
    pub outgoing: mpsc::Sender<Vec<u8>>,
    pub stopped: CancellationToken,
}

impl Drop for DesktopTransport {
    fn drop(&mut self) {
        self.stopped.cancel();
    }
}
