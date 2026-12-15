use agent_client::{AgentNodeClient, AgentTlsTrust};
use agent_protocol::{CreatedNode, NodeMode};
use std::time::Duration;
use talos_config::{
    AgentNodeRunnerConfig, AgentNodeTransport, CloudConfig, Config, YamlConfigStore,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_fs::FileSystem;

pub(super) async fn setup(config: &mut Config, code: &str) -> TalosResult<bool> {
    let code = code.strip_suffix('\n').unwrap_or(code);
    if config.source_path() != config.talos_paths().config_file {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "One-time enrollment requires the default Talos cloud and managed configuration.",
        ));
    }
    let store = YamlConfigStore::new(config.source_path());
    if store.removed_registration_owner()?.is_some() || store.node_enrollment_pending()? {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Worker registration was removed or not confirmed. Recover the existing Computer first.",
        ));
    }
    if let Some(runner) = &config.agent_node.runner {
        if !code.is_empty() || runner.transport() != AgentNodeTransport::Outbound {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "This Worker already has a saved identity. Upgrade with --worker without a code.",
            ));
        }
        super::read_credential(&runner.credential_file, &config.talos_paths().conf_dir)?;
        return Ok(true);
    }
    let trust = enrollment_trust(&config.cloud)?;
    if code.is_empty() {
        return Ok(false);
    }
    if code.len() != 43
        || !code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Invalid one-time Worker code.",
        ));
    }
    // A one-time code is already single-use at the server. Keep only a process
    // lock across the RPC so a disconnect or interrupt cannot strand this home.
    let _guard = talos_fs::std_fs()
        .try_file_lock(&config.talos_paths().conf_dir.join(".personal-setup.lock"))?
        .ok_or_else(|| TalosError::new(ErrorCode::Conflict, "Worker setup is already running."))?;
    if store.load_agent_node()?.runner.is_some() {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Worker identity changed during setup.",
        ));
    }
    let name = talos_system_info::collect()
        .await?
        .hostname
        .unwrap_or_else(|| "Personal Worker".into());
    let endpoint = config.cloud.agent_base_url.clone();
    exchange(config, &store, async {
        let client = AgentNodeClient::connect(&endpoint, trust).await?;
        client.redeem_worker_enrollment(code, &name).await
    })
    .await?;
    Ok(true)
}

async fn exchange(
    config: &mut Config,
    store: &YamlConfigStore,
    redeem: impl std::future::Future<Output = TalosResult<CreatedNode>>,
) -> TalosResult<()> {
    let created = tokio::time::timeout(Duration::from_secs(30), redeem)
        .await
        .map_err(|_| {
            TalosError::new(
                ErrorCode::Timeout,
                "Worker enrollment timed out. Check Computers and retry with a fresh code.",
            )
        })??;
    persist(config, store, created)
}

fn persist(config: &mut Config, store: &YamlConfigStore, created: CreatedNode) -> TalosResult<()> {
    let CreatedNode { node, credential } = created;
    if node.mode != NodeMode::Remote
        || node.endpoint.is_some()
        || node.owner_user_id.as_deref().is_none_or(str::is_empty)
        || node.node_id != credential.node_id
        || uuid::Uuid::parse_str(&node.node_id).is_err()
    {
        return Err(TalosError::internal(
            "Control plane returned an invalid Worker identity.",
        ));
    }
    let runner = AgentNodeRunnerConfig {
        transport: Some(AgentNodeTransport::Outbound),
        credential_file: config
            .talos_paths()
            .conf_dir
            .join(format!("{}.credential", node.node_id)),
        node_id: node.node_id,
        control_plane_endpoint: config.cloud.agent_base_url.clone(),
        trusted_ca_file: config.cloud.agent_trusted_ca_file.clone(),
    };
    store.save_new_personal_identity(&runner, &credential.token)?;
    config.agent_node.runner = Some(runner);
    Ok(())
}

// Installation commands never supply a destination. Isolated integration tests
// use an explicitly configured loopback TLS server with their own CA.
fn enrollment_trust(cloud: &CloudConfig) -> TalosResult<AgentTlsTrust> {
    if cloud.agent_base_url == CloudConfig::default().agent_base_url
        && cloud.agent_trusted_ca_file.is_none()
    {
        return Ok(AgentTlsTrust::SystemRoots);
    }
    let local = cloud
        .agent_base_url
        .strip_prefix("https://127.0.0.1:")
        .and_then(|port| port.parse::<u16>().ok())
        .is_some_and(|port| port > 0);
    if let Some(ca) = cloud
        .agent_trusted_ca_file
        .as_ref()
        .filter(|ca| local && ca.is_absolute())
    {
        return std::fs::read(ca)
            .map(AgentTlsTrust::Certificate)
            .map_err(|error| {
                TalosError::internal_with_source("Read loopback control-plane CA.", error)
            });
    }
    Err(TalosError::new(
        ErrorCode::InvalidRequest,
        "Worker enrollment requires the trusted Talos control plane.",
    ))
}

#[cfg(test)]
#[path = "standalone_enrollment_tests.rs"]
mod tests;
