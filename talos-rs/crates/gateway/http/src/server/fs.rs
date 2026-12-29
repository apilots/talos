use std::sync::Arc;

use axum::{extract::State, Json};
use talos_types::{GitWorktreeRequest, GitWorktreeResponse};

use super::access::LocalCaller;
use super::errors::{api_success, ApiError, JsonResponse};
use super::state::HttpApiState;

gateway_http_handlers! {
    product_query pub(super) read_directory_handler => read_fs_directory;
    product_json pub(super) create_directory_handler => create_fs_directory;
    json pub(super) read_git_checkout_handler => read_git_checkout;
    product_json pub(super) list_git_worktree_inventory_handler => list_git_worktree_inventory;
    product_json pub(super) remove_git_worktree_inventory_handler => remove_git_worktree_inventory;
}

pub(super) async fn manage_git_worktree_handler(
    State(state): State<Arc<HttpApiState>>,
    caller: LocalCaller,
    Json(request): Json<GitWorktreeRequest>,
) -> Result<JsonResponse<GitWorktreeResponse>, ApiError> {
    match caller {
        LocalCaller::User(actor) => state.gateway.manage_git_worktree(&actor, request).await,
        LocalCaller::System { host_id } => {
            state
                .gateway
                .manage_system_worktree(&host_id, request)
                .await
        }
    }
    .map(api_success)
    .map_err(ApiError::from_talos_error)
}
