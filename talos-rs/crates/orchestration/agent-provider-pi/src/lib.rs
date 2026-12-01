//! Pi launch profile for the shared ACP Agent Provider.

use talos_agent_provider_acp::{AcpLaunch, AcpProvider};

/// The installed Pi ACP adapter.
#[derive(Clone, Copy)]
pub struct Pi;

impl AcpLaunch for Pi {
    const EXECUTABLE: &'static str = "pi-acp";
    const ARGUMENTS: &'static [&'static str] = &[];
}

/// Agent Provider using the installed Pi ACP adapter.
pub type PiAgentProvider = AcpProvider<Pi>;
