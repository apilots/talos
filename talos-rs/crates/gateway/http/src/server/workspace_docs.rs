use super::product_scope::ProductQuery;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::response::Json;

use talos_auth::RequestIdentity;
use talos_types::{
    DocUpdateRequest, ExpectedFileVersion, WorkspaceDocKind, WorkspaceDocListRequest,
    WorkspaceDocReadRequest, WorkspaceDocWriteRequest,
};

use super::errors::{ApiError, JsonResponse};
use super::state::HttpApiState;

gateway_http_handlers! {
    product_query pub(super) workspace_info_handler => workspace_info;
    product_query pub(super) list_workspace_docs_handler => list_workspace_docs;
}

macro_rules! workspace_doc_handler {
    ($name:ident, $gw:ident, $target:ident, $kind:ident $(, $arg:ident : $ty:ty)? => $req:expr) => {
        pub(super) async fn $name(
            ProductQuery($target): ProductQuery<WorkspaceDocListRequest>,
            State(state): State<Arc<HttpApiState>>,
            auth: axum::extract::Extension<RequestIdentity>,
            Path($kind): Path<String>,
            $(Json($arg): Json<$ty>,)?
        ) -> Result<JsonResponse<http_response_type!($gw)>, ApiError> {
            let $kind = WorkspaceDocKind::parse(&$kind).map_err(ApiError::from_talos_error)?;
            gateway_http_handler!(@respond state, auth, $gw, $req)
        }
    };
}

workspace_doc_handler!(get_workspace_doc_handler, read_workspace_doc, target, kind => WorkspaceDocReadRequest {
    node_id: target.node_id,
    agent_id: target.agent_id,
    kind,
});

workspace_doc_handler!(put_workspace_doc_handler, write_workspace_doc, target, kind, request: DocUpdateRequest => WorkspaceDocWriteRequest {
    node_id: target.node_id,
    agent_id: target.agent_id,
    kind,
    content: request.content,
    expected_version: match request.base_version {
        ExpectedFileVersion::MustNotExist => None,
        ExpectedFileVersion::Match { version_token } => Some(version_token),
    },
});
