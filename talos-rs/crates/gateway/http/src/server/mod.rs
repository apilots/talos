#[macro_use]
mod handler_macros;
mod access;
mod app_request;
mod auth;
mod auth_session;
mod automation;
mod computers;
mod errors;

mod agents;
mod artifacts;
pub mod computer_routing;
mod desktop;
#[cfg(test)]
#[path = "error_contract_tests.rs"]
mod error_contract_tests;
mod events;
mod file_preview;
mod files;
mod fs;
mod lifecycle;
mod mcp_oauth;
mod memory_files;
mod message_queue;
mod messages;
mod misc;
mod plugin;
mod profile;
mod projects;
pub mod remote_auth;
mod remote_ingress;
mod remote_ingress_guards;
mod remote_product;
mod request_scope;
mod sessions;
mod skills;
mod state;
mod trajectory;
mod user_profile;
mod workspace_docs;

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::DefaultBodyLimit;
use axum::middleware::{self};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post, put};
use axum::Router;
use tokio_util::sync::CancellationToken;
use tower_http::cors::CorsLayer;
use tower_http::services::{ServeDir, ServeFile};
use tracing::{error, info};

pub use self::auth::SystemToken;
use self::auth::{auth_middleware, lifecycle_gate_middleware};
use self::auth_session::{
    cancel_cloud_login_handler, cloud_login_status_handler, start_cloud_login_handler,
};
use self::events::{
    get_active_turn_handler, recover_timeline_handler, subscribe_timeline_events_handler,
};
use self::files::{
    delete_file_handler, list_files_handler, read_file_content_handler, read_file_handler,
    update_file_handler, upload_file_handler,
};
use self::fs::{create_directory_handler, read_directory_handler};
pub use self::lifecycle::{ServerLifecycle, ServerLifecycleState};
use self::memory_files::{
    get_memory_file_handler, get_memory_handler, list_memory_entries_handler,
    list_memory_files_handler, put_memory_file_handler, search_memory_files_handler,
};
use self::message_queue::{
    add_queued_message_handler, delete_queued_message_handler, list_message_queue_handler,
    reorder_message_queue_handler, start_queued_message_handler, update_queued_message_handler,
};
use self::messages::{
    interrupt_turn_handler, retry_turn_handler, start_turn_handler, submit_turn_input_handler,
    withdraw_turn_input_handler,
};
use self::misc::{
    get_config_handler, get_llm_handler, health_handler, list_models_handler, put_config_handler,
    put_llm_handler, reload_config_handler, shutdown_signal,
};
use self::plugin::{
    add_plugin_source_handler, browser_handler, import_mcp_server_handler,
    list_mcp_servers_handler, list_plugin_sources_handler, read_mcp_authentication_handler,
    refresh_plugin_source_handler, remove_plugin_source_handler, start_mcp_authentication_handler,
    update_mcp_credentials_handler,
};
use self::profile::read_profile_handler;
use self::projects::{
    create_project_handler, delete_project_handler, get_project_handler, list_projects_handler,
    patch_project_handler,
};
use self::sessions::{
    clear_session_handler, close_session_handler, compact_session_handler, count_sessions_handler,
    delete_session_handler, fork_session_handler, get_session_handler, get_session_history_handler,
    list_sessions_handler, patch_session_handler, rebuild_session_view_handler,
    send_session_message_handler, session_activity_handler, session_side_chat_handler,
    session_subagents_handler,
};
use self::skills::list_skills_handler;
use self::state::HttpApiState;
use self::user_profile::{current_user_handler, logout_handler};
use self::workspace_docs::{
    get_workspace_doc_handler, list_workspace_docs_handler, put_workspace_doc_handler,
    workspace_info_handler,
};
use errors::ApiError;
use talos_auth::AuthService;
use talos_error::{ErrorCode, TalosResult};
use talos_gateway::Gateway;
#[cfg(test)]
use talos_service::TalosService;
#[cfg(test)]
use talos_service::TimelineEventService;
use talos_types::TalosConfig;

/// HTTP Server for the Talos Gateway.
pub struct HttpServer {
    gateway: Arc<Gateway>,
    #[cfg(test)]
    service: Arc<TalosService>,
    #[cfg(test)]
    event_service: Arc<TimelineEventService>,
    auth_service: Arc<dyn AuthService>,
    base_config: TalosConfig,
    host: String,
    port: u16,
    auth_disabled: bool,
    webui_dir: Option<PathBuf>,
    lifecycle: Arc<ServerLifecycle>,
    computer_router: Option<Arc<dyn computer_routing::ProductRequestRouter>>,
    extra_routes: Router,
}

