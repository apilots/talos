use super::Adapter;

pub const CODEX: Adapter = Adapter {
    command: "codex-acp",
    cli: "codex",
    package: "@agentclientprotocol/codex-acp",
    version: "2.14.1",
};

pub const CLAUDE: Adapter = Adapter {
    command: "claude-agent-acp",
    cli: "claude",
    package: "@agentclientprotocol/claude-agent-acp",
    version: "0.117.1",
};

pub const PI: Adapter = Adapter {
    command: "pi-acp",
    cli: "pi",
    package: "pi-acp",
    version: "0.0.36",
};
