//! Current-host aliases and live Gateway reachability, using original Computer DTOs.
use super::application_host::ApplicationHost;
use super::desktop_enrollment::validate_saved_node;
use crate::connections_client::ConnectionsClient;
use crate::connections_session::ConnectionsSession;
use talos_auth::RequestIdentity;
use talos_config::{AgentNodeRunnerConfig, Config};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_service::Actor;
use talos_types::NodeInfo;

impl ApplicationHost {
    /// Native identity uses the current authorized registration.
    pub(crate) async fn local_computer_for_client(
        &self,
        actor: &Actor,
    ) -> TalosResult<Option<String>> {
        Ok(self.local_computer(actor).await?.or_else(|| {
            (actor.auth_disabled && self.execution.is_some())
                .then(|| talos_types::LOCAL_COMPUTER_ID.into())
        }))
    }
    pub(crate) fn connections_client(&self) -> TalosResult<ConnectionsClient> {
        connections_client(&self.config)
    }
    /// A saved UUID is identity, never proof of ownership for a newly logged-in account.
    pub(crate) async fn owns_local_computer(&self, actor: &Actor) -> TalosResult<bool> {
        if self.execution.is_none() || actor.auth_disabled {
            return Ok(false);
        }
        if let Some(owner) = talos_config::YamlConfigStore::new(self.config.source_path())
            .removed_registration_owner()?
        {
            return Ok(owner == actor.user_id);
        }
        if self
            .local_owner
            .read()
            .expect("local computer owner lock")
            .as_deref()
            == Some(&actor.user_id)
        {
            return Ok(true);
        }
        let local = talos_config::YamlConfigStore::new(self.config.source_path())
            .load_agent_node()?
            .runner
            .map_or_else(
                || talos_types::LOCAL_COMPUTER_ID.into(),
                |runner| runner.node_id,
            );
        let lease_matches = self
            .connections_session
            .lock()
            .await
            .as_ref()
            .is_some_and(|session| {
                session
                    .lease_updates()
                    .borrow()
                    .as_ref()
                    .is_some_and(|lease| {
                        lease.auth.node_id == local && lease.owner_user_id == actor.user_id
                    })
            });
        if lease_matches {
            return Ok(true);
        }
        use talos_store::node::NodeStore;
        Ok(self
            .stores
            .nodes
            .get(&local)
            .await?
            .is_some_and(|node| node.owner_user_id.as_deref() == Some(actor.user_id.as_str())))
    }
    async fn is_standalone_unenrolled(&self) -> TalosResult<bool> {
        if !self.service.nodes.is_local() {
            return Ok(false);
        }
        if self
            .local_owner
            .read()
            .expect("local computer owner lock")
            .is_some()
        {
            return Ok(false);
        }
        if self
            .connections_session
            .lock()
            .await
            .as_ref()
            .is_some_and(|session| session.lease_updates().borrow().is_some())
        {
            return Ok(false);
        }
        let store = talos_config::YamlConfigStore::new(self.config.source_path());
        Ok(store.removed_registration_owner()?.is_none()
            && store.load_agent_node()?.runner.is_none())
    }

