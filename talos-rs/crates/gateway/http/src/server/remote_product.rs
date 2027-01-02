//! Bind access to both the concrete Gateway route and the SDK remote profile.
use super::errors::ApiError;
use super::lifecycle::{ServerLifecycle, ServerLifecycleState};
use super::remote_auth::{PrecheckedRemoteSession, RemoteRequestScope};
use super::remote_ingress::cancelled_response;
use super::remote_ingress_guards::{error_response, parse_content_length, GuardResult};
use axum::body::{to_bytes, Body};
use axum::extract::{MatchedPath, Request};
use axum::http::{header, HeaderMap, Method};
use axum::response::IntoResponse;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use talos_app_protocol::schema::inventory::{
    build_contract_inventory, ProfileRequirement, SupportProfile,
};
use talos_app_protocol::ClientMethod;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{computer_routes::computer_request_binding, RouteOperation};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub(super) const OPERATION: &str = "x-talos-route-operation";
pub(super) const PREVIEW: &str = "/v1/file-previews/resources/";
const JSON_LIMIT: usize = 2 * 1024 * 1024;
const MULTIPART_BODY_TIMEOUT: Duration = Duration::from_secs(120);
const REQUEST_BODY_TIMEOUT: Duration = Duration::from_secs(15);

pub(super) fn scope() -> RemoteRequestScope {
    RemoteRequestScope {
        session_id: talos_types::COMPUTER_REQUEST_TARGET.into(),
        operation: RouteOperation::ComputerRequest,
    }
}

struct RemoteRegistry {
    routes: HashSet<(String, String)>,
    methods: HashSet<String>,
}

fn registry() -> TalosResult<&'static RemoteRegistry> {
    static REGISTRY: std::sync::OnceLock<TalosResult<RemoteRegistry>> = std::sync::OnceLock::new();
    REGISTRY
        .get_or_init(RemoteRegistry::load)
        .as_ref()
        .map_err(Clone::clone)
}

pub(super) fn allows_rpc(method: ClientMethod) -> bool {
    registry().is_ok_and(|registry| registry.methods.contains(method.as_str()))
}

pub(super) struct ProductPolicy {
    registry: &'static RemoteRegistry,
    multipart_limit: usize,
    uploads: Arc<Semaphore>,
    requests: Arc<Semaphore>,
}

