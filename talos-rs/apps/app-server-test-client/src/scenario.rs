use anyhow::{anyhow, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scenario {
    Smoke,
    GatewayContract,
    AgentsE2e,
    Malformed,
    Replay,
    MultiSubscriber,
    TurnSmoke,
    ActiveTurnConflict,
    ResourceMatrix,
    MemoryE2e,
    CloudSessionCache,
    SkillsE2e,
    McpE2e,
    PluginLifecycle,
    MessageQueueE2e,
    AutomationE2e,
    AutomationEmbeddedE2e,
    AutomationRestartE2e,
}

impl Scenario {
    pub(crate) fn parse(value: Option<&str>) -> Result<Self> {
        match value.unwrap_or("smoke") {
            "gateway-contract" => Ok(Self::GatewayContract),
            "smoke" => Ok(Self::Smoke),
            "agents-e2e" | "personal-agents-e2e" => Ok(Self::AgentsE2e),
            "malformed" => Ok(Self::Malformed),
            "replay" => Ok(Self::Replay),
            "multi-subscriber" => Ok(Self::MultiSubscriber),
            "turn-smoke" => Ok(Self::TurnSmoke),
            "active-turn-conflict" => Ok(Self::ActiveTurnConflict),
            "resource-matrix" => Ok(Self::ResourceMatrix),
            "memory-e2e" => Ok(Self::MemoryE2e),
            "cloud-session-cache" => Ok(Self::CloudSessionCache),
            "skills-e2e" => Ok(Self::SkillsE2e),
            "mcp-e2e" => Ok(Self::McpE2e),
            "plugin-lifecycle" => Ok(Self::PluginLifecycle),
            "message-queue-e2e" => Ok(Self::MessageQueueE2e),
            "automation-e2e" => Ok(Self::AutomationE2e),
            "automation-embedded-e2e" => Ok(Self::AutomationEmbeddedE2e),
            "automation-restart-e2e" => Ok(Self::AutomationRestartE2e),
            other => Err(anyhow!("unsupported scenario: {other}")),
        }
    }

    pub(crate) fn uses_cloud_session_cache(self) -> bool {
        matches!(self, Self::CloudSessionCache)
    }
}
