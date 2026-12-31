//! HTTP product requests shared by SDK clients and the native Desktop host.
use super::request::http_error;
use reqwest::{Client, RequestBuilder, Url};
use serde_json::Value;
use std::time::Duration;
use talos_app_protocol::requests::ClientRequestParams;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{ApiResponse, UserCurrentResponse};

pub(super) fn authorize(
    request: RequestBuilder,
    access_token: &str,
    computer_id: Option<&str>,
) -> RequestBuilder {
    let request = request.bearer_auth(access_token);
    match computer_id {
        Some(id) => request.header("x-talos-computer", id),
        None => request,
    }
}

pub(super) fn product_request(
    client: &Client,
    origin: &Url,
    params: &ClientRequestParams,
) -> TalosResult<RequestBuilder> {
    let post = |path| {
        origin
            .join(path)
            .map(|url| client.post(url))
            .map_err(http_error)
    };
    let mut request = match params {
        ClientRequestParams::DesktopOpen(open) => post("v1/desktop/open")?.json(open),
        params => post("v1/app/request")?.json(params),
    };
    let key = match params {
        ClientRequestParams::TurnStart(start) => start.client_request_id.clone(),
        ClientRequestParams::TurnRetry(retry) => Some(format!(
            "retry_{}_{}",
            retry.client_message_id, retry.retry_of_message_id
        )),
        _ => None,
    };
    if let Some(key) = key {
        request = request.header("Idempotency-Key", key);
    }
    if params.is_file_transfer() {
        request = request.header("x-talos-file-transfer", "true");
    }
    Ok(request)
}

pub(super) async fn bootstrap_account(
    client: &Client,
    origin: &Url,
    access_token: &str,
    timeout: Duration,
) -> TalosResult<UserCurrentResponse> {
    let bootstrap = client
        .get(origin.join("v1/user").map_err(http_error)?)
        .bearer_auth(access_token)
        .timeout(timeout)
        .send()
        .await
        .map_err(http_error)?;
    let status = bootstrap.status();
    let data = super::response::decode_api_response(bootstrap.json().await.map_err(http_error)?)?;
    if !status.is_success() {
        return Err(TalosError::new(
            ErrorCode::Unauthenticated,
            "Talos Server account bootstrap was rejected.",
        ));
    }
    let account: UserCurrentResponse = serde_json::from_value(data).map_err(http_error)?;
    if account.user.user_id.trim().is_empty() || account.user.disabled {
        return Err(TalosError::new(
            ErrorCode::Unauthenticated,
            "Talos Server requires an active signed-in account.",
        ));
    }
    Ok(account)
}

/// Forward an already routed Computer operation using the host's no-redirect
/// HTTP client. The host owns media, TLS trust and the signed-in account.
pub async fn forward_computer_request(
    client: &Client,
    origin: &Url,
    actor: &talos_auth::Actor,
    computer_id: &str,
    mut params: ClientRequestParams,
    timeout: Duration,
) -> TalosResult<Value> {
    let access_token = actor
        .access_token
        .as_deref()
        .filter(|_| !actor.auth_disabled)
        .ok_or_else(|| {
            TalosError::new(
                ErrorCode::Unauthenticated,
                "Sign in to manage a cloud Computer.",
            )
        })?;
    crate::connection::validate_origin(origin)?;
    params.bind_computer_target(computer_id)?;
    let request = product_request(client, origin, &params)?;
    let response = authorize(request, access_token, Some(computer_id))
        .timeout(timeout)
        .send()
        .await
        .map_err(request_error)?;
    let status = response.status();
    match response
        .json::<ApiResponse<Value>>()
        .await
        .map_err(request_error)?
    {
        ApiResponse::Error { error } => {
            let error: TalosError = error.into();
            if status == reqwest::StatusCode::UNAUTHORIZED
                && error.is_code(ErrorCode::Unauthenticated)
            {
                // Restore identity for subsequent calls. An application error
                // cannot prove the POST was rejected before its effects.
                match bootstrap_account(client, origin, access_token, timeout).await {
                    Ok(identity) if identity.user.user_id != actor.user_id => {
                        return Err(TalosError::authorization_denied());
                    }
                    Ok(_) => {}
                    Err(bootstrap_error) => talos_logging::report_error(&bootstrap_error),
                }
            }
            Err(error)
        }
        ApiResponse::Success { data } if status.is_success() => Ok(data),
        ApiResponse::Success { .. } => Err(TalosError::new(
            ErrorCode::ServiceUnavailable,
            "The Computer Server returned an invalid response.",
        )),
    }
}

fn request_error(error: reqwest::Error) -> TalosError {
    TalosError::from_source(
        if error.is_timeout() {
            ErrorCode::Timeout
        } else {
            ErrorCode::ServiceUnavailable
        },
        "Could not reach the Computer Server.",
        error.without_url(),
    )
}
