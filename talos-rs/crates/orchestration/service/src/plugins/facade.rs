//! Actor-authorized target routing; installation and credential I/O belong to the execution host.
use crate::{Actor, TalosService};
use agent_protocol::{PluginChange, PluginInstall, PluginUpdate};
use talos_error::TalosResult;
use talos_types::*;
impl TalosService {
    pub async fn list_plugin_sources(
        &self,
        actor: &Actor,
        mut request: PluginSourceListRequest,
    ) -> TalosResult<PluginSourceListResponse> {
        let node = request
            .node_id
            .take()
            .unwrap_or_else(|| LOCAL_COMPUTER_ID.to_owned());
        let environment = self.local_environment(actor, Some(&node)).await?;
        environment
            .list_plugin_sources(crate::access::environment_context(actor), request)
            .await
    }
    pub async fn add_plugin_source(
        &self,
        actor: &Actor,
        mut request: PluginSourceAddRequest,
    ) -> TalosResult<PluginSourceAddResponse> {
        let node = request
            .node_id
            .take()
            .unwrap_or_else(|| LOCAL_COMPUTER_ID.to_owned());
        let environment = self.local_environment(actor, Some(&node)).await?;
        environment
            .add_plugin_source(crate::access::environment_context(actor), request)
            .await
    }
    pub async fn refresh_plugin_source(
        &self,
        actor: &Actor,
        mut request: PluginSourceRefreshRequest,
    ) -> TalosResult<PluginSourceRefreshResponse> {
        let node = request
            .node_id
            .take()
            .unwrap_or_else(|| LOCAL_COMPUTER_ID.to_owned());
        let environment = self.local_environment(actor, Some(&node)).await?;
        environment
            .refresh_plugin_source(crate::access::environment_context(actor), request)
            .await
    }
    pub async fn remove_plugin_source(
        &self,
        actor: &Actor,
        mut request: PluginSourceRemoveRequest,
    ) -> TalosResult<PluginSourceRemoveResponse> {
        let node = request
            .node_id
            .take()
            .unwrap_or_else(|| LOCAL_COMPUTER_ID.to_owned());
        let environment = self.local_environment(actor, Some(&node)).await?;
        environment
            .remove_plugin_source(crate::access::environment_context(actor), request)
            .await
    }
    pub async fn search_plugins(
        &self,
        actor: &Actor,
        mut request: PluginSearchRequest,
    ) -> TalosResult<PluginSearchResponse> {
        let node = request
            .node_id
            .take()
            .unwrap_or_else(|| LOCAL_COMPUTER_ID.to_owned());
        let environment = self.local_environment(actor, Some(&node)).await?;
        environment
            .search_plugins(crate::access::environment_context(actor), request)
            .await
    }
    pub async fn list_plugins(
        &self,
        actor: &Actor,
        mut request: PluginListRequest,
    ) -> TalosResult<PluginListResponse> {
        let node = request
            .node_id
            .take()
            .unwrap_or_else(|| LOCAL_COMPUTER_ID.to_owned());
        let environment = self.local_environment(actor, Some(&node)).await?;
        environment
            .list_plugins(crate::access::environment_context(actor), request)
            .await
    }
    pub async fn read_plugin(
        &self,
        actor: &Actor,
        mut request: PluginReadRequest,
    ) -> TalosResult<PluginReadResponse> {
        let node = request
            .node_id
            .take()
            .unwrap_or_else(|| LOCAL_COMPUTER_ID.to_owned());
        let environment = self.local_environment(actor, Some(&node)).await?;
        environment
            .read_plugin(crate::access::environment_context(actor), request)
            .await
    }
    pub async fn install_plugin(
        &self,
        actor: &Actor,
        mut request: PluginInstallRequest,
    ) -> TalosResult<PluginInstallResponse> {
        let node = request
            .node_id
            .take()
            .unwrap_or_else(|| LOCAL_COMPUTER_ID.to_owned());
        let environment = self.local_environment(actor, Some(&node)).await?;
        let prepared = environment
            .prepare_plugin_change(
                crate::access::environment_context(actor),
                PluginChange::Install(request.clone()),
            )
            .await?;
        let result = async {
            let node = self.resolve_computer_node(actor, &node).await?;
            let environment = self.local_environment(actor, Some(&node)).await?;
            environment
                .install_plugin(
                    crate::access::environment_context(actor),
                    PluginInstall {
                        request,
                        preparation_id: prepared.preparation_id.clone(),
                    },
                )
                .await
        }
        .await;
        if result.is_err() {
            if let Err(error) = environment
                .cancel_plugin_change(crate::access::environment_context(actor), prepared)
                .await
            {
                talos_logging::report_error(&error);
            }
        }
        result
    }
    pub async fn update_plugin(
        &self,
        actor: &Actor,
        mut request: PluginUpdateRequest,
    ) -> TalosResult<PluginUpdateResponse> {
        let node = request
            .node_id
            .take()
            .unwrap_or_else(|| LOCAL_COMPUTER_ID.to_owned());
        let environment = self.local_environment(actor, Some(&node)).await?;
        let prepared = environment
            .prepare_plugin_change(
                crate::access::environment_context(actor),
                PluginChange::Update(request.clone()),
            )
            .await?;
        let result = async {
            let node = self.resolve_computer_node(actor, &node).await?;
            let environment = self.local_environment(actor, Some(&node)).await?;
            environment
                .update_plugin(
                    crate::access::environment_context(actor),
                    PluginUpdate {
                        request,
                        preparation_id: prepared.preparation_id.clone(),
                    },
                )
                .await
        }
        .await;
        if result.is_err() {
            if let Err(error) = environment
                .cancel_plugin_change(crate::access::environment_context(actor), prepared)
                .await
            {
                talos_logging::report_error(&error);
            }
        }
        result
    }
    pub async fn uninstall_plugin(
        &self,
        actor: &Actor,
        mut request: PluginUninstallRequest,
    ) -> TalosResult<PluginUninstallResponse> {
        let node = request
            .node_id
            .take()
            .unwrap_or_else(|| LOCAL_COMPUTER_ID.to_owned());
        let environment = self.local_environment(actor, Some(&node)).await?;
        environment
            .uninstall_plugin(crate::access::environment_context(actor), request)
            .await
    }
    pub async fn enable_plugin(
        &self,
        actor: &Actor,
        mut request: PluginEnableRequest,
    ) -> TalosResult<PluginEnableResponse> {
        let node = request
            .node_id
            .take()
            .unwrap_or_else(|| LOCAL_COMPUTER_ID.to_owned());
        let environment = self.local_environment(actor, Some(&node)).await?;
        environment
            .enable_plugin(crate::access::environment_context(actor), request)
            .await
    }
    pub async fn disable_plugin(
        &self,
        actor: &Actor,
        mut request: PluginDisableRequest,
    ) -> TalosResult<PluginDisableResponse> {
        let node = request
            .node_id
            .take()
            .unwrap_or_else(|| LOCAL_COMPUTER_ID.to_owned());
        let environment = self.local_environment(actor, Some(&node)).await?;
        environment
            .disable_plugin(crate::access::environment_context(actor), request)
            .await
    }
    /// Local Desktop IPC uses the same actor-authorized environment as browser settings.
    /// Neither the wire operation nor a request target may choose this capability.
    pub async fn open_desktop_browser(
        &self,
        actor: &Actor,
        local_alias: &str,
        computer_id: Option<&str>,
        node_id: Option<&str>,
    ) -> TalosResult<BrowserSnapshot> {
        let is_local = |target: &str| target == LOCAL_COMPUTER_ID || target == local_alias;
        if self.runtime_policy != RuntimePolicy::PersonalDesktop
            || actor.request_origin.is_remote()
            || local_alias.trim().is_empty()
            || node_id != Some(local_alias)
            || computer_id.is_some_and(|target| !is_local(target))
            || actor
                .selected_computer
                .as_deref()
                .is_some_and(|target| !is_local(target))
        {
            return Err(desktop_browser_required());
        }
        self.local_environment(actor, Some(LOCAL_COMPUTER_ID))
            .await?
            .browser(
                crate::access::environment_context(actor),
                BrowserRequest {
                    node_id: None,
                    operation: BrowserOperation::OpenLocal,
                },
            )
            .await
    }

