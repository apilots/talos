use std::sync::Arc;

use axum::async_trait;
use axum::extract::multipart::MultipartRejection;
use axum::extract::{FromRequestParts, Multipart, RawQuery, State};
use axum::http::request::Parts;
use talos_auth::{Actor, RequestIdentity};
use talos_error::{ErrorCode, TalosError};
use talos_types::{
    ArtifactListRequest, ArtifactListResponse, ArtifactPublishRequest, ArtifactPublishResponse,
};

use super::access::SelectedActor;
use super::auth::SystemArtifactPrincipal;
use super::errors::{api_success, ApiError, JsonResponse};
use super::files::run_bounded_multipart_upload;
use super::state::HttpApiState;

pub(super) enum ArtifactPublishCaller {
    User(Actor),
    System { host_id: Arc<str> },
}

#[async_trait]
impl<S: Send + Sync> FromRequestParts<S> for ArtifactPublishCaller {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        if let Some(principal) = parts.extensions.get::<SystemArtifactPrincipal>().cloned() {
            if parts.extensions.get::<RequestIdentity>().is_some() {
                return Err(ApiError::new(ErrorCode::Unauthenticated));
            }
            return Ok(Self::System {
                host_id: principal.host_id,
            });
        }
        let SelectedActor(actor) = SelectedActor::from_request_parts(parts, state).await?;
        Ok(Self::User(actor))
    }
}

pub(super) async fn publish_artifact_handler(
    State(state): State<Arc<HttpApiState>>,
    caller: ArtifactPublishCaller,
    multipart: Result<Multipart, MultipartRejection>,
) -> Result<JsonResponse<ArtifactPublishResponse>, ApiError> {
    let max_upload_bytes = state.gateway.max_upload_bytes();
    run_bounded_multipart_upload(
        multipart,
        max_upload_bytes,
        "The upload metadata is not a valid artifact publish request.",
        |request: ArtifactPublishRequest, body| async move {
            match caller {
                ArtifactPublishCaller::User(actor) => {
                    state.gateway.publish_artifact(&actor, request, body).await
                }
                ArtifactPublishCaller::System { host_id } => {
                    state
                        .gateway
                        .publish_system_artifact(&host_id, request, body)
                        .await
                }
            }
        },
    )
    .await
}

pub(super) async fn list_artifacts_handler(
    State(state): State<Arc<HttpApiState>>,
    SelectedActor(actor): SelectedActor,
    RawQuery(raw_query): RawQuery,
) -> Result<JsonResponse<ArtifactListResponse>, ApiError> {
    let request = parse_artifact_list_query(raw_query.as_deref())?;
    state
        .gateway
        .list_artifacts(&actor, request)
        .await
        .map(api_success)
        .map_err(ApiError::from_talos_error)
}

fn parse_artifact_list_query(raw_query: Option<&str>) -> Result<ArtifactListRequest, ApiError> {
    serde_html_form::from_str(raw_query.unwrap_or("")).map_err(|error| {
        ApiError::from_talos_error(TalosError::from_source(
            ErrorCode::InvalidRequest,
            "The artifact list query is invalid.",
            error,
        ))
    })
}

#[cfg(test)]
#[path = "artifacts_tests.rs"]
mod tests;
