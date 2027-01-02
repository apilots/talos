//! Observe durable registration removal independently of UI polling without mutating business data.
use super::application_host::ApplicationHost;
use crate::connections_session::ConnectionsSession;
use talos_auth::RequestIdentity;
use talos_config::YamlConfigStore;
use talos_error::TalosResult;
use talos_store::node::NodeStore;

impl ApplicationHost {
    pub(crate) async fn refresh_removed_registration(
        &self,
        actor: &RequestIdentity,
    ) -> TalosResult<()> {
        let store = YamlConfigStore::new(self.config.source_path());
        let Some(runner) = store.load_connections()?.registration else {
            return Ok(());
        };
        if store.removed_registration_owner()?.as_deref() == Some(&actor.user_id) {
            self.observe_registration_removal(actor, &runner.node_id)
                .await?;
        }
        Ok(())
    }

    pub(crate) fn observe_registration_removal<'a>(
        &'a self,
        actor: &'a RequestIdentity,
        computer: &'a str,
    ) -> agent_protocol::AgentFuture<'a, TalosResult<()>> {
        Box::pin(async move {
            let mut active = self.connections_session.lock().await;
            self.retire_registration_locked(actor, computer, &mut active)
                .await
        })
    }

    // Enrollment already owns the session guard. Always take the retirement lock
    // second so deletion can never lose a cancellation to an occupied try_lock.
    pub(crate) async fn retire_registration_locked(
        &self,
        actor: &RequestIdentity,
        computer: &str,
        active: &mut Option<ConnectionsSession>,
    ) -> TalosResult<()> {
        if self.registration_policy == crate::ComputerRegistration::LocalOnly {
            return Ok(());
        }
        let _retirement = self.registration_retirement.lock().await;
        let store = YamlConfigStore::new(self.config.source_path());
        if store
            .load_connections()?
            .registration
            .as_ref()
            .is_none_or(|runner| runner.node_id != computer)
        {
            return Ok(());
        }
        if self
            .local_owner
            .read()
            .expect("local computer owner lock")
            .as_deref()
            .is_some_and(|owner| owner != actor.user_id)
            || self
                .stores
                .nodes
                .get(computer)
                .await?
                .is_some_and(|record| {
                    record.owner_user_id.as_deref() != Some(actor.user_id.as_str())
                })
        {
            return Err(talos_error::TalosError::authorization_denied());
        }
        if store.removed_registration_owner()?.as_deref() != Some(&actor.user_id) {
            store.mark_registration_removed(computer, &actor.user_id)?;
        }
        if active
            .as_ref()
            .is_some_and(|session| session.node_id() == computer)
        {
            if let Some(session) = active.take() {
                session.cancel();
            }
        }
        let _ = self
            .stores
            .nodes
            .delete_owned(computer, &actor.user_id)
            .await;
        Ok(())
    }
}