    pub async fn browser(
        &self,
        actor: &Actor,
        mut request: BrowserRequest,
    ) -> TalosResult<BrowserSnapshot> {
        if matches!(request.operation, BrowserOperation::OpenLocal) {
            return Err(desktop_browser_required());
        }
        let node = request.node_id.take().ok_or_else(|| {
            TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Select a Computer for Browser settings.",
            )
        })?;
        let node = self.connect_selected_computer(actor, &node).await?;
        let environment = self.access.local_environment(actor, &node).await?;
        if matches!(
            request.operation,
            BrowserOperation::TakeControl { .. } | BrowserOperation::ReleaseControl { .. }
        ) {
            let snapshot = environment
                .browser(
                    crate::access::environment_context(actor),
                    BrowserRequest {
                        node_id: None,
                        operation: BrowserOperation::Read,
                    },
                )
                .await?;
            if let BrowserDisplayCapability::Unavailable { reason } = snapshot.display {
                return Err(TalosError::localized(
                    talos_error::ErrorLocalization::BrowserCapabilityUnavailable {
                        operation: if matches!(
                            request.operation,
                            BrowserOperation::TakeControl { .. }
                        ) {
                            talos_error::BrowserCapabilityOperation::TakeControl
                        } else {
                            talos_error::BrowserCapabilityOperation::ReleaseControl
                        },
                        reason: reason.into(),
                    },
                ));
            }
        }
        environment
            .browser(crate::access::environment_context(actor), request)
            .await
    }

    pub async fn list_mcp_servers(
        &self,
        actor: &Actor,
        mut request: McpServerListRequest,
    ) -> TalosResult<McpServerListResponse> {
        let node = request
            .node_id
            .take()
            .unwrap_or_else(|| LOCAL_COMPUTER_ID.to_owned());
        let environment = self.local_environment(actor, Some(&node)).await?;
        environment
            .list_mcp_servers(crate::access::environment_context(actor), request)
            .await
    }
    pub async fn read_mcp_authentication(
        &self,
        actor: &Actor,
        mut request: McpAuthenticationReadRequest,
    ) -> TalosResult<McpAuthenticationResponse> {
        let node = request
            .node_id
            .take()
            .unwrap_or_else(|| LOCAL_COMPUTER_ID.to_owned());
        let environment = self.local_environment(actor, Some(&node)).await?;
        environment
            .read_mcp_authentication(crate::access::environment_context(actor), request)
            .await
    }
    pub async fn update_mcp_credentials(
        &self,
        actor: &Actor,
        mut request: McpCredentialsUpdateRequest,
    ) -> TalosResult<McpAuthenticationResponse> {
        let node = request
            .node_id
            .take()
            .unwrap_or_else(|| LOCAL_COMPUTER_ID.to_owned());
        let environment = self.local_environment(actor, Some(&node)).await?;
        environment
            .update_mcp_credentials(crate::access::environment_context(actor), request)
            .await
    }
    pub async fn import_mcp_server(
        &self,
        actor: &Actor,
        mut request: McpServerImportRequest,
    ) -> TalosResult<PluginInstallResponse> {
        let node = request
            .node_id
            .take()
            .unwrap_or_else(|| LOCAL_COMPUTER_ID.to_owned());
        let environment = self.local_environment(actor, Some(&node)).await?;
        environment
            .import_mcp_server(crate::access::environment_context(actor), request)
            .await
    }
}

fn desktop_browser_required() -> TalosError {
    TalosError::localized(
        talos_error::ErrorLocalization::BrowserCapabilityUnavailable {
            operation: talos_error::BrowserCapabilityOperation::OpenLocal,
            reason: talos_error::BrowserCapabilityReason::ClientMismatch,
        },
    )
}
