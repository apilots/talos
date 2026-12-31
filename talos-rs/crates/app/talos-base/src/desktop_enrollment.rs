//! Personal Computer identity provisioning and registration for management hosts.
use crate::application_computer_identity::{
    connections_client, read_runner_credential, runner_connections_client,
};
use crate::connections_client::ConnectionsClient;
use crate::connections_session::ConnectionsSession;
use crate::desktop_application::DesktopApplication;
use talos_auth::{CloudSessionCache, RequestIdentity};
use talos_config::{Config, ConnectionsRegistration};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    CreateNodeRequest, DesktopComputerIdentityResponse, NodeInfo, NodeMode, NodeStatus,
    RotateCredentialRequest,
};

// Registration credentials have an explicit lifetime; expired credentials require owner recovery.
const CREDENTIAL_LIFETIME_SECONDS: i64 = 365 * 24 * 60 * 60;

/// Borrow the existing host resources; enrollment never creates another execution runtime.
pub(crate) struct ComputerEnrollment<'a> {
    pub host: &'a crate::application_host::ApplicationHost,
    pub config: &'a talos_config::Config,
    pub store: &'a talos_config::YamlConfigStore,
    pub auth: &'a std::sync::Arc<dyn talos_auth::AuthService>,
    pub connections_session: &'a std::sync::Arc<tokio::sync::Mutex<Option<ConnectionsSession>>>,
    pub execution: &'a crate::assembly::ExecutionRuntime,
    pub device_name: &'a str,
    pub registration_failures: &'a tokio::sync::watch::Sender<Option<talos_error::ApiError>>,
}

pub(super) fn connections_trusted_ca_pem(
    config: &talos_config::ConnectionsConfig,
) -> TalosResult<Option<String>> {
    talos_gateway::read_trusted_ca(config.trusted_ca_file.as_deref())?
        .map(String::from_utf8)
        .transpose()
        .map_err(|error| {
            TalosError::internal_with_source("Encode control-plane CA certificates.", error)
        })
}

impl DesktopApplication {
    pub(crate) async fn enroll_computer(
        &self,
        recover_node_id: Option<String>,
        request_actor: Option<&talos_auth::Actor>,
    ) -> TalosResult<DesktopComputerIdentityResponse> {
        let identity = ComputerEnrollment {
            host: &self.host,
            config: &self.config,
            store: &self.store,
            auth: &self.auth,
            connections_session: &self.connections_session,
            execution: &self.execution,
            device_name: &self.device_name,
            registration_failures: &self.registration_failures,
        }
        .enroll(recover_node_id, None, request_actor)
        .await?;
        #[cfg(feature = "relay-client")]
        self.host.refresh_product_relay().await?;
        Ok(identity)
    }
}

