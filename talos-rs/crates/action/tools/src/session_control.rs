//! Worker-local Session discovery capability consumed by the built-in `session` Tool.
use std::{future::Future, pin::Pin};
use talos_error::TalosResult;
use talos_types::{SessionToolListRequest, SessionToolListResult};

pub type SessionListFuture<'a> =
    Pin<Box<dyn Future<Output = TalosResult<SessionToolListResult>> + Send + 'a>>;

pub trait SessionControl: Send + Sync {
    fn list<'a>(&'a self, request: SessionToolListRequest) -> SessionListFuture<'a>;
}
