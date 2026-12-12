use super::product_scope::ProductQuery;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::response::Json;

use talos_auth::RequestIdentity;
use talos_types::WorkspaceDocKind;
use talos_types::{
    DocUpdateRequest, ExpectedFileVersion, WorkspaceDocListRequest, WorkspaceDocReadRequest,
    WorkspaceDocReadResponse, WorkspaceDocWriteRequest, WorkspaceDocWriteResponse,
};

use super::errors::{ApiError, JsonResponse};
use super::state::HttpApiState;

gateway_http_handlers! {
    product_query_first pub(super) workspace_info_handler => workspace_info;
    product_query_first pub(super) list_workspace_docs_handler => list_workspace_docs;
}

pub(super) async fn get_workspace_doc_handler(
    ProductQuery(target): ProductQuery<WorkspaceDocListRequest>,
    State(state): State<Arc<HttpApiState>>,
    auth: axum::extract::Extension<RequestIdentity>,
    Path(kind): Path<String>,
) -> Result<JsonResponse<WorkspaceDocReadResponse>, ApiError> {
    let kind = WorkspaceDocKind::parse(&kind).map_err(ApiError::from_talos_error)?;
    let request = WorkspaceDocReadRequest {
        node_id: target.node_id,
        agent_id: target.agent_id,
        kind,
    };
    gateway_http_handler!(@respond state, auth, read_workspace_doc, request)
}

pub(super) async fn put_workspace_doc_handler(
    ProductQuery(target): ProductQuery<WorkspaceDocListRequest>,
    State(state): State<Arc<HttpApiState>>,
    auth: axum::extract::Extension<RequestIdentity>,
    Path(kind): Path<String>,
    Json(request): Json<DocUpdateRequest>,
) -> Result<JsonResponse<WorkspaceDocWriteResponse>, ApiError> {
    let kind = WorkspaceDocKind::parse(&kind).map_err(ApiError::from_talos_error)?;
    let request = WorkspaceDocWriteRequest {
        node_id: target.node_id,
        agent_id: target.agent_id,
        kind,
        content: request.content,
        expected_version: expected_file_version_token(request.base_version),
    };
    gateway_http_handler!(@respond state, auth, write_workspace_doc, request)
}

fn expected_file_version_token(value: ExpectedFileVersion) -> Option<String> {
    match value {
        ExpectedFileVersion::MustNotExist => None,
        ExpectedFileVersion::Match { version_token } => Some(version_token),
    }
}