impl HttpServer {
    /// Create a new HTTP server instance.
    pub fn new(
        gateway: Arc<Gateway>,
        #[cfg(test)] service: Arc<TalosService>,
        #[cfg(test)] event_service: Arc<TimelineEventService>,
        auth_service: Arc<dyn AuthService>,
        base_config: TalosConfig,
        host: impl Into<String>,
        port: u16,
    ) -> Self {
        Self {
            gateway,
            #[cfg(test)]
            service,
            #[cfg(test)]
            event_service,
            auth_service,
            base_config,
            host: host.into(),
            port,
            auth_disabled: false,
            webui_dir: None,
            lifecycle: Arc::new(ServerLifecycle::new()),
            computer_router: None,
            extra_routes: Router::new(),
        }
    }

    /// Attach product routing at the HTTP boundary without importing a Relay implementation.
    #[must_use]
    pub fn with_computer_router(
        mut self,
        router: Arc<dyn computer_routing::ProductRequestRouter>,
    ) -> Self {
        self.computer_router = Some(router);
        self
    }

    /// Compose optional transport routes on the existing product listener.
    #[must_use]
    pub fn with_routes(mut self, routes: Router) -> Self {
        self.extra_routes = routes;
        self
    }

    /// Disable auth checks for local mock mode.
    pub fn with_auth_disabled(mut self, disabled: bool) -> Self {
        self.auth_disabled = disabled;
        self
    }

    /// Serve the compiled WebUI from the HTTP server root.
    pub fn with_webui_dir(mut self, webui_dir: impl Into<PathBuf>) -> Self {
        self.webui_dir = Some(webui_dir.into());
        self
    }

    pub fn lifecycle(&self) -> Arc<ServerLifecycle> {
        self.lifecycle.clone()
    }

    /// Start the HTTP server.
    pub async fn run(&self) -> TalosResult<()> {
        let shutdown = CancellationToken::new();
        let signal_shutdown = shutdown.clone();
        let signal_task = tokio::spawn(async move {
            shutdown_signal().await;
            signal_shutdown.cancel();
        });
        let result = self.run_with_shutdown(shutdown).await;
        signal_task.abort();
        result
    }

    fn client_routes() -> Router<Arc<HttpApiState>> {
        Router::new()
            .route(
                "/v1/git/worktree/manage",
                post(fs::manage_git_worktree_handler),
            )
            .route("/v1/app/request", post(app_request::dispatch))
            .route(
                "/v1/artifacts",
                get(artifacts::list_artifacts_handler)
                    .post(artifacts::publish_artifact_handler)
                    .layer(DefaultBodyLimit::disable()),
            )
            .route("/v1/files/:file_id/content", get(read_file_content_handler))
    }

