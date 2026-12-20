//! Worker-local Session communication capability consumed by the built-in `session` Tool.
use std::{future::Future, pin::Pin};
use talos_error::TalosResult;
use talos_types::{
    SessionToolListRequest, SessionToolListResult, SessionToolReadRequest, SessionToolReadResult,
    SessionToolSendRequest, SessionToolSendResult,
};

pub type SessionListFuture<'a> =
    Pin<Box<dyn Future<Output = TalosResult<SessionToolListResult>> + Send + 'a>>;

pub type SessionReadFuture<'a> =
    Pin<Box<dyn Future<Output = TalosResult<SessionToolReadResult>> + Send + 'a>>;

pub type SessionSendFuture<'a> =
    Pin<Box<dyn Future<Output = TalosResult<SessionToolSendResult>> + Send + 'a>>;

pub trait SessionControl: Send + Sync {
    fn send<'a>(&'a self, _request: SessionToolSendRequest) -> SessionSendFuture<'a> {
        Box::pin(async {
            Err(talos_error::TalosError::new(
                talos_error::ErrorCode::PermissionDenied,
                "Session sending is unavailable on this Worker.",
            ))
        })
    }
    fn list<'a>(&'a self, request: SessionToolListRequest) -> SessionListFuture<'a>;
    fn read<'a>(&'a self, request: SessionToolReadRequest) -> SessionReadFuture<'a>;
}
