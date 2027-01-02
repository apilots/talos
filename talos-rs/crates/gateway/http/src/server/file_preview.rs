//! HTTP adapts the common preview API; resource origins carry only a scoped lease.
use super::{
    access::SelectedActor,
    errors::{api_success, ApiError},
    request_scope::ProductJson,
    state::HttpApiState,
};
use axum::body::Body;
use axum::http::{header, Method, StatusCode};
use axum::{
    extract::{Request, State},
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::sync::Arc;
use talos_app_protocol::relay::AccessScope;
use talos_error::{ErrorCode, TalosError};
use talos_types::*;

const THUMBNAIL_QUERY: &str = "talos-thumbnail=1";

pub(super) async fn prepare_file_preview_response(
    state: &HttpApiState,
    actor: &talos_auth::Actor,
    delegated: bool,
    preview_origin: Option<&talos_app_protocol::relay::RelayPreviewOrigin>,
    scope: Option<&super::computer_routing::SelectedComputer>,
    access: Option<AccessScope>,
    request: FilePreviewPrepareRequest,
) -> Result<Response, ApiError> {
    let mut descriptor = state
        .gateway
        .prepare_file_preview_scoped(actor, request, access.map(|scope| scope.0))
        .await
        .map_err(ApiError::from_talos_error)?;
    if delegated && access.is_none() {
        descriptor.resource_base_url = match (
            preview_origin,
            scope.and_then(|s| s.requested_alias.as_deref()),
        ) {
            (Some(origin), Some(computer_id)) => Some(
                talos_app_protocol::relay::build_preview_resource_base_url(
                    &origin.0,
                    computer_id,
                    &descriptor.preview_id,
                )
                .map_err(ApiError::from_talos_error)?,
            ),
            _ => None,
        };
    }
    Ok(api_success(descriptor).into_response())
}

pub(super) async fn prepare(
    State(state): State<Arc<HttpApiState>>,
    SelectedActor(actor): SelectedActor,
    delegated: Option<axum::extract::Extension<super::auth::RelayDelegatedAuth>>,
    preview_origin: Option<axum::extract::Extension<talos_app_protocol::relay::RelayPreviewOrigin>>,
    scope: Option<axum::extract::Extension<super::computer_routing::SelectedComputer>>,
    access: Option<axum::Extension<AccessScope>>,
    ProductJson(request): ProductJson<FilePreviewPrepareRequest>,
) -> Result<Response, ApiError> {
    prepare_file_preview_response(
        &state,
        &actor,
        delegated.is_some(),
        preview_origin.as_deref(),
        scope.as_deref(),
        access.map(|axum::Extension(scope)| scope),
        request,
    )
    .await
}

pub(super) async fn read(
    State(state): State<Arc<HttpApiState>>,
    SelectedActor(actor): SelectedActor,
    access: Option<axum::Extension<AccessScope>>,
    axum::Json(request): axum::Json<FilePreviewReadRequest>,
) -> Result<Response, ApiError> {
    let response = state
        .gateway
        .read_file_preview_scoped(
            &actor,
            request,
            access.map(|axum::Extension(scope)| scope.0),
        )
        .await
        .map_err(ApiError::from_talos_error)?;
    Ok(api_success(response).into_response())
}

pub(super) async fn close(
    State(state): State<Arc<HttpApiState>>,
    SelectedActor(actor): SelectedActor,
    access: Option<axum::Extension<AccessScope>>,
    axum::Json(request): axum::Json<FilePreviewCloseRequest>,
) -> Result<Response, ApiError> {
    let response = state
        .gateway
        .close_file_preview_scoped(
            &actor,
            request,
            access.map(|axum::Extension(scope)| scope.0),
        )
        .await
        .map_err(ApiError::from_talos_error)?;
    Ok(api_success(response).into_response())
}

pub(super) async fn resource_delivery(
    State(state): State<Arc<HttpApiState>>,
    request: Request,
    next: Next,
) -> Response {
    let resource = resource_identity(&state, &request);
    match resource {
        None => next.run(request).await,
        Some((preview_id, path)) => {
            if state.lifecycle.is_quiescing_or_later() {
                return ApiError::new(ErrorCode::ServiceUnavailable).into_response();
            }
            let route = match PersonalPreviewRoute::from_host_label(&preview_id) {
                Ok(route) => route,
                Err(error) => return ApiError::from_talos_error(error).into_response(),
            };
            if let Some(route) = route {
                let Some(router) = &state.computer_router else {
                    return ApiError::new(ErrorCode::ServiceUnavailable).into_response();
                };
                let mut request = request;
                let mut target =
                    format!("/v1/file-previews/resources/{}/{path}", route.preview_id());
                if request.uri().query() == Some(THUMBNAIL_QUERY) {
                    target.push('?');
                    target.push_str(THUMBNAIL_QUERY);
                }
                let target = match target.parse() {
                    Ok(value) => value,
                    Err(_) => return ApiError::new(ErrorCode::InvalidRequest).into_response(),
                };
                *request.uri_mut() = target;
                return match router.preview(route.computer_id(), request).await {
                    Ok(super::computer_routing::ProductRoute::Remote(response)) => response,
                    Ok(super::computer_routing::ProductRoute::Local(_)) => {
                        ApiError::new(ErrorCode::InvalidRequest).into_response()
                    }
                    Err(error) => ApiError::from_talos_error(error).into_response(),
                };
            }
            match deliver(state, request, preview_id, path).await {
                Ok(response) => response,
                Err(error) => ApiError::from_talos_error(error).into_response(),
            }
        }
    }
}

fn resource_identity(state: &HttpApiState, request: &Request) -> Option<(String, String)> {
    if let Some(base) = state
        .base_config
        .storage
        .files
        .preview_base_url
        .as_ref()
        .and_then(|value| url::Url::parse(value).ok())
    {
        if let Some(incoming) = request
            .headers()
            .get(header::HOST)
            .and_then(|host| host.to_str().ok())
            .and_then(|host| url::Url::parse(&format!("{}://{host}", base.scheme())).ok())
        {
            if incoming.port_or_known_default() == base.port_or_known_default() {
                let suffix = format!(".{}", base.host_str()?);
                if let Some(id) = incoming.host_str()?.strip_suffix(&suffix) {
                    return Some((
                        id.to_owned(),
                        request.uri().path().trim_start_matches('/').to_owned(),
                    ));
                }
            }
        }
    }
    let path = request
        .uri()
        .path()
        .strip_prefix("/v1/file-previews/resources/")?;
    let (id, resource) = path.split_once('/')?;
    Some((id.to_owned(), resource.to_owned()))
}

pub(super) async fn remote_resource(
    State(state): State<Arc<HttpApiState>>,
    request: Request,
) -> Result<Response, ApiError> {
    let (preview_id, path) = request
        .uri()
        .path()
        .strip_prefix(super::remote_product::PREVIEW)
        .and_then(|p| p.split_once('/'))
        .map(|(id, path)| (id.to_owned(), path.to_owned()))
        .ok_or_else(|| ApiError::new(ErrorCode::InvalidRequest))?;
    deliver(state, request, preview_id, path)
        .await
        .map_err(ApiError::from_talos_error)
}

async fn deliver(
    state: Arc<HttpApiState>,
    request: Request,
    preview_id: String,
    path: String,
) -> talos_error::TalosResult<Response> {
    if request.method() == Method::OPTIONS {
        return Ok(Response::builder()
            .status(StatusCode::NO_CONTENT)
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .header(header::ACCESS_CONTROL_ALLOW_METHODS, "GET, HEAD, OPTIONS")
            .header(header::ACCESS_CONTROL_ALLOW_HEADERS, "Range")
            .body(Body::empty())
            .expect("static preview preflight response"));
    }
    if request.method() != Method::GET && request.method() != Method::HEAD {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Preview resources support GET and HEAD only.",
        ));
    }
    let resource_path = percent_encoding::percent_decode_str(&path)
        .decode_utf8()
        .map_err(|error| {
            TalosError::from_source(
                ErrorCode::InvalidRequest,
                "The preview resource path is invalid.",
                error,
            )
        })?
        .into_owned();
    let mut read = FilePreviewReadRequest {
        preview_id,
        resource_path,
        offset: 0,
        limit: 0,
    };
    let access = request
        .extensions()
        .get::<AccessScope>()
        .map(|scope| scope.0);
    let (metadata, owner) = state
        .gateway
        .file_preview_metadata_with_owner(read.clone(), access)
        .await?;
    if request
        .extensions()
        .get::<talos_auth::RequestIdentity>()
        .is_some_and(|identity| identity.user_id != owner)
    {
        return Err(TalosError::new(
            ErrorCode::PermissionDenied,
            "Preview belongs to a different account.",
        ));
    }
    let size = metadata.size_bytes;
    let thumbnail = if request.method() == Method::GET
        && request.uri().query() == Some(THUMBNAIL_QUERY)
        && !request.headers().contains_key(header::RANGE)
        && (32 * 1024..=crate::thumbnail::MAX_INPUT).contains(&size)
    {
        crate::render_thumbnail(&owner, &metadata.mime_type, async {
            let mut source = Vec::with_capacity(size as usize);
            let mut part = read.clone();
            while part.offset < size {
                part.limit =
                    (size - part.offset).min(u64::from(FILE_PREVIEW_MAX_READ_BYTES)) as u32;
                let chunk = state
                    .gateway
                    .read_file_preview_capability(part.clone(), access)
                    .await?;
                if chunk.offset != part.offset
                    || chunk.metadata != metadata
                    || chunk.data.is_empty()
                    || chunk.data.len() > part.limit as usize
                {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "Preview image changed during the read.",
                    ));
                }
                part.offset += chunk.data.len() as u64;
                source.extend_from_slice(&chunk.data);
            }
            Ok(source)
        })
        .await?
    } else {
        None
    };
    let range = request
        .headers()
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| http_range_header::parse_range_header(value).ok())
        .and_then(|value| value.validate(size).ok())
        .filter(|ranges| size > 0 && ranges.len() == 1)
        .and_then(|ranges| ranges.into_iter().next());
    // Unsupported multipart/invalid ranges are ignored, as permitted by HTTP.
    let (start, end, status) = range.map_or((0, size, StatusCode::OK), |range| {
        (*range.start(), range.end() + 1, StatusCode::PARTIAL_CONTENT)
    });
    let mut response = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, &metadata.mime_type)
        .header(
            header::CONTENT_LENGTH,
            thumbnail
                .as_ref()
                .map_or(end - start, |bytes| bytes.len() as u64),
        )
        .header(
            header::ACCEPT_RANGES,
            if thumbnail.is_some() { "none" } else { "bytes" },
        )
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(header::REFERRER_POLICY, "no-referrer")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            "Content-Length, Content-Range, Accept-Ranges",
        )
        .header(
            header::CONTENT_SECURITY_POLICY,
            "sandbox allow-scripts allow-forms",
        );
    if status == StatusCode::PARTIAL_CONTENT {
        response = response.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{}/{size}", end - 1),
        );
    }
    let body = if let Some(bytes) = thumbnail {
        Body::from(bytes)
    } else if request.method() == Method::HEAD {
        Body::empty()
    } else {
        read.offset = start;
        let stream = futures_util::stream::try_unfold(
            (state, read, end - start, size),
            move |(state, mut read, remaining, size)| async move {
                if remaining == 0 {
                    return Ok(None);
                }
                read.limit = remaining.min(u64::from(FILE_PREVIEW_MAX_READ_BYTES)) as u32;
                let result = state
                    .gateway
                    .read_file_preview_capability(read.clone(), access)
                    .await
                    .map_err(std::io::Error::other)?;
                let bytes = result.data;
                if result.offset != read.offset
                    || result.metadata.size_bytes != size
                    || bytes.is_empty()
                    || bytes.len() as u64 > remaining
                {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "Preview content changed during the read.",
                    ));
                }
                read.offset += bytes.len() as u64;
                let length = bytes.len() as u64;
                Ok(Some((bytes, (state, read, remaining - length, size))))
            },
        );
        Body::from_stream(stream)
    };
    response.body(body).map_err(|error| {
        TalosError::internal_with_source("Build the preview resource response.", error)
    })
}

/// A single DNS label preserves preview origin isolation and absolute asset URLs.
/// The Host's opaque preview grant remains the only content authority.
pub use talos_types::PreviewSubdomainRoute as PersonalPreviewRoute;
