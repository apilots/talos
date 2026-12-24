//! Bounded desktop media channels shared by clients and execution host integrations.
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{BrowserInputMode, DesktopStreamBinding};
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

pub fn validate_binding(value: &DesktopStreamBinding) -> TalosResult<()> {
    let invalid = || {
        TalosError::new(
            ErrorCode::InvalidRequest,
            "Desktop environment payload is invalid",
        )
    };
    for id in [&value.stream_id, &value.viewer_id, &value.generation] {
        if uuid::Uuid::parse_str(id).is_err() {
            return Err(invalid());
        }
    }
    if value.target_id != "managed" {
        return Err(invalid());
    }
    match value.input_mode {
        BrowserInputMode::ReadOnly
            if value.controller_id.is_none() && value.input_epoch.is_none() =>
        {
            Ok(())
        }
        BrowserInputMode::Control
            if value
                .controller_id
                .as_ref()
                .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
                && value
                    .input_epoch
                    .is_some_and(|epoch| epoch <= 9_007_199_254_740_991) =>
        {
            Ok(())
        }
        _ => Err(invalid()),
    }
}
