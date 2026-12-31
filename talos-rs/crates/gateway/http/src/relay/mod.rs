//! Adapt delegated Relay streams to the same router and media authorization as local requests.
mod flight;
mod media;
mod request;
mod state;

pub use media::{desktop_media_handler, RelayHostMediaChannel, RelayMediaHandler};
pub use state::{Connection, Receivers};

use talos_error::{ErrorCode, TalosError};

fn invalid(message: &'static str) -> TalosError {
    TalosError::new(ErrorCode::InvalidRequest, message)
}

#[cfg(test)]
mod tests;