impl ComputerEnrollment<'_> {
    pub(crate) async fn enroll_computer(
        &self,
        recover_node_id: Option<String>,
        signed_in: Option<&talos_auth::RequestIdentity>,
    ) -> TalosResult<DesktopComputerIdentityResponse> {
        self.enroll(recover_node_id, signed_in, None).await
    }

    async fn enroll(
        &self,
        recover_node_id: Option<String>,
        signed_in: Option<&talos_auth::RequestIdentity>,
        request_actor: Option<&talos_auth::Actor>,
    ) -> TalosResult<DesktopComputerIdentityResponse> {
        // Serialize host enrollment and shutdown; ConfigStore's barrier also prevents a second process creating a duplicate.
        let mut active = self.connections_session.lock().await;
        let expected_token = match request_actor {
            Some(actor) if actor.access_token.is_some() => {
                if self
                    .host
                    .gateway
                    .read_auth_session(actor, Default::default())
                    .await?
                    .session
                    .is_none()
                {
                    return Err(enrollment_account_mismatch());
                }
                actor.access_token.as_deref()
            }
            _ => None,
        };
        let previous_runner = self.store.load_connections()?.registration;
        if recover_node_id.is_some() {
            if let Some(session) = active.take() {
                session.shutdown().await?;
            }
        }
        let intentional = recover_node_id.is_none() && signed_in.is_none();
        if intentional && self.store.removed_registration_owner()?.is_some() {
            if let Some(session) = active.take() {
                session.shutdown().await?;
            }
        }
        let mut result = self
            .prepare_computer_identity(recover_node_id, signed_in, expected_token, &mut active)
            .await;
        if intentional
            && result.as_ref().is_err_and(|error| {
                matches!(
                    error.error_code(),
                    ErrorCode::ResourceExpired | ErrorCode::ResourceNotFound
                )
            })
            && self.store.removed_registration_owner()?.is_some()
        {
            if let Some(session) = active.take() {
                session.shutdown().await?;
            }
            result = self
                .prepare_computer_identity(None, None, expected_token, &mut active)
                .await;
        }
        let (config, issued_new_credential) = match result {
            Ok(prepared) => prepared,
            Err(error) => {
                // A rejected competing central claim cannot stop its current owner's session.
                if self.host.runtime_policy == talos_types::RuntimePolicy::PersonalDesktop {
                    if let Some(session) = active.take() {
                        if let Err(cleanup) = session.shutdown().await {
                            talos_logging::report_error(&cleanup);
                        }
                    }
                }
                return Err(error);
            }
        };
        if previous_runner.as_ref().map(|runner| &runner.node_id)
            != config
                .connections
                .registration
                .as_ref()
                .map(|runner| &runner.node_id)
        {
            if let Some(session) = active.take() {
                session.shutdown().await?;
            }
        }
        if active.is_none() {
            let runner = config
                .connections
                .registration
                .as_ref()
                .expect("prepared identity");
            let client = runner_connections_client(&config, runner)?;
            let credential = read_runner_credential(runner)?;
            let system_info = Some(self.execution.system_info().clone());
            if !issued_new_credential {
                if let Err(error) = ConnectionsSession::verify_saved_credential(
                    &client,
                    &credential,
                    system_info.clone(),
                )
                .await
                {
                    self.registration_failures
                        .send_replace(Some(error.to_api_error()));
                    return Err(error);
                }
            }
            self.registration_failures.send_replace(None);
            *active = Some(ConnectionsSession::start(client, credential, system_info));
        }
        let runner = config
            .connections
            .registration
            .as_ref()
            .expect("prepared identity");
        Ok(DesktopComputerIdentityResponse {
            system_info: self.execution.system_info().clone(),
            node_id: Some(runner.node_id.clone()),
            connections_endpoint: Some(config.connections.base_url.clone()),
            connections_trusted_ca_pem: connections_trusted_ca_pem(&config.connections)?,
        })
    }

    async fn prepare_computer_identity(
        &self,
        recover_node_id: Option<String>,
        signed_in: Option<&talos_auth::RequestIdentity>,
        expected_token: Option<&str>,
        active: &mut Option<ConnectionsSession>,
    ) -> TalosResult<(talos_config::Config, bool)> {
        let cache = CloudSessionCache::for_talos_home(self.config.talos_paths().talos_home);
        let session = if signed_in.is_none() {
            let saved = cache
                .load_candidate(CloudSessionCache::now_ms())?
                .ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::Unauthenticated,
                        "Log in before enrolling this computer",
                    )
                })?;
            if saved.cloud_api_base_url != self.config.cloud.api_base_url {
                return Err(TalosError::new(
                    ErrorCode::Unauthenticated,
                    "Saved login belongs to another authentication service",
                ));
            }
            Some(saved)
        } else {
            None
        };
        let token = signed_in
            .and_then(|actor| actor.access_token.as_deref())
            .or_else(|| {
                session
                    .as_ref()
                    .map(|session| session.access_token.as_str())
            })
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::Unauthenticated,
                    "Enrollment requires a signed-in account.",
                )
            })?;
        if expected_token.is_some_and(|expected| expected != token) {
            return Err(enrollment_account_mismatch());
        }
        let actor = match self.auth.verify_access_token(token).await {
            Ok(actor) => actor,
            Err(error) => {
                if matches!(
                    error.error_code(),
                    ErrorCode::Unauthenticated | ErrorCode::ResourceExpired
                ) {
                    self.host
                        .gateway
                        .clear_rejected_access_token(token, CloudSessionCache::now_ms())
                        .inspect_err(talos_logging::report_error)?;
                }
                return Err(error);
            }
        };
        if actor.auth_disabled
            || actor.user_id
                != signed_in.map_or_else(
                    || {
                        session
                            .as_ref()
                            .expect("saved session")
                            .user
                            .user_id
                            .as_str()
                    },
                    |actor| actor.user_id.as_str(),
                )
        {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Saved login identity does not match the verified account",
            ));
        }
        self.host
            .gateway
            .record_verified_access_token_use(token, CloudSessionCache::now_ms())?;
        if let Some(owner) = self.store.removed_registration_owner()? {
            if signed_in.is_some() || recover_node_id.is_some() {
                return Err(TalosError::localized(
                    talos_error::ErrorLocalization::ComputerRegistrationRemoved,
                ));
            }
            if owner != actor.user_id {
                return Err(TalosError::new(
                    ErrorCode::PermissionDenied,
                    "Only the previous owner may reconnect this Computer.",
                ));
            }
            let _retirement = self.host.registration_retirement.lock().await;
            self.store.retire_removed_registration(&actor.user_id)?;
        }
        let mut config = self.config.reload()?;
        if config.source_path() != config.talos_paths().config_file {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Desktop enrollment requires the configuration in TALOS_HOME/conf/talos.yaml",
            ));
        }
        let endpoint = config.connections.base_url.clone();
        let existing = self.store.load_connections()?.registration;
        let directory_started = std::time::Instant::now();
        let client = enrollment_connections(&config, existing.as_ref())?;
        let expires_at = CloudSessionCache::now_ms() / 1000 + CREDENTIAL_LIFETIME_SECONDS;
        let node_id = recover_node_id
            .as_ref()
            .or(existing.as_ref().map(|runner| &runner.node_id))
            .cloned();
        let (node, credential) = if let Some(node_id) = node_id.as_ref() {
            let node = match client.get_computer(token, node_id).await {
                Ok(node) => node,
                Err(error)
                    if matches!(
                        error.error_code(),
                        ErrorCode::ResourceExpired | ErrorCode::ResourceNotFound
                    ) =>
                {
                    self.host
                        .retire_registration_locked(&actor, node_id, active)
                        .await?;
                    return Err(error);
                }
                Err(error) => return Err(error),
            };
            validate_saved_node(&actor, &node)?;
            if existing
                .as_ref()
                .is_some_and(|saved| saved.node_id != *node_id)
            {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Recovery must use the saved computer UUID",
                ));
            }
            let credential = if recover_node_id.is_some() {
                if !self.store.node_enrollment_pending()? {
                    self.store.begin_node_enrollment(Some(node_id))?;
                }
                Some(
                    client
                        .rotate_computer_credential(
                            token,
                            node_id,
                            &RotateCredentialRequest {
                                node_id: node_id.clone(),
                                expires_at,
                            },
                        )
                        .await?,
                )
            } else {
                validate_registration_expiry(&node)?;
                None
            };
            (node, credential)
        } else {
            self.store.begin_node_enrollment(None)?;
            let created = client
                .create_computer(
                    token,
                    &CreateNodeRequest {
                        display_name: self.device_name.to_owned(),
                        owner_user_id: None,
                        credential_expires_at: expires_at,
                    },
                )
                .await;
            let created = match created {
                Ok(created) => created,
                Err(error) => {
                    if matches!(
                        error.error_code(),
                        ErrorCode::InvalidRequest
                            | ErrorCode::Unauthenticated
                            | ErrorCode::PermissionDenied
                            | ErrorCode::ResourceExpired
                    ) {
                        self.store
                            .cancel_node_creation()
                            .inspect_err(talos_logging::report_error)?;
                    }
                    return Err(error);
                }
            };
            if created.node.owner_user_id.as_deref() != Some(&actor.user_id)
                || created.node.mode != NodeMode::Remote
            {
                return Err(TalosError::internal(
                    "Control plane returned an invalid Computer ownership or transport",
                ));
            }
            (created.node, Some(created.credential))
        };
        let runner = existing.unwrap_or_else(|| ConnectionsRegistration {
            node_id: node.node_id.clone(),
            issuer: endpoint,
            credential_file: config
                .talos_paths()
                .conf_dir
                .join(format!("{}.credential", node.node_id)),
        });
        let issued_new_credential = credential.is_some();
        if let Some(credential) = credential {
            if credential.node_id != node.node_id {
                return Err(TalosError::internal(
                    "Control plane returned a credential for another computer",
                ));
            }
            self.store.save_node_identity(&runner, &credential.token)?;
        }
        self.host
            .cache_confirmed_computer(
                &talos_auth::Actor::regular(&actor.user_id)
                    .with_role(actor.role)
                    .with_user_type(actor.user_type)
                    .with_access_token(token),
                &node.node_id,
                &node,
                directory_started,
            )
            .await?;
        config.connections.registration = Some(runner);
        Ok((config, issued_new_credential))
    }
}

