use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use talos_cloud_sdk::talos_cloud_types::{
    AuthResponseDto, CurrentUserDto, DeviceClientKindDto, DeviceLoginCancelRequestDto,
    DeviceLoginPollRequestDto, DeviceLoginPollResponseDto, DeviceLoginStartRequestDto,
    IntrospectionResponseDto, LogoutResponseDto, UserRoleDto, UserStatusDto, UserTypeDto,
};
use talos_cloud_sdk::{CloudSdkError, TalosCloudClient};
use talos_error::{TalosError, TalosResult};
use ts_rs::TS;

use crate::{
    AuthResponse, AuthService, CloudSessionCache, CloudSessionCacheEntry, CloudSessionCacheManager,
    RequestIdentity, UserDto, UserRole, UserService, UserType,
};

#[derive(Clone)]
pub struct CloudAuthService {
    client: TalosCloudClient,
    contexts: std::sync::Arc<crate::context::AuthContexts>,
}

impl CloudAuthService {
    pub fn new(api_base_url: impl Into<String>) -> Self {
        Self {
            client: TalosCloudClient::new(api_base_url),
            contexts: Default::default(),
        }
    }

    /// Select a shorter proof lifetime for hosted authentication.
    pub fn with_introspection_ttl(mut self, seconds: u64) -> Self {
        self.contexts = Arc::new(crate::context::AuthContexts::with_ttl(seconds));
        self
    }

    /// Partition credentials and retire idle proofs on multi-tenant relays.
    pub fn with_sharded_introspection_cache(mut self, seconds: u64) -> Self {
        self.contexts = Arc::new(crate::context::AuthContexts::sharded(seconds));
        self
    }

