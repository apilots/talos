//! Schedule only the npm adapters compiled into this personal Worker.
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use talos_agent_provider_acp::provisioning::Adapter;
use talos_guard_task::{GuardTask, GuardTaskContext, GuardTaskSpec};
use talos_types::AgentProviderKind;

const ADAPTERS: &[(AgentProviderKind, Adapter)] = &[
    #[cfg(feature = "acp-codex")]
    (
        AgentProviderKind::Codex,
        talos_agent_provider_acp::provisioning::CODEX,
    ),
    #[cfg(feature = "acp-claude")]
    (
        AgentProviderKind::Claude,
        talos_agent_provider_acp::provisioning::CLAUDE,
    ),
    #[cfg(feature = "acp-pi")]
    (
        AgentProviderKind::Pi,
        talos_agent_provider_acp::provisioning::PI,
    ),
];

pub(crate) fn adapter(kind: AgentProviderKind) -> Option<&'static Adapter> {
    ADAPTERS
        .iter()
        .find(|(k, _)| *k == kind)
        .map(|(_, adapter)| adapter)
}

pub(crate) fn register(
    tasks: &talos_guard_task::GuardTasks,
    home: PathBuf,
    env: BTreeMap<String, String>,
) {
    let spec = GuardTaskSpec {
        name: "acp_provisioning",
        run_on_start: true,
        interval: Duration::from_secs(900),
    };
    if let Err(error) = tasks.register(spec, Provision { home, env }) {
        talos_logging::report_error(&error);
    }
}

struct Provision {
    home: PathBuf,
    env: BTreeMap<String, String>,
}

impl GuardTask for Provision {
    async fn run(&self, context: GuardTaskContext) -> talos_error::TalosResult<()> {
        // A slow registry request for one CLI must not delay the others.
        let installs = ADAPTERS
            .iter()
            .map(|(_, adapter)| adapter.install(&self.home, &self.env));
        tokio::select! {
            biased;
            _ = context.cancelled() => {}
            _ = futures_util::future::join_all(installs) => {}
        }
        Ok(())
    }
}
