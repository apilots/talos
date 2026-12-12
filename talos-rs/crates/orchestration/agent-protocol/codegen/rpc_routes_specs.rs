#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StreamDir {
    Unary,
    BidiStreaming,
    ServerStreaming,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ReqMode {
    Unary,
    Streaming,
    ControlUnary,
    ControlStreaming,
}

impl ReqMode {
    pub fn as_ident(self) -> &'static str {
        match self {
            Self::Unary => "Unary",
            Self::Streaming => "Streaming",
            Self::ControlUnary => "ControlUnary",
            Self::ControlStreaming => "ControlStreaming",
        }
    }

    pub fn is_control(self) -> bool {
        matches!(self, Self::ControlUnary | Self::ControlStreaming)
    }

    pub fn matches_stream(self, stream: StreamDir) -> bool {
        match stream {
            StreamDir::Unary => matches!(self, Self::Unary | Self::ControlUnary),
            StreamDir::BidiStreaming => matches!(self, Self::Streaming | Self::ControlStreaming),
            StreamDir::ServerStreaming => matches!(self, Self::Streaming | Self::ControlStreaming),
        }
    }
}

#[derive(Clone, Copy)]
pub enum TimeoutSpec {
    Secs(u64),
    Ms(u64),
    Expr(&'static str),
}

#[derive(Clone, Copy)]
pub enum EnvFlavor {
    Standard {
        types: Option<(&'static str, &'static str)>,
        enc_params: &'static str,
        dec_params: &'static str,
        enc_result: &'static str,
        dec_result: &'static str,
        reserve: &'static str,
    },
    Custom,
}

pub struct RpcSpec {
    pub proto_method: &'static str,
    pub timeout: TimeoutSpec,
    pub mode: ReqMode,
    pub capability: &'static str,
    pub flavor: EnvFlavor,
}

impl RpcSpec {
    const fn standard(
        proto_method: &'static str,
        timeout_secs: u64,
        capability: &'static str,
    ) -> Self {
        Self {
            proto_method,
            timeout: TimeoutSpec::Secs(timeout_secs),
            mode: ReqMode::Unary,
            capability,
            flavor: EnvFlavor::Standard {
                types: None,
                enc_params: "",
                dec_params: "",
                enc_result: "",
                dec_result: "",
                reserve: "",
            },
        }
    }

    const fn types(mut self, params: &'static str, result: &'static str) -> Self {
        if let EnvFlavor::Standard { types, .. } = &mut self.flavor {
            *types = Some((params, result));
        }
        self
    }

    const fn codecs(
        mut self,
        enc_params: &'static str,
        dec_params: &'static str,
        enc_result: &'static str,
        dec_result: &'static str,
    ) -> Self {
        if let EnvFlavor::Standard {
            enc_params: ep,
            dec_params: dp,
            enc_result: er,
            dec_result: dr,
            ..
        } = &mut self.flavor
        {
            *ep = enc_params;
            *dp = dec_params;
            *er = enc_result;
            *dr = dec_result;
        }
        self
    }

    const fn reserve(mut self, expr: &'static str) -> Self {
        if let EnvFlavor::Standard { reserve, .. } = &mut self.flavor {
            *reserve = expr;
        }
        self
    }

