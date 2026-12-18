/// User content kinds that an Agent Provider may accept beyond baseline text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AgentUserContentKind {
    SkillSelection,
    File,
    Audio,
    Video,
}

/// Typed UserAction kinds supported by one Agent Provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AgentUserActionKind {
    DynamicToolResult,
    Question,
    Form,
    SandboxApproval,
    ExternalPermission,
}

/// Provider behavior that changes how AgentHarness admits an operation.
///
/// Streaming, text input, cancellation, event ordering, and cleanup are
/// baseline SPI requirements. Provider-private features such as MCP are not
/// declared here unless AgentHarness has a corresponding operation to gate.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentCapabilities {
    pub rich_input: Vec<AgentUserContentKind>,
    pub dynamic_input: bool,
    pub user_actions: Vec<AgentUserActionKind>,
    /// Pending input can resume after its live Session handle is lost.
    pub durable_continuation: bool,
    pub context_compaction: bool,
    /// The Provider owns native Session state and its model selectors.
    pub native_sessions: bool,
}

pub mod worker_capability {
    use agent_pb::worker_rpc_call::Request;

    pub use crate::routed_capabilities::*;

    /// Independent feature bit: older Workers may support the environment carrier
    /// without supporting the Swarm Session guard.
    pub const SWARM: &str = "swarm-worker-v1";

    pub fn all_worker_capabilities() -> Vec<String> {
        ALL.iter()
            .copied()
            .chain([SWARM])
            .map(str::to_owned)
            .collect()
    }

    pub fn required_capability_for_call(request: &Request) -> &'static str {
        crate::generated_required_capability_for_call(request)
    }
}
