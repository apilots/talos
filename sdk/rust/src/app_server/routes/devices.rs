//! Account-level Connections Control requests, independent of product selection.
use reqwest::Method;
use serde::Deserialize;
use talos_error::{ErrorCode, TalosError, TalosResult};

use super::super::request::http_error;
use super::{AppServerClient, ComputerHttpTransport, APP_SERVER_REQUEST_TIMEOUT};

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionDevice {
    pub device_key_id: String,
    pub current: bool,
    /// Unix time in seconds.
    pub created_at: i64,
    /// Unix time in seconds, if revoked.
    pub revoked_at: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ListDevicesResponse {
    pub devices: Vec<ConnectionDevice>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct RevokeDeviceResponse {
    pub revoked: bool,
}

impl AppServerClient {
    /// List device authorizations on the signed-in Connections account.
    pub async fn list_devices(&self) -> TalosResult<ListDevicesResponse> {
        self.device_control(None).await
    }

    /// Revoke a device by its ID from the account's device list.
    pub async fn revoke_device(&self, device_key_id: &str) -> TalosResult<RevokeDeviceResponse> {
        let result: RevokeDeviceResponse = self.device_control(Some(device_key_id)).await?;
        if !result.revoked {
            return Err(TalosError::authorization_denied());
        }
        if self
            .remote_http()?
            .routes
            .as_ref()
            .is_some_and(|routes| routes.manager.device_key_id() == device_key_id)
        {
            self.computer_session_invalidator()();
        }
        Ok(result)
    }

    async fn device_control<T: serde::de::DeserializeOwned>(
        &self,
        revoke: Option<&str>,
    ) -> TalosResult<T> {
        let http = self.remote_http()?;
        http.require_user_auth()?;
        crate::computer_routes::validate_cloud_access_token(&http.access_token)?;
        if let Some(routes) = &http.routes {
            routes
                .manager
                .ensure_active(routes.manager.lifecycle_generation())?;
        }
        let mut url = http
            .origin
            .join("/v1/connections/devices")
            .map_err(http_error)?;
        let method = if let Some(id) = revoke {
            let invalid =
                || TalosError::new(ErrorCode::InvalidRequest, "Invalid Connections device ID.");
            if !id.strip_prefix("ed25519-pub:").is_some_and(|key| {
                !key.is_empty()
                    && id.len() <= 80
                    && key
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            }) {
                return Err(invalid());
            }
            url.path_segments_mut().map_err(|_| invalid())?.push(id);
            Method::DELETE
        } else {
            Method::GET
        };
        let response = http
            .send_control(
                http.client
                    .request(method, url)
                    .bearer_auth(&http.access_token)
                    .timeout(APP_SERVER_REQUEST_TIMEOUT),
            )
            .await?;
        ComputerHttpTransport::decode_response(response).await
    }
}
