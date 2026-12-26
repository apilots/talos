use talos_auth::{
    CloudLoginCancelRequest, CloudLoginPersistence, CloudLoginStartRequest,
    CloudLoginStartResponse, CloudLoginStatusRequest, CloudLoginStatusResponse,
};
use talos_error::TalosResult;
use talos_service::Actor;
use talos_types::{
    AuthLogoutRequest, AuthLogoutResponse, AuthSessionClearRequest, AuthSessionClearResponse,
    AuthSessionReadRequest, AuthSessionReadResponse, CloudLoginCancelResponse, UserCurrentRequest,
    UserCurrentResponse,
};

use crate::Gateway;

impl Gateway {
    pub fn record_verified_access_token_use(&self, token: &str, now_ms: i64) -> TalosResult<()> {
        self.service
            .account
            .record_verified_access_token_use(token, now_ms)
    }

    pub fn clear_rejected_access_token(&self, token: &str, now_ms: i64) -> TalosResult<()> {
        self.service
            .account
            .clear_rejected_access_token(token, now_ms)
    }

    pub fn set_cloud_session_touch_interval_ms(&self, interval_ms: i64) -> TalosResult<()> {
        self.service
            .account
            .set_cloud_session_touch_interval_ms(interval_ms)
    }

    pub async fn suspend_account_host(&self, actor: &Actor) -> TalosResult<()> {
        self.service.suspend_account_host(actor).await
    }

    pub fn resume_account_host(&self, actor: &Actor) {
        self.service.resume_account_host(actor);
    }

    pub fn set_cloud_session_cache(&self, cache: talos_auth::CloudSessionCache) -> TalosResult<()> {
        self.service.account.set_cloud_session_cache(cache)
    }

    pub fn set_cloud_api_base_url(&self, api_base_url: impl Into<String>) -> TalosResult<()> {
        self.service.account.set_cloud_api_base_url(api_base_url)
    }

    pub async fn logout(
        &self,
        actor: &Actor,
        request: AuthLogoutRequest,
    ) -> TalosResult<AuthLogoutResponse> {
        self.service
            .account
            .logout_with_request(actor, request)
            .await?;
        self.service.suspend_account_host(actor).await?;
        self.service.invalidate_mcp_callbacks(actor);
        Ok(AuthLogoutResponse { success: true })
    }

    pub async fn start_cloud_login(
        &self,
        _actor: &Actor,
        request: CloudLoginStartRequest,
        persistence: CloudLoginPersistence,
    ) -> TalosResult<CloudLoginStartResponse> {
        self.service
            .account
            .start_cloud_login(request, persistence)
            .await
    }

    pub async fn cloud_login_status(
        &self,
        _actor: &Actor,
        request: CloudLoginStatusRequest,
    ) -> TalosResult<CloudLoginStatusResponse> {
        let response = self.service.account.cloud_login_status(request).await?;
        if let CloudLoginStatusResponse::Authenticated {
            access_token, user, ..
        } = &response
        {
            self.service.resume_account_host_after_login(
                &Actor::regular(&user.user_id)
                    .with_role(user.role)
                    .with_user_type(user.r#type)
                    .with_access_token(access_token),
            );
        }
        Ok(response)
    }

    pub async fn cancel_cloud_login(
        &self,
        _actor: &Actor,
        request: CloudLoginCancelRequest,
    ) -> TalosResult<CloudLoginCancelResponse> {
        self.service.account.cancel_cloud_login(request).await?;
        Ok(CloudLoginCancelResponse { success: true })
    }

    pub async fn read_auth_session(
        &self,
        actor: &Actor,
        request: AuthSessionReadRequest,
    ) -> TalosResult<AuthSessionReadResponse> {
        self.service.account.read_auth_session(actor, request)
    }

    pub async fn clear_auth_session(
        &self,
        _actor: &Actor,
        request: AuthSessionClearRequest,
    ) -> TalosResult<AuthSessionClearResponse> {
        if let Some(session) = self
            .service
            .account
            .read_auth_session(&Actor::regular("anonymous"), Default::default())?
            .session
        {
            self.service
                .suspend_account_host(&Actor::regular(session.user.user_id))
                .await?;
        }
        self.service.account.clear_auth_session(request)?;
        Ok(AuthSessionClearResponse { success: true })
    }

    pub async fn current_user(
        &self,
        actor: &Actor,
        request: UserCurrentRequest,
    ) -> TalosResult<UserCurrentResponse> {
        let user = self
            .service
            .account
            .current_user_with_request(actor, request)
            .await?;
        self.service.resume_account_host(actor);
        Ok(UserCurrentResponse { user })
    }
}
