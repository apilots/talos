use std::sync::Arc;

use async_trait::async_trait;
use talos_app_protocol::requests::{ActorCredential, ActorCredentials};
use talos_auth::Actor;
use talos_auth::{AuthService, CloudSessionCache, RequestIdentity};
use talos_gateway::Gateway;

use crate::application::ApplicationResult;

#[async_trait]
pub trait ActorCredentialValidator: Send + Sync {
    fn validate_local(&self, credentials: &ActorCredentials) -> ApplicationResult<Actor>;

    async fn validate(&self, credentials: &ActorCredentials) -> ApplicationResult<Actor>;
}

#[derive(Clone)]
pub struct AuthServiceCredentialValidator {
    auth_service: Arc<dyn AuthService>,
    gateway: Arc<Gateway>,
}

impl AuthServiceCredentialValidator {
    pub fn new(auth_service: Arc<dyn AuthService>, gateway: Arc<Gateway>) -> Self {
        Self {
            auth_service,
            gateway,
        }
    }

    fn verified_token_actor(
        &self,
        token: &str,
        identity: &RequestIdentity,
    ) -> ApplicationResult<Actor> {
        self.gateway
            .record_verified_access_token_use(token, CloudSessionCache::now_ms())
            .map_err(|error| {
                talos_logging::report_error(&error);
                error.to_api_error()
            })?;
        Ok(actor_from_identity(identity))
    }

    pub fn with_cloud_session_cache(self, cache: CloudSessionCache) -> Self {
        self.gateway
            .set_cloud_session_cache(cache)
            .expect("cloud session cache should configure");
        self
    }

    pub fn with_cloud_session_touch_interval_ms(self, interval_ms: i64) -> Self {
        self.gateway
            .set_cloud_session_touch_interval_ms(interval_ms)
            .expect("cloud session touch interval should configure");
        self
    }
}

#[async_trait]
impl ActorCredentialValidator for AuthServiceCredentialValidator {
    fn validate_local(&self, credentials: &ActorCredentials) -> ApplicationResult<Actor> {
        let ActorCredential::ExistingSessionToken { token } = &credentials.credential;
        let identity = self
            .auth_service
            .local_identity(token)
            .map_err(|error| error.to_api_error())?;
        self.verified_token_actor(token, &identity)
    }

    async fn validate(&self, credentials: &ActorCredentials) -> ApplicationResult<Actor> {
        match &credentials.credential {
            ActorCredential::ExistingSessionToken { token } => {
                let identity = match self.auth_service.verify_access_token(token).await {
                    Ok(identity) => identity,
                    Err(error) => {
                        if matches!(
                            error.error_code(),
                            talos_error::ErrorCode::Unauthenticated
                                | talos_error::ErrorCode::PermissionDenied
                        ) {
                            if let Err(cleanup_error) = self
                                .gateway
                                .clear_rejected_access_token(token, CloudSessionCache::now_ms())
                            {
                                talos_logging::report_error(&cleanup_error);
                            }
                        }
                        talos_logging::report_error(&error);
                        return Err(error.to_api_error());
                    }
                };
                self.verified_token_actor(token, &identity)
            }
        }
    }
}

fn actor_from_identity(identity: &RequestIdentity) -> Actor {
    let actor = Actor::regular(identity.user_id.clone())
        .with_username(identity.username.clone())
        .with_role(identity.role)
        .with_user_type(identity.user_type)
        .with_auth_disabled(identity.auth_disabled);
    match identity.access_token.clone() {
        Some(token) => actor.with_access_token(token),
        None => actor,
    }
}

#[cfg(test)]
#[path = "auth_tests.rs"]
mod tests;