    async fn can_use_local_execution(&self, actor: &Actor) -> TalosResult<bool> {
        if self.registration_policy == crate::ComputerRegistration::LocalOnly {
            // Authorize the signed-in terminal independently of Desktop's saved UUID.
            return Ok(self.execution.is_some()
                && !actor.auth_disabled
                && actor.access_token.as_deref().is_some_and(|token| {
                    self.auth_service
                        .local_identity(token)
                        .is_ok_and(|identity| {
                            !identity.auth_disabled && identity.user_id == actor.user_id
                        })
                }));
        }
        if self.owns_local_computer(actor).await? {
            return Ok(true);
        }
        Ok(self.execution.is_some()
            && !actor.auth_disabled
            && !actor.user_id.trim().is_empty()
            && self.is_standalone_unenrolled().await?)
    }
    pub(crate) async fn local_computer(&self, actor: &Actor) -> TalosResult<Option<String>> {
        let local = self.local_computer_id().await?;
        Ok(self.can_use_local_execution(actor).await?.then_some(local))
    }
    pub(crate) async fn local_node(&self, actor: &Actor, computer_id: &str) -> TalosResult<String> {
        if computer_id == talos_types::LOCAL_COMPUTER_ID {
            if self.local_computer_for_client(actor).await?.is_none() {
                return Err(local_computer_denied(computer_id));
            }
            return Ok(computer_id.into());
        }
        if self.registration_policy == crate::ComputerRegistration::LocalOnly {
            return Err(local_computer_denied(computer_id));
        }
        if self.execution.is_some() && self.local_computer_id().await? == computer_id {
            if self.owns_local_computer(actor).await? {
                return Ok(talos_types::LOCAL_COMPUTER_ID.into());
            }
            return Err(local_computer_denied(computer_id));
        }
        Ok(computer_id.into())
    }
    pub(crate) async fn resolve_computer(
        &self,
        actor: &Actor,
        computer_id: &str,
    ) -> TalosResult<String> {
        if actor.auth_disabled || self.registration_policy == crate::ComputerRegistration::LocalOnly
        {
            return self.local_node(actor, computer_id).await;
        }
        let local = self.local_computer_id().await?;
        if self.execution.is_some()
            && (computer_id == talos_types::LOCAL_COMPUTER_ID || computer_id == local)
        {
            if self.owns_local_computer(actor).await? {
                return Ok(talos_types::LOCAL_COMPUTER_ID.into());
            }
            if local != talos_types::LOCAL_COMPUTER_ID {
                return self
                    .authorize_saved_computer(actor, computer_id, &local)
                    .await;
            }
            if computer_id == talos_types::LOCAL_COMPUTER_ID {
                if self.can_use_local_execution(actor).await? {
                    return Ok(talos_types::LOCAL_COMPUTER_ID.into());
                }
                return Err(local_computer_denied(computer_id));
            }
        }
        let verified = self.verified_actor(actor).await?;
        self.connect_computer(&verified, computer_id).await?;
        Ok(computer_id.into())
    }

    async fn authorize_saved_computer(
        &self,
        actor: &Actor,
        selector: &str,
        node_id: &str,
    ) -> TalosResult<String> {
        let verified = self.verified_actor(actor).await?;
        if !self.account_connections_allowed(&actor.user_id) {
            return Err(local_computer_denied(selector));
        }
        let config = self.config.reload()?;
        let Some(runner) = config
            .agent_node
            .runner
            .as_ref()
            .filter(|runner| runner.node_id == node_id)
        else {
            return Err(local_computer_denied(selector));
        };
        let system_info = self.execution.as_ref().map(|e| e.system_info().clone());
        // The request owns this read-only check and its original typed error.
        // The background task can maintain the same registration independently.
        match verify_saved_computer(&config, &verified, runner, system_info).await {
            Err(error)
                if selector == talos_types::LOCAL_COMPUTER_ID
                    && error.is_code(ErrorCode::ResourceNotFound) =>
            {
                return Err(local_computer_denied(selector));
            }
            result => result?,
        }
        if self.local_computer_id().await? != node_id
            || !self.account_connections_allowed(&actor.user_id)
        {
            return Err(local_computer_denied(selector));
        }
        Ok(talos_types::LOCAL_COMPUTER_ID.into())
    }
    pub(crate) async fn computer_view(
        &self,
        actor: &Actor,
        mut info: NodeInfo,
    ) -> TalosResult<NodeInfo> {
        let local = self.local_computer_id().await?;
        let own = self.owns_local_computer(actor).await?;
        if own && info.node_id == talos_types::LOCAL_COMPUTER_ID {
            // The private local alias must expose the same durable metadata as
            // remote replicas, rather than its generic embedded placeholder name.
            match self
                .service
                .nodes
                .read_computer(
                    actor,
                    talos_types::GetNodeRequest {
                        node_id: local.clone(),
                    },
                )
                .await
            {
                Ok(registered) => info = registered,
                Err(error) if error.is_code(ErrorCode::ResourceNotFound) => {
                    use talos_store::node::NodeStore;
                    if let Some(cached) = self.stores.nodes.get(&local).await? {
                        if cached.owner_user_id.as_deref() == Some(actor.user_id.as_str()) {
                            info = cached.into_info();
                        } else {
                            info.node_id = local.clone();
                            info.owner_user_id = Some(actor.user_id.clone());
                        }
                    } else {
                        info.node_id = local.clone();
                        info.owner_user_id = Some(actor.user_id.clone());
                    }
                }
                Err(error) => return Err(error),
            }
        }
        if info.node_id == talos_types::LOCAL_COMPUTER_ID {
            if let Some(execution) = &self.execution {
                info.system_info = Some(execution.system_info().clone());
            }
        }
        if info.node_id == talos_types::LOCAL_COMPUTER_ID || actor.auth_disabled {
            return Ok(info);
        }
        self.computer_directory.apply(&actor.user_id, &mut info)?;
        if own && info.node_id == local {
            if let Some(execution) = &self.execution {
                info.available = true;
                info.system_info = Some(execution.system_info().clone());
            }
        }
        Ok(info)
    }
}

