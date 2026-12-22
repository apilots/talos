//! Login and configuration policy over the existing Worker registration and auth owners.
use super::application_host::ApplicationHost;
use agent_protocol::AgentFuture;
use std::sync::Arc;
use talos_auth::RequestIdentity;
use talos_config::YamlConfigStore;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_service::{Actor, ManagementHost};

#[derive(Debug)]
pub(crate) enum RefreshPhase {
    AwaitLifecycle,
    VerifyAccount,
    ReconcileWorker,
    ObserveWorker,
}

pub(crate) struct AccountCredential {
    #[cfg(all(test, feature = "server"))]
    token: String,
    _lease: talos_auth::AccessTokenLease,
}

impl ApplicationHost {
    #[cfg(all(test, feature = "server"))]
    pub(crate) fn token_for_owner(&self, owner: &str) -> TalosResult<String> {
        let credential = self
            .tokens
            .read()
            .expect("management tokens lock")
            .get(owner)
            .cloned()
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::Unauthenticated,
                    "Management account is not signed in.",
                )
            })?;
        let credential = credential.read().expect("management token lock");
        let identity = self.auth_service.local_identity(&credential.token)?;
        if identity.user_id != owner {
            return Err(TalosError::authorization_denied());
        }
        Ok(credential.token.clone())
    }

    pub(crate) async fn refresh_account(
        &self,
        actor: &Actor,
        phase: &mut RefreshPhase,
    ) -> TalosResult<()> {
        *phase = RefreshPhase::VerifyAccount;
        let verified = self.verified_actor(actor).await?;
        *phase = RefreshPhase::ReconcileWorker;
        self.attach_signed_in(&verified).await?.map_or(Ok(()), Err)
    }

    pub(crate) async fn verified_actor(&self, actor: &Actor) -> TalosResult<RequestIdentity> {
        let token = actor.access_token.as_deref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::Unauthenticated,
                "Sign in before managing this host.",
            )
        })?;
        let verified = self.auth_service.verify_access_token(token).await?;
        if verified.auth_disabled || verified.user_id != actor.user_id {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Management account does not match.",
            ));
        }
        Ok(verified)
    }

    pub(crate) fn account_credential(
        &self,
        actor: &RequestIdentity,
    ) -> TalosResult<Arc<std::sync::RwLock<AccountCredential>>> {
        let token = actor.access_token.as_deref().expect("verified token");
        let credential = AccountCredential {
            #[cfg(all(test, feature = "server"))]
            token: token.to_owned(),
            _lease: self.auth_service.retain_access_token(token)?,
        };
        let token = match self
            .tokens
            .write()
            .expect("management tokens lock")
            .entry(actor.user_id.clone())
        {
            std::collections::hash_map::Entry::Occupied(entry) => {
                *entry.get().write().expect("management token lock") = credential;
                entry.get().clone()
            }
            std::collections::hash_map::Entry::Vacant(entry) => entry
                .insert(Arc::new(std::sync::RwLock::new(credential)))
                .clone(),
        };
        Ok(token)
    }

    /// Read identity and durable removal locally; retirement belongs to maintenance.
    pub(crate) async fn local_computer_id(&self) -> TalosResult<String> {
        if self.registration_policy == crate::ComputerRegistration::LocalOnly {
            return Ok("embedded".into());
        }
        let store = YamlConfigStore::new(self.config.source_path());
        if store.removed_registration_owner()?.is_some() {
            return Ok("embedded".into());
        }
        let Some(runner) = store.load_agent_node()?.runner else {
            return Ok("embedded".into());
        };
        use talos_store::node::NodeStore;
        if self
            .stores
            .nodes
            .deletion_owner(&runner.node_id)
            .await?
            .is_some()
        {
            return Ok("embedded".into());
        }
        Ok(runner.node_id)
    }

    /// The first signed-in user claims an unowned local Worker. Later logins
    /// must preserve that owner and must not interrupt its registration.
    async fn can_enroll_local_worker(&self, actor: &RequestIdentity) -> TalosResult<bool> {
        if self.worker.is_none() {
            return Ok(false);
        }
        let store = YamlConfigStore::new(self.config.source_path());
        if store.removed_registration_owner()?.is_some() {
            return Ok(false);
        }
        if self.node_type == talos_types::NodeType::Personal {
            return Ok(true);
        }
        if let Some(owner) = self
            .local_owner
            .read()
            .expect("local computer owner lock")
            .as_deref()
        {
            return Ok(owner == actor.user_id);
        }
        let Some(runner) = store.load_agent_node()?.runner else {
            return Ok(true);
        };
        if let Some(lease_owner) =
            self.worker_registration
                .lock()
                .await
                .as_ref()
                .and_then(|session| {
                    session
                        .lease_updates()
                        .borrow()
                        .as_ref()
                        .filter(|lease| lease.auth.node_id == runner.node_id)
                        .map(|lease| lease.owner_user_id.clone())
                })
        {
            return Ok(lease_owner == actor.user_id);
        }
        use talos_store::node::NodeStore;
        if let Some(record) = self.stores.nodes.get(&runner.node_id).await? {
            return Ok(record.owner_user_id.as_deref() == Some(actor.user_id.as_str()));
        }
        let Some(token) = actor.access_token.as_deref() else {
            return Ok(false);
        };
        match super::application_computer_identity::runner_connections_client(
            &self.config,
            &runner,
        )?
        .get_computer(token, &runner.node_id)
        .await
        {
            Ok(node) => Ok(node.owner_user_id.as_deref() == Some(actor.user_id.as_str())),
            // Directory reads hide another user's Computer when not owned.
            // That expected denial must not mark this host's registration failed.
            Err(error) if error.is_code(ErrorCode::ResourceNotFound) => Ok(false),
            Err(error) if error.is_code(ErrorCode::ResourceExpired) => {
                self.observe_registration_removal(actor, &runner.node_id)
                    .await?;
                *self.local_owner.write().expect("local computer owner lock") =
                    Some(actor.user_id.clone());
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) async fn retire_removed_local_registration(
        &self,
        actor: &RequestIdentity,
    ) -> TalosResult<()> {
        let store = YamlConfigStore::new(self.config.source_path());
        if store.removed_registration_owner()?.as_deref() == Some(&actor.user_id) {
            if let Some(runner) = store.load_agent_node()?.runner {
                let _admission = self
                    .service
                    .guard_local_registration_retirement(&actor.user_id)
                    .await?;
                self.stores
                    .nodes
                    .reconcile_deleted_registration(&runner.node_id, &actor.user_id)
                    .await?;
                self.stores
                    .sessions
                    .retire_local_registration(&actor.user_id, &runner.node_id)
                    .await?;
            }
        }
        Ok(())
    }

    pub(crate) async fn attach_signed_in(
        &self,
        actor: &RequestIdentity,
    ) -> TalosResult<Option<TalosError>> {
        if self.registration_policy == crate::ComputerRegistration::LocalOnly {
            return Ok(None);
        }
        let mut enrollment_error = None;
        let store = YamlConfigStore::new(self.config.source_path());
        self.refresh_removed_registration(actor).await?;
        let previous = self
            .local_owner
            .read()
            .expect("local computer owner lock")
            .clone();
        if self.node_type == talos_types::NodeType::Personal
            && previous
                .as_ref()
                .is_some_and(|owner| owner != &actor.user_id)
        {
            self.stop_account(previous.as_deref().expect("previous account"))
                .await?;
            if let Some(worker) = self.worker_registration.lock().await.take() {
                worker.shutdown().await?;
            }
            *self.local_owner.write().expect("local computer owner lock") = None;
        }
        let owner_matches = self
            .local_owner
            .read()
            .expect("local computer owner lock")
            .as_deref()
            == Some(&actor.user_id);
        let inactive = self.worker_registration.lock().await.is_none();
        if (!owner_matches || inactive) && self.can_enroll_local_worker(actor).await? {
            let name = std::env::var("TALOS_DESKTOP_HOSTNAME")
                .unwrap_or_else(|_| self.config.agent.name.clone());
            let enrollment = super::desktop_enrollment::ComputerEnrollment {
                host: self,
                config: &self.config,
                store: &store,
                account: &self.service.account,
                auth: &self.auth_service,
                worker: &self.worker_registration,
                execution: self
                    .worker
                    .as_ref()
                    .expect("Enrollment requires a local Worker"),
                device_name: &name,
                worker_failures: &self.worker_failures,
            }
            .enroll_worker(None, Some(actor))
            .await;
            match enrollment {
                Ok(_) => {
                    *self.local_owner.write().expect("local computer owner lock") =
                        Some(actor.user_id.clone());
                }
                Err(error) => {
                    // Another administrator may have claimed during the initial check.
                    // Only the current owner can report this host's enrollment failure.
                    if self.can_enroll_local_worker(actor).await? {
                        self.worker_failures
                            .send_replace(Some(error.to_api_error()));
                        enrollment_error = Some(error);
                    }
                }
            }
        }
        #[cfg(feature = "relay-client")]
        self.refresh_product_relay().await?;
        self.account_credential(actor)?;
        Ok(enrollment_error)
    }

    #[cfg(feature = "relay-client")]
    fn should_stop_product_relay_for(&self, account_id: &str) -> bool {
        self.node_type == talos_types::NodeType::Personal
            || self
                .local_owner
                .read()
                .expect("local computer owner lock")
                .as_deref()
                == Some(account_id)
    }

    pub(crate) async fn stop_account(&self, account_id: &str) -> TalosResult<()> {
        self.tokens
            .write()
            .expect("management tokens lock")
            .remove(account_id);
        #[cfg(feature = "relay-client")]
        if self.should_stop_product_relay_for(account_id) {
            self.stop_product_relay().await;
        }
        self.computer_directory.clear_account(account_id).await;
        Ok(())
    }
}

impl ManagementHost for ApplicationHost {
    fn resume(&self, actor: &Actor) {
        self.schedule_refresh(actor);
    }
    fn resume_login(&self, actor: &Actor) {
        ApplicationHost::resume_login(self, actor);
    }
    fn suspend<'a>(&'a self, actor: &'a Actor) -> AgentFuture<'a, TalosResult<()>> {
        Box::pin(async move {
            let _pause = self.suspend_refresh(actor).await;
            let _guard = self.lifecycle.lock().await;
            self.stop_account(&actor.user_id).await
        })
    }
    fn connect_computer<'a>(
        &'a self,
        actor: &'a Actor,
        computer_id: &'a str,
    ) -> AgentFuture<'a, TalosResult<String>> {
        Box::pin(self.resolve_computer(actor, computer_id))
    }
    fn local_computer<'a>(
        &'a self,
        actor: &'a Actor,
    ) -> AgentFuture<'a, TalosResult<Option<String>>> {
        Box::pin(self.local_computer_for_client(actor))
    }
    fn resolve_node<'a>(
        &'a self,
        actor: &'a Actor,
        computer_id: &'a str,
    ) -> AgentFuture<'a, TalosResult<String>> {
        Box::pin(self.local_node(actor, computer_id))
    }
    fn computer_info<'a>(
        &'a self,
        actor: &'a Actor,
        info: talos_types::NodeInfo,
    ) -> AgentFuture<'a, TalosResult<talos_types::NodeInfo>> {
        Box::pin(self.computer_view(actor, info))
    }
}

#[cfg(all(test, feature = "relay-client"))]
#[path = "management_host_tests.rs"]
mod tests;
