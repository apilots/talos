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
    SandboxApproval,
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
    pub durable_continuation: bool,
    pub context_compaction: bool,
}

pub mod worker_capability {
    use agent_pb::worker_rpc_call::Request;

    pub const HARNESS: &str = "harness";
    pub const ENVIRONMENT: &str = "environment";
    pub const PLUGINS: &str = "plugins";
    pub const SKILLS: &str = "skills";
    pub const BROWSER: &str = "browser";
    pub const CONFIG: &str = "config";
    pub const MEMORY: &str = "memory";
    pub const AUTOMATION: &str = "automation";
    pub const DESKTOP: &str = "desktop";
    pub const RESOURCES: &str = "resources";

    pub const ALL: &[&str] = &[
        HARNESS,
        ENVIRONMENT,
        PLUGINS,
        SKILLS,
        BROWSER,
        CONFIG,
        MEMORY,
        AUTOMATION,
        DESKTOP,
        RESOURCES,
    ];

    pub fn all_worker_capabilities() -> Vec<String> {
        ALL.iter().map(|cap| (*cap).to_string()).collect()
    }

    pub fn required_capability_for_call(request: &Request) -> &'static str {
        crate::generated_required_capability_for_call(request)
    }
}
