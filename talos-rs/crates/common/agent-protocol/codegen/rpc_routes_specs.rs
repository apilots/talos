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

pub struct RpcSpec {
    pub proto_method: &'static str,
    pub timeout: TimeoutSpec,
    pub mode: ReqMode,
    pub capability: &'static str,
}

impl RpcSpec {
    const fn new(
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
        }
    }
}

#[rustfmt::skip]
pub const HARNESS_RPCS: &[RpcSpec] = &[
    RpcSpec::new("Automation", TimeoutSpec::Secs(30), "harness", ReqMode::Unary),
    RpcSpec::new("SessionDelivery", TimeoutSpec::Secs(30), "harness", ReqMode::Unary),
    RpcSpec::new("MessageQueue", TimeoutSpec::Secs(30), "harness", ReqMode::Unary),
    RpcSpec::new("ImportSubagents", TimeoutSpec::Secs(30), "harness", ReqMode::Unary),
    RpcSpec::new("SessionSubagents", TimeoutSpec::Secs(30), "harness", ReqMode::Unary),
    RpcSpec::new("ForkSessionHistory", TimeoutSpec::Secs(300), "resources", ReqMode::Unary),
    RpcSpec::new("ReadSessionEvents", TimeoutSpec::Secs(10), "resources", ReqMode::Unary),
    RpcSpec::new("ReadExecutionPayload", TimeoutSpec::Secs(10), "resources", ReqMode::Unary),
    RpcSpec::new("SetRegistrationAdmission", TimeoutSpec::Secs(10), "resources", ReqMode::ControlUnary),
    RpcSpec::new("ReadSessionExecutionState", TimeoutSpec::Secs(10), "resources", ReqMode::Unary),
    RpcSpec::new("Start", TimeoutSpec::Ms(0), "harness", ReqMode::Streaming),
    RpcSpec::new("SubmitInput", TimeoutSpec::Ms(0), "harness", ReqMode::ControlStreaming),
    RpcSpec::new("Interrupt", TimeoutSpec::Secs(30), "harness", ReqMode::ControlUnary),
    RpcSpec::new("CompactSession", TimeoutSpec::Ms(0), "harness", ReqMode::Streaming),
    RpcSpec::new("ClearSession", TimeoutSpec::Secs(30), "harness", ReqMode::Unary),
    RpcSpec::new("RetireSession", TimeoutSpec::Secs(30), "harness", ReqMode::Unary),
    RpcSpec::new("CloseSession", TimeoutSpec::Secs(30), "harness", ReqMode::Unary),
    RpcSpec::new("ReadWorkspaceMemory", TimeoutSpec::Secs(10), "harness", ReqMode::Unary),
    RpcSpec::new("UpdateWorkspaceMemory", TimeoutSpec::Secs(10), "harness", ReqMode::Unary),
    RpcSpec::new("GenerateSessionTitle", TimeoutSpec::Secs(300), "harness", ReqMode::Unary),
    RpcSpec::new("FormDreamMemory", TimeoutSpec::Ms(300_000), "harness", ReqMode::Streaming),
    RpcSpec::new("Shutdown", TimeoutSpec::Expr("|request: &agent_pb::ShutdownRequest| std::time::Duration::from_millis(request.params.as_ref().map_or(0, |params| params.timeout_ms)).saturating_add(std::time::Duration::from_secs(30))"), "harness", ReqMode::ControlUnary),
];

#[rustfmt::skip]
pub const TALOS_RPCS: &[RpcSpec] = &[
    RpcSpec::new("SubmitRequest", TimeoutSpec::Expr("agent_protocol::connection_pb::submit_request_timeout"), "talos", ReqMode::Unary),
    RpcSpec::new("WorktreeOperation", TimeoutSpec::Ms(120_000), "environment", ReqMode::Streaming),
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