    fn computer_routes() -> Router<Arc<HttpApiState>> {
        Self::client_routes()
            .route("/health", get(health_handler))
            .route("/v1/file-previews", post(file_preview::prepare))
            .route("/v1/file-previews/read", post(file_preview::read))
            .route("/v1/file-previews/close", post(file_preview::close))
            .route("/v1/models", get(list_models_handler))
            .route("/v1/auth/logout", post(logout_handler))
            .route("/v1/auth/login/start", post(start_cloud_login_handler))
            .route("/v1/auth/login/status", get(cloud_login_status_handler))
            .route("/v1/auth/login/cancel", post(cancel_cloud_login_handler))
            .route("/v1/user", get(current_user_handler))
            .route("/v1/profile", get(read_profile_handler))
            .route("/v1/llm", get(get_llm_handler).put(put_llm_handler))
            .route("/v1/config/:path", get(get_config_handler))
            .route("/v1/config", put(put_config_handler))
            .route("/v1/config/reload", post(reload_config_handler))
            .route(
                "/v1/fs/directory",
                get(read_directory_handler).post(create_directory_handler),
            )
            .route("/v1/git/checkout/read", post(fs::read_git_checkout_handler))
            .route(
                "/v1/git/worktree/inventory/list",
                post(fs::list_git_worktree_inventory_handler),
            )
            .route(
                "/v1/git/worktree/inventory/remove",
                post(fs::remove_git_worktree_inventory_handler),
            )
            .merge(computers::routes())
            .merge(agents::routes())
            .route(
                "/v1/trajectory/capabilities",
                get(trajectory::trajectory_capabilities),
            )
            .route(
                "/v1/trajectory/turn/read",
                post(trajectory::read_turn_trajectory),
            )
            .route(
                "/v1/trajectory/request/read",
                post(trajectory::read_request_trajectory),
            )
            .route(
                "/v1/trajectory/tool/read",
                post(trajectory::read_tool_trajectory),
            )
            .route(
                "/v1/trajectory/payload/read",
                post(trajectory::read_trajectory_payload),
            )
            .route("/v1/session/count", get(count_sessions_handler))
            .route("/v1/sessions", get(list_sessions_handler))
            .route(
                "/v1/projects",
                get(list_projects_handler).post(create_project_handler),
            )
            .route(
                "/v1/projects/:project_id",
                get(get_project_handler)
                    .patch(patch_project_handler)
                    .delete(delete_project_handler),
            )
            .route(
                "/v1/files",
                get(list_files_handler)
                    .post(upload_file_handler)
                    .layer(DefaultBodyLimit::disable()),
            )
            .route(
                "/v1/files/:file_id",
                get(read_file_handler)
                    .patch(update_file_handler)
                    .delete(delete_file_handler),
            )
            .route("/v1/memory/files", get(list_memory_files_handler))
            .route(
                "/v1/memory/files/:date",
                get(get_memory_file_handler).put(put_memory_file_handler),
            )
            .route("/v1/memory/entries", get(list_memory_entries_handler))
            .route("/v1/memory/search", get(search_memory_files_handler))
            .route("/v1/memory/entries/:memory_id", get(get_memory_handler))
            .route("/v1/workspace/info", get(workspace_info_handler))
            .route("/v1/workspace/docs", get(list_workspace_docs_handler))
            .route(
                "/v1/plugin/sources",
                get(list_plugin_sources_handler).post(add_plugin_source_handler),
            )
            .route(
                "/v1/plugin/sources/refresh",
                post(refresh_plugin_source_handler),
            )
            .route(
                "/v1/plugin/sources/remove",
                post(remove_plugin_source_handler),
            )
            .merge(plugin::rpc_routes())
            .route("/v1/mcp/oauth/callback", get(mcp_oauth::callback_handler))
            .route("/v1/browser", post(browser_handler))
            .route("/v1/desktop/open", post(desktop::open))
            .route("/v1/desktop/stream", get(desktop::stream))
            .route("/v1/mcp/servers", get(list_mcp_servers_handler))
            .route("/v1/mcp/servers/import", post(import_mcp_server_handler))
            .route(
                "/v1/mcp/servers/auth/start",
                post(start_mcp_authentication_handler),
            )
            .route(
                "/v1/mcp/servers/auth/read",
                post(read_mcp_authentication_handler),
            )
            .route(
                "/v1/mcp/servers/credentials",
                put(update_mcp_credentials_handler),
            )
            .route("/v1/skills", get(list_skills_handler))
            .merge(skills::rpc_routes())
            .route(
                "/v1/workspace/docs/:kind",
                get(get_workspace_doc_handler).put(put_workspace_doc_handler),
            )
            .route(
                "/v1/sessions/:session_id",
                get(get_session_handler)
                    .patch(patch_session_handler)
                    .delete(delete_session_handler),
            )
            .route(
                "/v1/sessions/:session_id/events",
                get(subscribe_timeline_events_handler),
            )
            .route(
                "/v1/sessions/:session_id/activity",
                post(session_activity_handler),
            )
            .route(
                "/v1/sessions/:session_id/side-chat",
                post(session_side_chat_handler),
            )
            .route(
                "/v1/sessions/:session_id/subagents",
                get(session_subagents_handler),
            )
            .route(
                "/v1/sessions/:session_id/history",
                get(get_session_history_handler),
            )
            .route(
                "/v1/sessions/:session_id/timeline/recovery",
                get(recover_timeline_handler),
            )
            .route(
                "/v1/sessions/:session_id/active-turn",
                get(get_active_turn_handler),
            )
            .route(
                "/v1/sessions/:session_id/close",
                post(close_session_handler),
            )
            .route(
                "/v1/sessions/:session_id/compact",
                post(compact_session_handler),
            )
            .route(
                "/v1/sessions/:session_id/clear",
                post(clear_session_handler),
            )
            .route(
                "/v1/sessions/:session_id/send",
                post(send_session_message_handler),
            )
            .route("/v1/sessions/:session_id/fork", post(fork_session_handler))
            .route(
                "/v1/sessions/:session_id/rebuild-view",
                post(rebuild_session_view_handler),
            )
            .route("/v1/turns/start", post(start_turn_handler))
            .route("/v1/turns/retry", post(retry_turn_handler))
            .route("/v1/turns/interrupt", post(interrupt_turn_handler))
            .route("/v1/turns/input", post(submit_turn_input_handler))
            .route(
                "/v1/turns/input/withdraw",
                post(withdraw_turn_input_handler),
            )
            .route("/v1/message-queue/add", post(add_queued_message_handler))
            .route(
                "/v1/automation/read",
                post(automation::session_automation_handler),
            )
            .route(
                "/v1/automation/execute",
                post(automation::execute_automation_handler),
            )
            .route(
                "/v1/automation/list",
                post(automation::list_automation_handler),
            )
            .route(
                "/v1/automation/command-catalog",
                post(automation::automation_command_catalog_handler),
            )
            .route(
                "/v1/automation/resolve-command",
                post(automation::resolve_automation_command_handler),
            )
            .route(
                "/v1/builtin-job/list",
                post(automation::list_builtin_jobs_handler),
            )
            .route(
                "/v1/builtin-job/control",
                post(automation::control_builtin_job_handler),
            )
            .route("/v1/message-queue/list", post(list_message_queue_handler))
            .route(
                "/v1/message-queue/update",
                post(update_queued_message_handler),
            )
            .route(
                "/v1/message-queue/delete",
                post(delete_queued_message_handler),
            )
            .route(
                "/v1/message-queue/reorder",
                post(reorder_message_queue_handler),
            )
            .route(
                "/v1/message-queue/start",
                post(start_queued_message_handler),
            )
            .route("/v1/*path", any(api_not_found_handler))
            .method_not_allowed_fallback(api_method_not_allowed_handler)
    }

