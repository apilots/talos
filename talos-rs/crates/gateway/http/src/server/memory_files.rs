use super::product_scope::ProductQuery;
use std::sync::Arc;

use axum::extract::State;
use serde::Deserialize;

use talos_auth::RequestIdentity;
use talos_error::TalosError;
use talos_types::{MemoryKind, MemorySearchRequest, MemorySearchResponse};

use super::errors::{ApiError, JsonResponse};
use super::state::HttpApiState;

gateway_http_handlers! {
    product_query pub(super) list_memory_files_handler => list_memory_files;
    path_product_query pub(super) get_memory_file_handler => read_memory_file [date];
    path_product_json_match pub(super) put_memory_file_handler => write_memory_file [date];
    path_product_query pub(super) get_memory_handler => get_memory [memory_id];
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct MemorySearchHttpQuery {
    #[serde(default)]
    node_id: Option<String>,
    query: String,
    #[serde(default)]
    limit: Option<u32>,
    #[serde(default)]
    kinds: Option<String>,
    #[serde(default)]
    since_at: Option<i64>,
    #[serde(default)]
    until_at: Option<i64>,
}

impl super::product_scope::ScopedRequest for MemorySearchHttpQuery {
    fn bind(
        mut self,
        scope: &super::product_routing::SelectedComputer,
    ) -> talos_error::TalosResult<Self> {
        self.node_id = talos_types::WorkspaceInfoRequest {
            node_id: self.node_id,
        }
        .bind(scope)?
        .node_id;
        Ok(self)
    }
}

pub(super) async fn search_memory_files_handler(
    State(state): State<Arc<HttpApiState>>,
    auth: axum::extract::Extension<RequestIdentity>,
    ProductQuery(query): ProductQuery<MemorySearchHttpQuery>,
) -> Result<JsonResponse<MemorySearchResponse>, ApiError> {
    let request = MemorySearchRequest {
        node_id: query.node_id,
        query: query.query,
        limit: query.limit,
        kinds: query
            .kinds
            .map(|value| parse_memory_kinds(&value))
            .transpose()?,
        since_at: query.since_at,
        until_at: query.until_at,
    };
    gateway_http_handler!(@respond state, auth, search_memory, request)
}

fn parse_memory_kinds(value: &str) -> Result<Vec<MemoryKind>, ApiError> {
    value
        .split(',')
        .map(|kind| match kind {
            "preference" => Ok(MemoryKind::Preference),
            "fact" => Ok(MemoryKind::Fact),
            "decision" => Ok(MemoryKind::Decision),
            "task" => Ok(MemoryKind::Task),
            "episode" => Ok(MemoryKind::Episode),
            _ => Err(ApiError::from_talos_error(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                format!("unknown memory kind: {kind}"),
            ))),
        })
        .collect()
}
