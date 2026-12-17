//! Worker-local Session discovery and read capability consumed by the built-in `session` Tool.
use std::{future::Future, pin::Pin};
use talos_error::TalosResult;
use talos_types::{
    SessionToolListRequest, SessionToolListResult, SessionToolReadRequest, SessionToolReadResult,
};

pub type SessionListFuture<'a> =
    Pin<Box<dyn Future<Output = TalosResult<SessionToolListResult>> + Send + 'a>>;

pub type SessionReadFuture<'a> =
    Pin<Box<dyn Future<Output = TalosResult<SessionToolReadResult>> + Send + 'a>>;

pub trait SessionControl: Send + Sync {
    fn list<'a>(&'a self, request: SessionToolListRequest) -> SessionListFuture<'a>;
    fn read<'a>(&'a self, request: SessionToolReadRequest) -> SessionReadFuture<'a>;
}