    /// Build the original product handlers for in-process dispatch without opening a listener.
    pub fn router(&self) -> Router {
        self.build_router(false)
    }

    fn build_router(&self, local: bool) -> Router {
        let mut state = HttpApiState::new(
            self.gateway.clone(),
            #[cfg(test)]
            self.service.clone(),
            #[cfg(test)]
            self.event_service.clone(),
            self.base_config.clone(),
            self.auth_service.clone(),
            self.auth_disabled,
            self.lifecycle.clone(),
        );
        state.computer_router = self.computer_router.clone();
        let state = Arc::new(state);

        let routes = if local {
            Self::client_routes().with_state(state.clone())
        } else {
            Self::computer_routes()
                .with_state(state.clone())
                .merge(self.extra_routes.clone())
        };
        let mut app = routes
            .layer(middleware::from_fn_with_state(
                state.clone(),
                computer_routing::route_computer_request,
            ))
            .layer(middleware::from_fn(errors::normalize_extractor_rejection))
            .layer(middleware::from_fn_with_state(
                state.clone(),
                lifecycle_gate_middleware,
            ))
            .layer(middleware::from_fn_with_state(
                state.clone(),
                auth_middleware,
            ));
        if local {
            return app.layer(axum::Extension(auth::LocalAttachment));
        }
        app = app
            .layer(CorsLayer::permissive())
            .layer(middleware::from_fn_with_state(
                state,
                file_preview::resource_delivery,
            ));

        if let Some(webui_dir) = self.webui_dir.as_ref() {
            app = app.fallback_service(
                ServeDir::new(webui_dir).fallback(ServeFile::new(webui_dir.join("index.html"))),
            );
        }

        app
    }

    pub async fn run_with_shutdown(&self, shutdown: CancellationToken) -> TalosResult<()> {
        info!("Starting HTTP server on {}:{}", self.host, self.port);
        let app = self.router();
        let listener = tokio::net::TcpListener::bind(self.listen_addr())
            .await
            .map_err(|e| {
                error!("Failed to bind to {}:{}: {}", self.host, self.port, e);
                talos_error::TalosError::new(
                    talos_error::ErrorCode::ServiceUnavailable,
                    e.to_string(),
                )
            })?;

        info!("HTTP server listening on {}:{}", self.host, self.port);

        let serve_result = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                shutdown.cancelled().await;
            })
            .await
            .map_err(|e| {
                error!("Server error: {}", e);
                talos_error::TalosError::new(
                    talos_error::ErrorCode::ServiceUnavailable,
                    e.to_string(),
                )
            });

        serve_result
    }

    fn listen_addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

async fn api_not_found_handler() -> Response {
    ApiError::new(ErrorCode::ResourceNotFound).into_response()
}

async fn api_method_not_allowed_handler() -> Response {
    ApiError::new(ErrorCode::InvalidRequest).into_response()
}

#[cfg(test)]
#[path = "server_tests.rs"]
mod tests;

pub use file_preview::PersonalPreviewRoute;