fn enrollment_connections(
    config: &Config,
    runner: Option<&ConnectionsRegistration>,
) -> TalosResult<ConnectionsClient> {
    match runner {
        Some(runner) => runner_connections_client(config, runner),
        None => connections_client(config),
    }
}

pub(crate) fn validate_saved_node(actor: &RequestIdentity, node: &NodeInfo) -> TalosResult<()> {
    if node.status == NodeStatus::Disabled {
        return Err(TalosError::new(
            ErrorCode::PermissionDenied,
            "Enable this computer before registering it",
        ));
    }
    if node.mode != NodeMode::Remote || node.owner_user_id.as_deref() != Some(&actor.user_id) {
        return Err(TalosError::new(
            ErrorCode::PermissionDenied,
            "Saved computer ownership does not match this registration",
        ));
    }
    Ok(())
}

fn validate_registration_expiry(node: &NodeInfo) -> TalosResult<()> {
    if node
        .credential_expires_at
        .is_none_or(|expiry| expiry <= CloudSessionCache::now_ms() / 1000)
    {
        return Err(TalosError::new(
            ErrorCode::ResourceExpired,
            "Computer registration credential expired. Recover this computer credential.",
        ));
    }
    Ok(())
}

fn enrollment_account_mismatch() -> TalosError {
    TalosError::new(
        ErrorCode::Unauthenticated,
        "Enrollment credentials do not match the Desktop login",
    )
}

#[cfg(all(test, feature = "relay-client"))]
#[path = "desktop_registration_tests.rs"]
mod registration_tests;