    fn with_token(&self, token: &str) -> TalosCloudClient {
        self.client.clone().with_access_token(token.to_owned())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
pub struct CloudLoginStartRequest {
    pub client_name: String,
    pub client_kind: CloudLoginClientKind,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CloudLoginClientKind {
    Web,
    Desktop,
    Tui,
    Cli,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudLoginPersistence {
    None,
    LocalCache,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
pub struct CloudLoginStartResponse {
    pub login_id: String,
    pub login_url: String,
    pub user_code: String,
    #[ts(type = "number")]
    pub expires_at_ms: i64,
    #[ts(type = "number")]
    pub interval_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
pub struct CloudLoginStatusRequest {
    pub login_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
pub struct CloudLoginCancelRequest {
    pub login_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CloudLoginStatusResponse {
    Pending {
        #[ts(type = "number")]
        interval_ms: u64,
    },
    Authenticated {
        user: UserDto,
        access_token: String,
        token_type: String,
    },
    Denied,
    Expired,
}

#[derive(Debug)]
struct PendingCloudLogin {
    device_code: String,
    persistence: CloudLoginPersistence,
    expires_at_ms: i64,
    interval_ms: u64,
    approved: tokio::sync::Mutex<Option<AuthResponse>>,
}

enum PendingLookup {
    Active(Arc<PendingCloudLogin>),
    Expired,
    Missing,
}

pub struct CloudLoginService {
    client: TalosCloudClient,
    cloud_api_base_url: String,
    session_cache: Option<CloudSessionCacheManager>,
    pending: Mutex<HashMap<String, Arc<PendingCloudLogin>>>,
}

impl CloudLoginService {
    pub fn new(api_base_url: impl Into<String>, session_cache: CloudSessionCacheManager) -> Self {
        Self::build(api_base_url.into(), Some(session_cache))
    }

    pub fn without_local_cache(api_base_url: String) -> Self {
        Self::build(api_base_url, None)
    }

    fn build(api_base_url: String, session_cache: Option<CloudSessionCacheManager>) -> Self {
        Self {
            client: TalosCloudClient::new(api_base_url.clone()),
            cloud_api_base_url: api_base_url,
            session_cache,
            pending: Mutex::new(HashMap::new()),
        }
    }

    pub async fn start(
        &self,
        request: CloudLoginStartRequest,
        persistence: CloudLoginPersistence,
    ) -> TalosResult<CloudLoginStartResponse> {
        self.cleanup_expired_pending(CloudSessionCache::now_ms())?;
        let response = self
            .client
            .device_start(DeviceLoginStartRequestDto {
                client_name: request.client_name,
                client_kind: map_client_kind(request.client_kind),
                scopes: vec!["talos:runtime".to_string()],
                code_challenge: None,
            })
            .await
            .map_err(map_cloud_error)?;
        self.pending
            .lock()
            .map_err(|_| TalosError::internal("cloud login pending store poisoned"))?
            .insert(
                response.session_id.clone(),
                Arc::new(PendingCloudLogin {
                    device_code: response.device_code,
                    persistence,
                    expires_at_ms: response.expires_at_ms,
                    interval_ms: response.interval_ms,
                    approved: Default::default(),
                }),
            );
        Ok(CloudLoginStartResponse {
            login_id: response.session_id,
            login_url: response.verification_uri_complete,
            user_code: response.user_code,
            expires_at_ms: response.expires_at_ms,
            interval_ms: response.interval_ms,
        })
    }

    /// Admit through the existing Auth owner before consuming a one-time approval.
    pub async fn status(
        &self,
        request: CloudLoginStatusRequest,
        auth_service: &dyn AuthService,
    ) -> TalosResult<CloudLoginStatusResponse> {
        let pending = match self.lookup_pending(&request.login_id)? {
            PendingLookup::Active(pending) => pending,
            PendingLookup::Expired => return Ok(CloudLoginStatusResponse::Expired),
            PendingLookup::Missing => return Err(login_not_found()),
        };
        // Serialize only this login; retain the consumed Cloud result across
        // request cancellation or a temporary failure of account admission.
        let mut approved = pending.approved.lock().await;
        match self.lookup_pending(&request.login_id)? {
            PendingLookup::Active(current) if Arc::ptr_eq(&current, &pending) => {}
            PendingLookup::Expired => return Ok(CloudLoginStatusResponse::Expired),
            PendingLookup::Active(_) | PendingLookup::Missing => return Err(login_not_found()),
        }
        let auth_response = if let Some(auth) = approved.as_ref() {
            auth.clone()
        } else {
            let response = self
                .client
                .device_poll(DeviceLoginPollRequestDto {
                    session_id: request.login_id.clone(),
                    device_code: pending.device_code.clone(),
                })
                .await
                .map_err(map_cloud_error)?;
            match response {
                DeviceLoginPollResponseDto::Pending { interval_ms } => {
                    return Ok(CloudLoginStatusResponse::Pending { interval_ms });
                }
                DeviceLoginPollResponseDto::Approved { auth } => {
                    let auth = map_auth_response(auth);
                    *approved = Some(auth.clone());
                    auth
                }
                DeviceLoginPollResponseDto::Denied => {
                    self.remove_pending(&request.login_id)?;
                    return Ok(CloudLoginStatusResponse::Denied);
                }
                DeviceLoginPollResponseDto::Expired => {
                    self.remove_pending(&request.login_id)?;
                    return Ok(CloudLoginStatusResponse::Expired);
                }
            }
        };
        match self.lookup_pending(&request.login_id)? {
            PendingLookup::Active(current) if Arc::ptr_eq(&current, &pending) => {}
            PendingLookup::Expired => return Ok(CloudLoginStatusResponse::Expired),
            PendingLookup::Active(_) | PendingLookup::Missing => return Err(login_not_found()),
        }
        let token = auth_response.access_token.clone();
        let admitted = auth_service.verify_access_token(&token).await;
        let was_admitted = admitted.is_ok();
        let result = (|| {
            // No network await under the store lock. Cancellation, expiry and
            // successful cache commit are ordered by this existing owner.
            let mut logins = self
                .pending
                .lock()
                .map_err(|_| TalosError::internal("cloud login pending store poisoned"))?;
            if !logins
                .get(&request.login_id)
                .is_some_and(|current| Arc::ptr_eq(current, &pending))
            {
                return Err(login_not_found());
            }
            if pending.expires_at_ms <= CloudSessionCache::now_ms() {
                logins.remove(&request.login_id);
                return Ok(CloudLoginStatusResponse::Expired);
            }
            let identity = match admitted {
                Ok(identity) => identity,
                Err(error)
                    if matches!(
                        error.error_code(),
                        talos_error::ErrorCode::ServiceUnavailable
                            | talos_error::ErrorCode::Timeout
                            | talos_error::ErrorCode::InternalError
                            | talos_error::ErrorCode::UsageLimitExceeded
                    ) =>
                {
                    talos_logging::report_error(&error);
                    return Ok(CloudLoginStatusResponse::Pending {
                        interval_ms: pending.interval_ms,
                    });
                }
                Err(error) => {
                    logins.remove(&request.login_id);
                    return Err(error);
                }
            };
            if identity.auth_disabled || identity.user_id != auth_response.user.user_id {
                logins.remove(&request.login_id);
                return Err(TalosError::authorization_denied());
            }
            if pending.persistence == CloudLoginPersistence::LocalCache {
                let entry = CloudSessionCacheEntry::from_auth_response(
                    self.cloud_api_base_url.clone(),
                    &auth_response,
                    CloudSessionCache::now_ms(),
                );
                self.session_cache
                    .as_ref()
                    .ok_or_else(|| TalosError::internal("Local session persistence is disabled."))?
                    .store_verified_session(&entry)
                    .map_err(|err| {
                        TalosError::internal_with_source(
                            "store cloud login session; technical details were withheld.",
                            err,
                        )
                    })?;
            }
            logins.remove(&request.login_id);
            Ok(CloudLoginStatusResponse::Authenticated {
                user: auth_response.user,
                access_token: token.clone(),
                token_type: auth_response.token_type,
            })
        })();
        if was_admitted && !matches!(&result, Ok(CloudLoginStatusResponse::Authenticated { .. })) {
            // The token was never delivered; do not leave an orphan refresh job.
            auth_service.invalidate_access_token(&token);
        }
        result
    }

    pub async fn cancel(&self, request: CloudLoginCancelRequest) -> TalosResult<()> {
        self.cleanup_expired_pending(CloudSessionCache::now_ms())?;
        let pending = self.remove_pending(&request.login_id)?;
        self.client
            .device_cancel(DeviceLoginCancelRequestDto {
                session_id: request.login_id,
                device_code: pending.device_code.clone(),
            })
            .await
            .map_err(map_cloud_error)?;
        Ok(())
    }

    fn remove_pending(&self, login_id: &str) -> TalosResult<Arc<PendingCloudLogin>> {
        self.pending
            .lock()
            .map_err(|_| TalosError::internal("cloud login pending store poisoned"))?
            .remove(login_id)
            .ok_or_else(login_not_found)
    }

    fn lookup_pending(&self, login_id: &str) -> TalosResult<PendingLookup> {
        let now_ms = CloudSessionCache::now_ms();
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| TalosError::internal("cloud login pending store poisoned"))?;
        if let Some(login) = pending.get(login_id).cloned() {
            if login.expires_at_ms <= now_ms {
                pending.remove(login_id);
                cleanup_expired_pending_locked(&mut pending, now_ms);
                return Ok(PendingLookup::Expired);
            }
            cleanup_expired_pending_locked(&mut pending, now_ms);
            return Ok(PendingLookup::Active(login));
        }
        cleanup_expired_pending_locked(&mut pending, now_ms);
        Ok(PendingLookup::Missing)
    }

    fn cleanup_expired_pending(&self, now_ms: i64) -> TalosResult<()> {
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| TalosError::internal("cloud login pending store poisoned"))?;
        cleanup_expired_pending_locked(&mut pending, now_ms);
        Ok(())
    }
}

fn cleanup_expired_pending_locked(
    pending: &mut HashMap<String, Arc<PendingCloudLogin>>,
    now_ms: i64,
) {
    pending.retain(|_, login| login.expires_at_ms > now_ms);
}

fn login_not_found() -> TalosError {
    TalosError::new(
        talos_error::ErrorCode::Unauthenticated,
        "cloud login session not found",
    )
}

#[async_trait]
impl AuthService for CloudAuthService {
    async fn shutdown(&self) {
        self.contexts.shutdown().await;
    }

    fn local_identity(&self, token: &str) -> TalosResult<RequestIdentity> {
        self.contexts.identity(token)
    }

    fn invalidate_access_token(&self, token: &str) {
        self.contexts.invalidate(token);
    }

    async fn logout(&self, actor: &RequestIdentity) -> TalosResult<()> {
        let Some(token) = bearer_from_actor(actor) else {
            return Ok(());
        };
        self.invalidate_access_token(&token);
        let response = self
            .with_token(&token)
            .logout()
            .await
            .map_err(map_cloud_error)?;
        expect_success(response)
    }

    async fn verify_access_token(&self, token: &str) -> TalosResult<RequestIdentity> {
        self.contexts.verify(&self.client, token).await
    }

    fn retain_access_token(&self, token: &str) -> TalosResult<crate::AccessTokenLease> {
        self.contexts.retain(token)
    }
}

fn map_client_kind(value: CloudLoginClientKind) -> DeviceClientKindDto {
    match value {
        CloudLoginClientKind::Web => DeviceClientKindDto::Web,
        CloudLoginClientKind::Desktop => DeviceClientKindDto::Desktop,
        CloudLoginClientKind::Tui => DeviceClientKindDto::Tui,
        CloudLoginClientKind::Cli => DeviceClientKindDto::Cli,
    }
}

#[async_trait]
impl UserService for CloudAuthService {
    async fn get_current_user(&self, actor: &RequestIdentity) -> TalosResult<UserDto> {
        let token = bearer_from_actor(actor).ok_or_else(|| {
            TalosError::new(
                talos_error::ErrorCode::Unauthenticated,
                "cloud access token is missing".to_string(),
            )
        })?;
        self.with_token(&token)
            .me()
            .await
            .map(map_user)
            .map_err(map_cloud_error)
    }
}

fn bearer_from_actor(actor: &RequestIdentity) -> Option<String> {
    actor.access_token.clone()
}

pub(crate) fn map_identity(
    response: IntrospectionResponseDto,
    raw_token: &str,
) -> TalosResult<RequestIdentity> {
    if !response.active
        || response
            .expires_at_ms
            .is_some_and(|expiry| expiry <= CloudSessionCache::now_ms())
    {
        return Err(TalosError::new(
            talos_error::ErrorCode::Unauthenticated,
            "cloud token is inactive".to_string(),
        ));
    }
    let user = response.user.ok_or_else(|| {
        TalosError::new(
            talos_error::ErrorCode::Unauthenticated,
            "cloud introspection missing user".to_string(),
        )
    })?;
    if user.status != UserStatusDto::Active {
        return Err(TalosError::new(
            talos_error::ErrorCode::Unauthenticated,
            "cloud user is not active".to_string(),
        ));
    }
    let entitlement = response.entitlement.ok_or_else(|| {
        TalosError::new(
            talos_error::ErrorCode::Unauthenticated,
            "cloud introspection missing entitlement".to_string(),
        )
    })?;
    if !entitlement.can_use {
        return Err(TalosError::authorization_denied());
    }
    Ok(RequestIdentity {
        user_id: user.user_id,
        username: user.username,
        role: map_role(user.role),
        user_type: map_user_type(user.user_type),
        auth_disabled: false,
        access_token: Some(raw_token.to_string()),
    })
}

fn map_auth_response(response: AuthResponseDto) -> AuthResponse {
    AuthResponse {
        access_token: response.access_token,
        token_type: response.token_type,
        expires_at: response.expires_at_ms.max(0) as u64,
        user: map_user(response.user),
    }
}

fn map_user(user: CurrentUserDto) -> UserDto {
    UserDto {
        user_id: user.user_id,
        username: user.username,
        email: Some(user.email),
        role: map_role(user.role),
        r#type: map_user_type(user.user_type),
        disabled: user.disabled,
        created_at: user.created_at_ms,
        updated_at: user.updated_at_ms,
    }
}

fn map_role(value: UserRoleDto) -> UserRole {
    match value {
        UserRoleDto::User => UserRole::User,
        UserRoleDto::Admin => UserRole::Admin,
    }
}

fn map_user_type(value: UserTypeDto) -> UserType {
    match value {
        UserTypeDto::Free => UserType::Free,
        UserTypeDto::Plus => UserType::Plus,
        UserTypeDto::Pro => UserType::Pro,
        UserTypeDto::Max => UserType::Max,
    }
}

#[cfg(test)]
#[path = "cloud_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "cloud_login_tests.rs"]
mod login_tests;

fn expect_success(response: LogoutResponseDto) -> TalosResult<()> {
    if response.success {
        Ok(())
    } else {
        Err(TalosError::new(
            talos_error::ErrorCode::Unauthenticated,
            "cloud auth request did not complete".to_string(),
        ))
    }
}

pub(crate) fn map_cloud_error(error: CloudSdkError) -> TalosError {
    match error {
        CloudSdkError::Transport(err) => TalosError::from_source(
            talos_error::ErrorCode::ServiceUnavailable,
            "The authentication service could not be reached.",
            err.without_url(),
        ),
        CloudSdkError::Api { status, .. } => {
            use talos_error::ErrorCode;
            let (code, reason) = match status.as_u16() {
                400 | 422 => (
                    ErrorCode::InvalidRequest,
                    "The authentication service rejected the request.",
                ),
                401 => (
                    ErrorCode::Unauthenticated,
                    "The authentication session or credentials were rejected.",
                ),
                403 => (
                    ErrorCode::PermissionDenied,
                    "The authentication service denied access.",
                ),
                404 => (
                    ErrorCode::ResourceNotFound,
                    "The requested authentication resource was not found.",
                ),
                409 => (
                    ErrorCode::InvalidRequest,
                    "The authentication request conflicts with the current account state.",
                ),
                429 => (
                    ErrorCode::UsageLimitExceeded,
                    "The authentication service request limit was reached.",
                ),
                500 | 502..=504 => (
                    ErrorCode::ServiceUnavailable,
                    "The authentication service is temporarily unavailable.",
                ),
                _ => (
                    ErrorCode::InternalError,
                    "The authentication service request failed; remote details were withheld.",
                ),
            };
            TalosError::from_source(
                code,
                reason,
                CloudSdkError::Api {
                    status,
                    code: format!("{code:?}"),
                    message: reason.to_string(),
                },
            )
        }
    }
}