    const fn custom(
        proto_method: &'static str,
        timeout: TimeoutSpec,
        capability: &'static str,
        mode: ReqMode,
    ) -> Self {
        Self {
            proto_method,
            timeout,
            capability,
            mode,
            flavor: EnvFlavor::Custom,
        }
    }
}

#[rustfmt::skip]
pub const HARNESS_RPCS: &[RpcSpec] = &[
    RpcSpec::custom("ForkSessionHistory", TimeoutSpec::Secs(300), "resources", ReqMode::Unary),
    RpcSpec::custom("ReadSessionEvents", TimeoutSpec::Secs(10), "resources", ReqMode::Unary),
    RpcSpec::custom("ReadExecutionPayload", TimeoutSpec::Secs(10), "resources", ReqMode::Unary),
    RpcSpec::custom("SetRegistrationAdmission", TimeoutSpec::Secs(10), "resources", ReqMode::ControlUnary),
    RpcSpec::custom("ReadSessionExecutionState", TimeoutSpec::Secs(10), "resources", ReqMode::Unary),
    RpcSpec::custom("Start", TimeoutSpec::Ms(0), "harness", ReqMode::Streaming),
    RpcSpec::custom("SubmitInput", TimeoutSpec::Ms(0), "harness", ReqMode::ControlStreaming),
    RpcSpec::custom("Interrupt", TimeoutSpec::Secs(30), "harness", ReqMode::ControlUnary),
    RpcSpec::custom("CompactSession", TimeoutSpec::Ms(0), "harness", ReqMode::Streaming),
    RpcSpec::custom("ClearSession", TimeoutSpec::Secs(30), "harness", ReqMode::Unary),
    RpcSpec::custom("RetireSession", TimeoutSpec::Secs(30), "harness", ReqMode::Unary),
    RpcSpec::custom("CloseSession", TimeoutSpec::Secs(30), "harness", ReqMode::Unary),
    RpcSpec::custom("ReadWorkspaceMemory", TimeoutSpec::Secs(10), "harness", ReqMode::Unary),
    RpcSpec::custom("UpdateWorkspaceMemory", TimeoutSpec::Secs(10), "harness", ReqMode::Unary),
    RpcSpec::custom("GenerateSessionTitle", TimeoutSpec::Secs(300), "harness", ReqMode::Unary),
    RpcSpec::custom("FormDreamMemory", TimeoutSpec::Ms(300_000), "harness", ReqMode::Streaming),
    RpcSpec::custom("Shutdown", TimeoutSpec::Expr("|request: &agent_pb::ShutdownRequest| std::time::Duration::from_millis(request.params.as_ref().map_or(0, |params| params.timeout_ms)).saturating_add(std::time::Duration::from_secs(30))"), "harness", ReqMode::ControlUnary),
];

#[rustfmt::skip]
pub const TALOS_RPCS: &[RpcSpec] = &[
    RpcSpec::custom("SubmitRequest", TimeoutSpec::Expr("|request: &agent_pb::TalosRequest| agent_protocol::submit_request_timeout(request).unwrap_or(std::time::Duration::from_secs(10))"), "talos", ReqMode::Unary),
];

#[rustfmt::skip]
pub const ENV_RPCS: &[RpcSpec] = &[
    RpcSpec::standard("ListAgentDefinitions", 10, "environment"),
    RpcSpec::standard("ReadAgentDefinition", 10, "environment"),
    RpcSpec::standard("CreateAgentDefinition", 10, "environment"),
    RpcSpec::standard("UpdateAgentDefinition", 10, "environment"),
    RpcSpec::standard("DeleteAgentDefinition", 10, "environment"),
    RpcSpec::standard("DesktopOpen", 10, "desktop"),
    RpcSpec::standard("AddPluginSource", 60, "plugins"),
    RpcSpec::standard("RefreshPluginSource", 60, "plugins"),
    RpcSpec::standard("RemovePluginSource", 10, "plugins"),
    RpcSpec::standard("SearchPlugins", 60, "plugins"),
    RpcSpec::standard("PreparePluginChange", 600, "plugins").types("agent_protocol::WorkerPluginChange", "agent_protocol::WorkerPluginPrepared"),
    RpcSpec::standard("CancelPluginChange", 10, "plugins").types("agent_protocol::WorkerPluginPrepared", "()"),
    RpcSpec::standard("InstallPlugin", 300, "plugins").types("agent_protocol::WorkerPluginInstall", "talos_types::PluginInstallResponse"),
    RpcSpec::standard("UpdatePlugin", 300, "plugins").types("agent_protocol::WorkerPluginUpdate", "talos_types::PluginUpdateResponse"),
    RpcSpec::standard("UninstallPlugin", 10, "plugins"),
    RpcSpec::standard("EnablePlugin", 10, "plugins"),
    RpcSpec::standard("DisablePlugin", 10, "plugins"),
    RpcSpec::standard("ListMcpServers", 10, "plugins"),
    RpcSpec::standard("ReadMcpAuthentication", 10, "plugins"),
    RpcSpec::standard("UpdateMcpCredentials", 10, "plugins"),
    RpcSpec::standard("ImportMcpServer", 10, "plugins"),
    RpcSpec::standard("StartMcpAuthentication", 60, "plugins").types("agent_protocol::McpAuthenticationStartParams", "talos_types::McpAuthenticationStartResponse").codecs("encode_start_mcp_authentication_command", "decode_start_mcp_authentication_command", "", ""),
    RpcSpec::standard("CompleteMcpAuthentication", 60, "plugins").types("agent_protocol::McpAuthenticationCallbackParams", "talos_types::McpAuthenticationResponse"),
    RpcSpec::standard("GetConfig", 10, "config").types("talos_types::ConfigGetRequest", "talos_types::ConfigResponse")
        .codecs("", "", "encode_config_result", "decode_config_result"),
    RpcSpec::standard("UpdateConfig", 10, "config").types("talos_types::ConfigUpdateRequest", "talos_types::ConfigResponse")
        .codecs("", "", "encode_config_result", "decode_config_result")
        .reserve("|params: &talos_types::ConfigUpdateRequest| params.value.requires_runtime_reload()"),
    RpcSpec::standard("DeleteConfig", 10, "config")
        .reserve("|_: &talos_types::ConfigDeleteRequest| true"),
    RpcSpec::standard("ReloadConfig", 10, "config").types("talos_types::ConfigReloadRequest", "talos_types::ConfigReloadResponse")
        .reserve("|_: &talos_types::ConfigReloadRequest| true"),
    RpcSpec::standard("ListMemoryFiles", 10, "memory"),
    RpcSpec::standard("ReadMemoryFile", 10, "memory").types("talos_types::MemoryFileReadRequest", "talos_types::MemoryFileReadResponse"),
    RpcSpec::standard("WriteMemoryFile", 10, "memory").types("talos_types::MemoryFileWriteRequest", "talos_types::MemoryFileWriteResponse"),
    RpcSpec::standard("SearchMemory", 10, "memory"),
    RpcSpec::standard("GetMemory", 10, "memory").types("talos_types::MemoryGetRequest", "talos_types::MemoryGetResponse"),
    RpcSpec::standard("ListWorkspaceDocs", 10, "environment").types("talos_types::WorkspaceDocListRequest", "talos_types::WorkspaceDocListResponse"),
    RpcSpec::standard("ReadWorkspaceDoc", 10, "environment").types("talos_types::WorkspaceDocReadRequest", "talos_types::WorkspaceDocReadResponse"),
    RpcSpec::standard("WriteWorkspaceDoc", 10, "environment").types("talos_types::WorkspaceDocWriteRequest", "talos_types::WorkspaceDocWriteResponse"),
    RpcSpec::custom("GetWorkspaceInfo", TimeoutSpec::Secs(10), "environment", ReqMode::Unary),
    RpcSpec::custom("ListWorkerModels", TimeoutSpec::Secs(10), "environment", ReqMode::Unary),
    RpcSpec::standard("PreviewResource", 10, "environment"),
    RpcSpec::standard("ReadDirectory", 10, "environment"),
    RpcSpec::standard("CreateDirectory", 10, "environment"),
    RpcSpec::custom("GetProjectStatus", TimeoutSpec::Secs(10), "environment", ReqMode::Unary),
    RpcSpec::custom("WorktreeOperation", TimeoutSpec::Ms(120_000), "environment", ReqMode::Streaming),
    RpcSpec::custom("GitCheckout", TimeoutSpec::Secs(10), "environment", ReqMode::Unary),
    RpcSpec::custom("ValidateProjectDirectory", TimeoutSpec::Secs(10), "environment", ReqMode::Unary),
];

pub struct ResolvedRpc {
    pub client_mod: String,
    pub client_ty: String,
    pub method_ident: String,
    pub req_msg: String,
    pub resp_msg: String,
    pub call_variant: String,
    pub reply_variant: String,
    pub stream: StreamDir,
    pub mode: ReqMode,
    pub timeout_expr: String,
    pub timeout_ms_expr: String,
    pub apply_timeout: bool,
    pub connect_handler: String,
    pub capability: &'static str,
}
