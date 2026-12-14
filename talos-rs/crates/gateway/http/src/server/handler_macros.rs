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
/// `x-talos-product-operation`), idempotency extraction, or non-JSON bodies
/// stay custom in their respective modules.
macro_rules! gateway_http_handler {
    (@respond $state:ident, $actor:ident, $gw:ident $(, $request:expr)?) => {
        $state
            .gateway
            .$gw(&super::access::shared_actor(&$actor.0) $(, $request)?)
            .await
            .map(super::errors::api_success)
            .map_err(super::errors::ApiError::from_talos_error)
    };
    (@respond_opt $state:ident, $actor:ident, $gw:ident $(, $request:expr)?) => {{
        let $actor = $actor.unwrap_or_else(|| {
            axum::extract::Extension(talos_auth::RequestIdentity::auth_disabled())
        });
        gateway_http_handler!(@respond $state, $actor, $gw $(, $request)?)
    }};
    (@fn $vis:vis $name:ident ($state:ident, $($args:tt)*) -> $res:ty { $($body:tt)* }) => {
        $vis async fn $name(
            axum::extract::State($state): axum::extract::State<std::sync::Arc<super::state::HttpApiState>>,
            $($args)*
        ) -> Result<$res, super::errors::ApiError> {
            $($body)*
        }
    };
    (@extract $vis:vis $name:ident, $gw:ident, [$($ext:ident)::+]) => {
        gateway_http_handler!(@fn $vis $name (state,
            actor: axum::extract::Extension<talos_auth::RequestIdentity>,
            $($ext)::+(request): $($ext)::+<http_request_type!($gw)>,
        ) -> super::errors::JsonResponse<http_response_type!($gw)> {
            gateway_http_handler!(@respond state, actor, $gw, request)
        });
    };
    (@path_extract $vis:vis $name:ident, $gw:ident, [$($ext:ident)::+], ($($arg:tt)+), $ty:ty, $id:ident, $req:expr) => {
        gateway_http_handler!(@fn $vis $name (state,
            actor: axum::extract::Extension<talos_auth::RequestIdentity>,
            axum::extract::Path($id): axum::extract::Path<String>,
            $($ext)::+($($arg)+): $($ext)::+<$ty>,
        ) -> super::errors::JsonResponse<http_response_type!($gw)> {
            type Request = http_request_type!($gw);
            let request: Request = $req;
            gateway_http_handler!(@respond state, actor, $gw, request)
        });
    };
    (@path_match $vis:vis $name:ident, $gw:ident, [$($ext:ident)::+], $field:ident, $err:expr) => {
        gateway_http_handler!(@path_extract $vis $name, $gw, [$($ext)::+], (request), http_request_type!($gw), id, {
            if request.$field != id {
                return Err($err);
            }
            request
        });
    };
    (product_json, $vis:vis $name:ident, $gw:ident) => {
        gateway_http_handler!(@extract $vis $name, $gw, [super::product_scope::ProductJson]);
    };
    (json, $vis:vis $name:ident, $gw:ident) => {
        gateway_http_handler!(@extract $vis $name, $gw, [axum::Json]);
    };
    (product_query, $vis:vis $name:ident, $gw:ident) => {
        gateway_http_handler!(@extract $vis $name, $gw, [super::product_scope::ProductQuery]);
    };
    (query, $vis:vis $name:ident, $gw:ident) => {
        gateway_http_handler!(@extract $vis $name, $gw, [axum::extract::Query]);
    };
    (json_status, $vis:vis $name:ident, $gw:ident, $status:expr) => {
        gateway_http_handler!(@fn $vis $name (state,
            actor: axum::extract::Extension<talos_auth::RequestIdentity>,
            axum::Json(request): axum::Json<http_request_type!($gw)>,
        ) -> axum::response::Response {
            state
                .gateway
                .$gw(&super::access::shared_actor(&actor.0), request)
                .await
                .map(|response| super::errors::api_success_with_status($status, response))
                .map_err(super::errors::ApiError::from_talos_error)
        });
    };
    (optional_actor, $vis:vis $name:ident, $gw:ident) => {
        gateway_http_handler!(@fn $vis $name (state,
            actor: Option<axum::extract::Extension<talos_auth::RequestIdentity>>,
            super::product_scope::ProductQuery(request): super::product_scope::ProductQuery<http_request_type!($gw)>,
        ) -> super::errors::JsonResponse<http_response_type!($gw)> {
            gateway_http_handler!(@respond_opt state, actor, $gw, request)
        });
    };
    (empty, $vis:vis $name:ident, $gw:ident) => {
        gateway_http_handler!(@fn $vis $name (state,
            actor: axum::extract::Extension<talos_auth::RequestIdentity>,
        ) -> super::errors::JsonResponse<http_response_type!($gw)> {
            type Request = http_request_type!($gw);
            gateway_http_handler!(@respond state, actor, $gw, Request {})
        });
    };
    (no_arg, $vis:vis $name:ident, $gw:ident) => {
        gateway_http_handler!(@fn $vis $name (state,
            actor: axum::extract::Extension<talos_auth::RequestIdentity>,
        ) -> super::errors::JsonResponse<http_response_type!($gw)> {
            gateway_http_handler!(@respond state, actor, $gw)
        });
    };
    (path, $vis:vis $name:ident, $gw:ident, $field:ident) => {
        gateway_http_handler!(@fn $vis $name (state,
            actor: axum::extract::Extension<talos_auth::RequestIdentity>,
            axum::extract::Path(id): axum::extract::Path<String>,
        ) -> super::errors::JsonResponse<http_response_type!($gw)> {
            type Request = http_request_type!($gw);
            gateway_http_handler!(@respond state, actor, $gw, Request { $field: id })
        });
    };
    (path_json, $vis:vis $name:ident, $gw:ident, $field:ident) => {
        gateway_http_handler!(@path_extract $vis $name, $gw, [axum::Json], (mut request), http_request_type!($gw), id, {
            request.$field = id;
            request
        });
    };
    (path_request_field, $vis:vis $name:ident, $gw:ident, $id:ident, $field:ident, $body:ty) => {
        gateway_http_handler!(@path_extract $vis $name, $gw, [axum::Json], (value), $body, $id, Request { $id, $field: value });
    };
    (path_json_fields, $vis:vis $name:ident, $gw:ident, $body:ty, $id:ident $(, $field:ident)+) => {
        gateway_http_handler!(@path_extract $vis $name, $gw, [axum::Json], (body), $body, $id, Request { $id, $($field: body.$field),+ });
    };
    (path_query_fields, $vis:vis $name:ident, $gw:ident, $query:ty, $id:ident $(, $field:ident)+) => {
        gateway_http_handler!(@path_extract $vis $name, $gw, [axum::extract::Query], (query), $query, $id, Request { $id, $($field: query.$field),+ });
    };
    (path_product_query, $vis:vis $name:ident, $gw:ident, $id:ident) => {
        gateway_http_handler!(@fn $vis $name (state,
            actor: axum::extract::Extension<talos_auth::RequestIdentity>,
            super::product_scope::ProductQuery(target): super::product_scope::ProductQuery<talos_types::WorkspaceInfoRequest>,
            axum::extract::Path($id): axum::extract::Path<String>,
        ) -> super::errors::JsonResponse<http_response_type!($gw)> {
            type Request = http_request_type!($gw);
            gateway_http_handler!(@respond state, actor, $gw, Request { node_id: target.node_id, $id })
        });
    };
    (path_json_match, $vis:vis $name:ident, $gw:ident, $field:ident, $msg:expr) => {
        gateway_http_handler!(@path_match $vis $name, $gw, [axum::Json], $field,
            super::errors::ApiError::from_talos_error(talos_error::TalosError::new(talos_error::ErrorCode::InvalidRequest, $msg)));
    };
    (path_product_json_match, $vis:vis $name:ident, $gw:ident, $field:ident) => {
        gateway_http_handler!(@path_match $vis $name, $gw, [super::product_scope::ProductJson], $field,
            super::errors::ApiError::new(talos_error::ErrorCode::InvalidRequest));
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
