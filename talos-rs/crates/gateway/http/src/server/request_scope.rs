//! Apply authenticated product selection to the existing typed REST contracts.
use super::{computer_routing::SelectedComputer, errors::ApiError};
use axum::{
    async_trait,
    extract::{FromRequest, FromRequestParts, Query, Request},
    http::request::Parts,
    response::{IntoResponse, Response},
    Json,
};
use serde::de::DeserializeOwned;
use talos_app_protocol::requests::ClientRequestParams;
use talos_error::TalosResult;

pub(super) trait ScopedRequest: Sized {
    fn bind(self, scope: &SelectedComputer) -> TalosResult<Self>;
}

macro_rules! scoped {
    (none, $variant:ident, $request:ty) => {};
    ($target:ident, $variant:ident, $request:ty) => {
        impl ScopedRequest for $request {
            fn bind(self, scope: &SelectedComputer) -> TalosResult<Self> {
                let mut request = ClientRequestParams::$variant(self);
                request.bind_computer_target_from_alias(&scope.computer_id, scope.requested_alias.as_deref())?;
                match request {
                    ClientRequestParams::$variant(value) => Ok(value),
                    _ => Err(talos_error::TalosError::internal("Product scope changed the request kind.")),
                }
            }
        }
    };
    ($(($variant:ident, $wire:literal, $method:ident, $request:ty, $response:ty,
        $attrs:tt, $params:ident, $transfer:ident, $target:ident);)*) => {
        $(scoped!($target, $variant, $request);)*
    };
}

talos_app_protocol::gateway_api_manifest!(scoped);

pub(super) struct ProductQuery<T>(pub T);
#[async_trait]
impl<S, T> FromRequestParts<S> for ProductQuery<T>
where
    S: Send + Sync,
    T: DeserializeOwned + ScopedRequest + Send,
{
    type Rejection = Response;
    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Response> {
        let Query(value) = Query::<T>::from_request_parts(parts, state)
            .await
            .map_err(IntoResponse::into_response)?;
        let value = match parts.extensions.get::<SelectedComputer>() {
            Some(scope) => value
                .bind(scope)
                .map_err(|error| ApiError::from_talos_error(error).into_response())?,
            None => value,
        };
        Ok(Self(value))
    }
}

pub(super) struct ProductJson<T>(pub T);
#[async_trait]
impl<S, T> FromRequest<S> for ProductJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned + ScopedRequest + Send,
{
    type Rejection = Response;
    async fn from_request(request: Request, state: &S) -> Result<Self, Response> {
        let scope = request.extensions().get::<SelectedComputer>().cloned();
        let Json(value) = Json::<T>::from_request(request, state)
            .await
            .map_err(IntoResponse::into_response)?;
        let value = match scope {
            Some(scope) => value
                .bind(&scope)
                .map_err(|error| ApiError::from_talos_error(error).into_response())?,
            None => value,
        };
        Ok(Self(value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{to_bytes, Body},
        extract::Extension,
        http::{Request, StatusCode},
        routing::{get, post},
        Router,
    };
    use tower::ServiceExt;

    fn router() -> Router {
        Router::new()
            .route("/query", get(|ProductQuery(value): ProductQuery<talos_types::WorkspaceInfoRequest>| async move { Json(value) }))
            .route("/body", post(|ProductJson(value): ProductJson<talos_types::ConfigReloadRequest>| async move { Json(value) }))
            .layer(Extension(SelectedComputer { computer_id: talos_types::LOCAL_COMPUTER_ID.into(), requested_alias: Some("personal-host".into()) }))
    }

    #[tokio::test]
    async fn typed_rest_queries_bind_defaults_and_authenticated_personal_alias() {
        for path in ["/query", "/query?nodeId=personal-host"] {
            let response = router()
                .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = to_bytes(response.into_body(), 1024).await.unwrap();
            let value: talos_types::WorkspaceInfoRequest = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                value.node_id.as_deref(),
                Some(talos_types::LOCAL_COMPUTER_ID)
            );
        }
        let response = router()
            .oneshot(
                Request::builder()
                    .uri("/query?nodeId=foreign-host")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn typed_rest_bodies_share_the_generic_request_scope_contract() {
        for (node, expected) in [
            ("personal-host", StatusCode::OK),
            ("foreign-host", StatusCode::FORBIDDEN),
        ] {
            let response = router()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/body")
                        .header("content-type", "application/json")
                        .body(Body::from(serde_json::json!({"nodeId":node}).to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), expected);
        }
    }
}
