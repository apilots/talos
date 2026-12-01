//! Antigravity launch profile for the shared ACP Agent Provider.

use talos_agent_provider_acp::{AcpLaunch, AcpProvider};

/// The Antigravity CLI's ACP entry point.
#[derive(Clone, Copy)]
pub struct Antigravity;

impl AcpLaunch for Antigravity {
    const EXECUTABLE: &'static str = "agy";
    const ARGUMENTS: &'static [&'static str] = &["acp"];
}

/// Agent Provider using the Antigravity CLI with the user's local login.
pub type AntigravityAgentProvider = AcpProvider<Antigravity>;
