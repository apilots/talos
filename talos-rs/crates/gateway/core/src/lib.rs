mod automation;
mod computers;
mod file;
mod fs;
mod gateway_service;
mod profile;
mod project;

mod session;
mod turn;
mod user_auth;

use std::sync::Arc;
use talos_error::TalosResult;
use talos_service::TalosService;

pub struct ServiceGateway {
    pub(crate) service: Arc<TalosService>,
}

impl ServiceGateway {
    pub fn new(service: Arc<TalosService>) -> Self {
        Self { service }
    }

    pub async fn start(&self) -> TalosResult<()> {
        tracing::info!("Starting gateway...");
        Ok(())
    }
}

pub(crate) fn require_non_empty(value: &str, field: &str) -> TalosResult<()> {
    if value.trim().is_empty() {
        return Err(talos_error::TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            format!("{field} is required"),
        ));
    }
    Ok(())
}