// Compare the route Axum actually selected, never an independent match on a
// client-supplied URL. Parameter names differ between Axum and the SDK.
fn shape(template: &str) -> String {
    template
        .split('/')
        .map(|part| {
            if part.starts_with([':', '{', '*']) {
                ":"
            } else {
                part
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

impl RemoteRegistry {
    fn load() -> TalosResult<Self> {
        let inventory = build_contract_inventory()
            .map_err(|e| TalosError::internal_with_source("Build remote Gateway policy.", e))?;
        let mut routes = HashSet::new();
        let mut methods = HashSet::new();
        for operation in inventory.operations {
            if !matches!(
                operation.profiles.get(&SupportProfile::RemoteClient),
                Some(ProfileRequirement::Required | ProfileRequirement::Optional)
            ) {
                continue;
            }
            let Some(http) = operation.http else { continue };
            if !http.path.starts_with("/v1/")
                || http.path.starts_with("/v1/auth/")
                || matches!(
                    http.path.as_str(),
                    "/v1/user"
                        | "/v1/capabilities"
                        | "/v1/desktop/stream"
                        | "/v1/mcp/oauth/callback"
                )
                || (http.path.starts_with("/v1/computers")
                    && !matches!(
                        operation.id.as_str(),
                        "computer/local" | "agentProvider/list"
                    ))
            {
                continue;
            }
            if operation.rpc.is_some() {
                methods.insert(operation.id);
            }
            for verb in std::iter::once(http.verb).chain(http.additional_verbs) {
                routes.insert((verb, shape(&http.path)));
            }
        }
        Ok(Self { routes, methods })
    }
}

impl ProductPolicy {
    pub(super) fn new(upload_limit: u64) -> TalosResult<Self> {
        // The multipart extractor enforces the file and metadata limits
        // independently. Reserve additional space only for multipart framing.
        let multipart_limit = usize::try_from(upload_limit)
            .unwrap_or(usize::MAX)
            .saturating_add(super::files::METADATA_PART_MAX_BYTES + 16 * 1024);
        Ok(Self {
            registry: registry()?,
            multipart_limit,
            uploads: Arc::new(Semaphore::new(2)),
            requests: Arc::new(Semaphore::new(16)),
        })
    }

    pub(super) fn validate(&self, request: &Request, method: &Method) -> GuardResult<()> {
        let path = request.uri().path();
        let matched = request
            .extensions()
            .get::<MatchedPath>()
            .map(MatchedPath::as_str)
            .unwrap_or_default();
        if !self
            .registry
            .routes
            .contains(&(method.to_string(), shape(matched)))
        {
            return Err(error_response(
                ErrorCode::ResourceNotFound,
                "Unknown remote product operation.",
            ));
        }
        for part in path.split('/').skip(1) {
            let decoded = percent_encoding::percent_decode_str(part)
                .decode_utf8()
                .map_err(|_| invalid())?;
            if matches!(&*decoded, "" | "." | "..")
                || decoded.contains(['/', '\\', '%', '?', '#'])
                || decoded.chars().any(char::is_control)
            {
                return Err(invalid());
            }
        }
        Ok(())
    }

    pub(super) async fn bind(
        &self,
        request: &mut Request,
        admission: &PrecheckedRemoteSession,
        lifecycle: &ServerLifecycle,
    ) -> GuardResult<(String, Option<OwnedSemaphorePermit>)> {
        let headers = request.headers();
        if scalar(headers, OPERATION)? != "computerRequest"
            || headers.contains_key(header::CONTENT_ENCODING)
            || headers.contains_key("idempotency-key")
            || headers.contains_key(header::UPGRADE)
            || (headers.contains_key(header::TRANSFER_ENCODING)
                && headers.contains_key(header::CONTENT_LENGTH))
        {
            return Err(invalid());
        }
        let content_type = scalar(headers, "content-type")?.to_owned();
        let range = scalar(headers, "range")?.to_owned();
        if !range.is_empty() && !request.uri().path().starts_with(PREVIEW) {
            return Err(invalid());
        }
        if request.uri().path_and_query().is_none() {
            return Err(invalid());
        }
        let multipart = request.method() == Method::POST
            && matches!(request.uri().path(), "/v1/files" | "/v1/artifacts");
        let (limit, slots) = if matches!(*request.method(), Method::GET | Method::HEAD) {
            (0, &self.requests)
        } else if multipart {
            (self.multipart_limit, &self.uploads)
        } else {
            (JSON_LIMIT, &self.requests)
        };
        let length = parse_content_length(headers)?;
        if length.is_some_and(|n| n > limit) {
            return Err(too_large());
        }
        if admission.cancellation.is_cancelled() {
            return Err(Box::new(cancelled_response()));
        }
        if lifecycle.is_quiescing_or_later() {
            return Err(Box::new(
                ApiError::new(ErrorCode::ServiceUnavailable).into_response(),
            ));
        }
        let base_timeout = if multipart {
            MULTIPART_BODY_TIMEOUT
        } else {
            REQUEST_BODY_TIMEOUT
        };
        let (body_timeout, expired_by_admission) = match admission.max_body_read {
            Some(remaining) if remaining.is_zero() => {
                return Err(error_response(
                    ErrorCode::ResourceExpired,
                    "Route session or device proof expired before body read.",
                ));
            }
            Some(remaining) if remaining < base_timeout => (remaining, true),
            _ => (base_timeout, false),
        };
        // Reserve body capacity only for prechecked sessions and hold the slot
        // through dispatch until the handler drops the body.
        let permit = if limit > 0 {
            Some(slots.clone().try_acquire_owned().map_err(|_| {
                error_response(
                    ErrorCode::ServiceUnavailable,
                    "Remote request capacity exhausted.",
                )
            })?)
        } else {
            None
        };
        let body = std::mem::take(request.body_mut());
        let mut lifecycle_rx = lifecycle.subscribe();
        let bytes = tokio::select! {
            biased;
            () = admission.cancellation.cancelled() => {
                return Err(Box::new(cancelled_response()));
            }
            () = wait_for_quiescing(&mut lifecycle_rx) => {
                return Err(Box::new(
                    ApiError::new(ErrorCode::ServiceUnavailable).into_response(),
                ));
            }
            () = tokio::time::sleep(body_timeout) => {
                return Err(if expired_by_admission {
                    error_response(
                        ErrorCode::ResourceExpired,
                        "Route session or device proof expired while reading request body.",
                    )
                } else {
                    invalid()
                });
            }
            result = to_bytes(body, limit) => {
                result.map_err(|_| too_large())?
            }
        };
        if length.is_some_and(|n| n != bytes.len()) {
            return Err(invalid());
        }
        let target = request.uri().path_and_query().ok_or_else(invalid)?.as_str();
        let binding = computer_request_binding(
            request.method().as_str(),
            target,
            &bytes,
            &content_type,
            &range,
        );
        // Only signed inputs reach product extractors.
        let mut headers = HeaderMap::new();
        for (key, value) in [(header::CONTENT_TYPE, content_type), (header::RANGE, range)] {
            if !value.is_empty() {
                headers.insert(key, value.parse().map_err(|_| invalid())?);
            }
        }
        *request.headers_mut() = headers;
        *request.body_mut() = Body::from(bytes);
        Ok((binding, permit))
    }
}

async fn wait_for_quiescing(rx: &mut tokio::sync::watch::Receiver<ServerLifecycleState>) {
    if rx.borrow().is_quiescing_or_later() {
        return;
    }
    while rx.changed().await.is_ok() {
        if rx.borrow_and_update().is_quiescing_or_later() {
            return;
        }
    }
    std::future::pending::<()>().await;
}

fn scalar<'a>(headers: &'a HeaderMap, key: &'static str) -> GuardResult<&'a str> {
    let mut values = headers.get_all(key).iter();
    let Some(first) = values.next() else {
        return Ok("");
    };
    if values.next().is_some() {
        return Err(invalid());
    }
    first
        .to_str()
        .ok()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(invalid)
}

fn invalid() -> Box<axum::response::Response> {
    error_response(ErrorCode::InvalidRequest, "Invalid remote product request.")
}
fn too_large() -> Box<axum::response::Response> {
    error_response(
        ErrorCode::UploadTooLarge,
        "Remote product body exceeds its limit.",
    )
}