/// Check the saved Computer for one local request without starting or waiting
/// for its background registration lifecycle.
async fn verify_saved_computer(
    config: &Config,
    actor: &RequestIdentity,
    runner: &AgentNodeRunnerConfig,
    system_info: Option<talos_types::NodeSystemInfo>,
) -> TalosResult<()> {
    let token = actor.access_token.as_deref().expect("verified token");
    let client = runner_connections_client(config, runner)?;
    let node = client.get_computer(token, &runner.node_id).await?;
    validate_saved_node(actor, &node)?;
    let credential = read_runner_credential(runner)?;
    ConnectionsSession::verify_saved_credential(&client, &credential, system_info).await
}

fn local_computer_denied(computer_id: &str) -> TalosError {
    // Match the owner-scoped Gateway response for explicit IDs.
    if computer_id != talos_types::LOCAL_COMPUTER_ID {
        return TalosError::new(ErrorCode::ResourceNotFound, "Agent node not found");
    }
    TalosError::new(
        ErrorCode::PermissionDenied,
        "This account does not own the management host's Computer.",
    )
}

pub(crate) fn connections_client(config: &talos_config::Config) -> TalosResult<ConnectionsClient> {
    ConnectionsClient::from_ca_file(
        &config.cloud.agent_base_url,
        config.cloud.agent_trusted_ca_file.as_deref(),
    )
}

pub(crate) fn runner_connections_client(
    config: &Config,
    runner: &AgentNodeRunnerConfig,
) -> TalosResult<ConnectionsClient> {
    if runner.control_plane_endpoint != config.cloud.agent_base_url {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Saved computer registration belongs to another control plane",
        ));
    }
    let ca_file = runner
        .trusted_ca_file
        .as_deref()
        .or(config.cloud.agent_trusted_ca_file.as_deref());
    ConnectionsClient::from_ca_file(&runner.control_plane_endpoint, ca_file)
}

pub(crate) fn read_runner_credential(
    runner: &AgentNodeRunnerConfig,
) -> TalosResult<talos_types::ConnectionAuth> {
    let secret = std::fs::read_to_string(&runner.credential_file).map_err(|error| {
        TalosError::internal_with_source(
            "Read computer credential; technical details were withheld.",
            error,
        )
    })?;
    let token = secret.trim();
    if token.is_empty() {
        return Err(TalosError::new(
            ErrorCode::Unauthenticated,
            "Computer credential file is empty.",
        ));
    }
    Ok(talos_types::ConnectionAuth {
        node_id: runner.node_id.clone(),
        token: token.to_owned(),
    })
}
