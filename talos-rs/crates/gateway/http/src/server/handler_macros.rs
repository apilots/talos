// Resolve HTTP DTOs from the same manifest as the gateway and SDK.
macro_rules! declare_http_dto_types {
    ($(($variant:ident, $wire:literal, $method:ident, $req:ty, $res:ty, $($rest:tt)*);)*) => {
        macro_rules! rpc_http_path {
            $(($method) => { concat!("/v1/", $wire) };)*
        }
        macro_rules! http_request_type {
            $(($method) => { $req };)*
        }
        macro_rules! http_response_type {
            $(($method) => { $res };)*
        }
        #[cfg(test)]
        macro_rules! rpc_test_params {
            $(($method, $request:expr) => {
                talos_app_protocol::requests::ClientRequestParams::$variant($request)
            };)*
        }
    };
}

talos_app_protocol::gateway_api_manifest!(declare_http_dto_types);

/// Declarative HTTP handler generators for standard gateway-delegating endpoints.
///
/// Handlers needing custom response headers (`Cache-Control: no-store`,
/// `x-talos-product-operation`), idempotency extraction, `Option<Extension<...>>`,
/// or non-JSON bodies stay custom in their respective modules.
macro_rules! gateway_http_handler {
    (@respond $state:ident, $actor:ident, $gw:ident $(, $request:expr)?) => {
        $state
            .gateway
            .$gw(&super::access::shared_actor(&$actor.0) $(, $request)?)
            .await
            .map(super::errors::api_success)
            .map_err(super::errors::ApiError::from_talos_error)
    };
    (product_json, $vis:vis $name:ident, $gw:ident) => {
        $vis async fn $name(
            axum::extract::State(state): axum::extract::State<std::sync::Arc<super::state::HttpApiState>>,
            actor: axum::extract::Extension<talos_auth::RequestIdentity>,
            super::product_scope::ProductJson(request): super::product_scope::ProductJson<http_request_type!($gw)>,
        ) -> Result<super::errors::JsonResponse<http_response_type!($gw)>, super::errors::ApiError> {
            gateway_http_handler!(@respond state, actor, $gw, request)
        }
    };
    (json, $vis:vis $name:ident, $gw:ident) => {
        $vis async fn $name(
            axum::extract::State(state): axum::extract::State<std::sync::Arc<super::state::HttpApiState>>,
            actor: axum::extract::Extension<talos_auth::RequestIdentity>,
            axum::Json(request): axum::Json<http_request_type!($gw)>,
        ) -> Result<super::errors::JsonResponse<http_response_type!($gw)>, super::errors::ApiError> {
            gateway_http_handler!(@respond state, actor, $gw, request)
        }
    };
    (json_status, $vis:vis $name:ident, $gw:ident, $status:expr) => {
        $vis async fn $name(
            axum::extract::State(state): axum::extract::State<std::sync::Arc<super::state::HttpApiState>>,
            actor: axum::extract::Extension<talos_auth::RequestIdentity>,
            axum::Json(request): axum::Json<http_request_type!($gw)>,
        ) -> Result<axum::response::Response, super::errors::ApiError> {
            state
                .gateway
                .$gw(&super::access::shared_actor(&actor.0), request)
                .await
                .map(|response| super::errors::api_success_with_status($status, response))
                .map_err(super::errors::ApiError::from_talos_error)
        }
    };
    (product_query, $vis:vis $name:ident, $gw:ident) => {
        $vis async fn $name(
            axum::extract::State(state): axum::extract::State<std::sync::Arc<super::state::HttpApiState>>,
            actor: axum::extract::Extension<talos_auth::RequestIdentity>,
            super::product_scope::ProductQuery(request): super::product_scope::ProductQuery<http_request_type!($gw)>,
        ) -> Result<super::errors::JsonResponse<http_response_type!($gw)>, super::errors::ApiError> {
            gateway_http_handler!(@respond state, actor, $gw, request)
        }
    };
    (product_query_first, $vis:vis $name:ident, $gw:ident) => {
        $vis async fn $name(
            super::product_scope::ProductQuery(request): super::product_scope::ProductQuery<http_request_type!($gw)>,
            axum::extract::State(state): axum::extract::State<std::sync::Arc<super::state::HttpApiState>>,
            actor: axum::extract::Extension<talos_auth::RequestIdentity>,
        ) -> Result<super::errors::JsonResponse<http_response_type!($gw)>, super::errors::ApiError> {
            gateway_http_handler!(@respond state, actor, $gw, request)
        }
    };
    (query, $vis:vis $name:ident, $gw:ident) => {
        $vis async fn $name(
            axum::extract::State(state): axum::extract::State<std::sync::Arc<super::state::HttpApiState>>,
            actor: axum::extract::Extension<talos_auth::RequestIdentity>,
            axum::extract::Query(request): axum::extract::Query<http_request_type!($gw)>,
        ) -> Result<super::errors::JsonResponse<http_response_type!($gw)>, super::errors::ApiError> {
            gateway_http_handler!(@respond state, actor, $gw, request)
        }
    };
    (empty, $vis:vis $name:ident, $gw:ident) => {
        $vis async fn $name(
            axum::extract::State(state): axum::extract::State<std::sync::Arc<super::state::HttpApiState>>,
            actor: axum::extract::Extension<talos_auth::RequestIdentity>,
        ) -> Result<super::errors::JsonResponse<http_response_type!($gw)>, super::errors::ApiError> {
            type Request = http_request_type!($gw);
            gateway_http_handler!(@respond state, actor, $gw, Request {})
        }
    };
    (no_arg, $vis:vis $name:ident, $gw:ident) => {
        $vis async fn $name(
            axum::extract::State(state): axum::extract::State<std::sync::Arc<super::state::HttpApiState>>,
            actor: axum::extract::Extension<talos_auth::RequestIdentity>,
        ) -> Result<super::errors::JsonResponse<http_response_type!($gw)>, super::errors::ApiError> {
            gateway_http_handler!(@respond state, actor, $gw)
        }
    };
    (path, $vis:vis $name:ident, $gw:ident, $field:ident) => {
        $vis async fn $name(
            axum::extract::State(state): axum::extract::State<std::sync::Arc<super::state::HttpApiState>>,
            actor: axum::extract::Extension<talos_auth::RequestIdentity>,
            axum::extract::Path(id): axum::extract::Path<String>,
        ) -> Result<super::errors::JsonResponse<http_response_type!($gw)>, super::errors::ApiError> {
            type Request = http_request_type!($gw);
            gateway_http_handler!(@respond state, actor, $gw, Request { $field: id })
        }
    };
    (path_json, $vis:vis $name:ident, $gw:ident, $field:ident) => {
        $vis async fn $name(
            axum::extract::State(state): axum::extract::State<std::sync::Arc<super::state::HttpApiState>>,
            actor: axum::extract::Extension<talos_auth::RequestIdentity>,
            axum::extract::Path(id): axum::extract::Path<String>,
            axum::Json(mut request): axum::Json<http_request_type!($gw)>,
        ) -> Result<super::errors::JsonResponse<http_response_type!($gw)>, super::errors::ApiError> {
            request.$field = id;
            gateway_http_handler!(@respond state, actor, $gw, request)
        }
    };
}

macro_rules! gateway_http_handlers {
    ($($kind:ident $vis:vis $name:ident => $method:ident $([$($extra:tt)+])?;)+) => {
        $(gateway_http_handler!($kind, $vis $name, $method $(, $($extra)+)?);)+
    };
}

// These REST endpoints use their manifest RPC names as paths.
macro_rules! gateway_rpc_routes {
    ($($verb:ident $extractor:ident $method:ident;)+) => {
        pub(super) fn rpc_routes() -> axum::Router<std::sync::Arc<super::state::HttpApiState>> {
            $(gateway_http_handler!($extractor, $method, $method);)+
            axum::Router::new()
                $(.route(rpc_http_path!($method), axum::routing::$verb($method)))+
        }
    };
}
