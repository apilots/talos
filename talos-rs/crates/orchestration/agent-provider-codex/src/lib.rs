//! Codex launch profile for the shared ACP Agent Provider.

use talos_agent_provider_acp::{AcpLaunch, AcpProvider};

/// The Codex CLI's ACP entry point.
#[derive(Clone, Copy)]
pub struct Codex;

impl AcpLaunch for Codex {
    const EXECUTABLE: &'static str = "codex";
    const ARGUMENTS: &'static [&'static str] = &["acp"];
}

/// Agent Provider using the Codex CLI with the user's local login.
pub type CodexAgentProvider = AcpProvider<Codex>;
