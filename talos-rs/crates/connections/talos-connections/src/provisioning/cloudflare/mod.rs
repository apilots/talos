//! Remotely managed Cloudflare Tunnels. All retry and cleanup scheduling
//! stays with ConnectorManager. Provider effects never hold a DB transaction.
mod api;
mod dns;
mod tunnels;

use super::allocation::{ActivationMode, Allocation as Binding, AllocationJournal};
use ::cloudflare::endpoints::cfd_tunnel::{delete_tunnel, update_tunnel};
use api::{
    Api,
    Purpose::{self, Activation, Cleanup},
};
use reqwest::Method;
use serde_json::Value;

use super::{
    DeleteTunnelOutcome, EnsureTunnelRequest, InspectTunnelQuery, ProviderError,
    ProviderTunnelStatus, ProvisionedTunnel, TunnelProvisioner,
};

type Result<T> = std::result::Result<T, ProviderError>;

fn invalid() -> ProviderError {
    ProviderError::Permanent("Invalid Cloudflare provider settings.".into())
}

fn transient() -> ProviderError {
    ProviderError::Transient("Cloudflare operation could not be verified.".into())
}

fn conflict() -> ProviderError {
    ProviderError::UnownedResource {
        reason: "Cloudflare allocation identity mismatch.".into(),
    }
}

fn tag(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit())
}

fn domain(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
        && !name
            .rsplit('.')
            .next()
            .unwrap_or_default()
            .bytes()
            .all(|c| c.is_ascii_digit())
}

pub struct CloudflareConfig {
    pub account_id: String,
    pub zone_id: String,
    pub zone_name: String,
    pub origin_port: u16,
    pub origin_server_name: String,
    /// Absolute path on the Host, never read by Connections.
    pub ca_pool: String,
}

pub struct CloudflareProvider {
    journal: AllocationJournal,
    config: CloudflareConfig,
    api: Api,
    retain_stopped: bool,
}

impl CloudflareProvider {
    pub(super) fn from_journal(
        journal: AllocationJournal,
        config: CloudflareConfig,
        api_token: String,
    ) -> Result<Self> {
        if !tag(&config.account_id)
            || config.account_id.bytes().any(|c| c.is_ascii_uppercase())
            || !tag(&config.zone_id)
            || config.zone_id.bytes().any(|c| c.is_ascii_uppercase())
            || !domain(&config.zone_name)
            || !config.zone_name.contains('.')
            || config.zone_name.len() > 217
            || !domain(&config.origin_server_name)
            || config.origin_port == 0
            || !config.ca_pool.starts_with('/')
            || config.ca_pool.len() > 4096
            || config.ca_pool.chars().any(char::is_control)
            || config.ca_pool[1..]
                .split('/')
                .any(|c| matches!(c, "" | "." | ".."))
        {
            return Err(invalid());
        }
        Ok(Self {
            journal,
            config,
            api: Api::new(api_token)?,
            retain_stopped: false,
        })
    }

    /// Opt in to keeping the allocation after a confirmed planned stop.
    /// A stopped Tunnel continues to consume a slot until cleanup succeeds.
    #[must_use]
    pub fn with_retained_stop(mut self, enabled: bool) -> Self {
        self.retain_stopped = enabled;
        self
    }

    async fn owned(&self, id: &str) -> Result<Binding> {
        let b = self.journal.by_id(id).await?;
        if !self.exists(&b, Cleanup).await? {
            return Err(conflict());
        }
        Ok(b)
    }
}

#[async_trait::async_trait]
impl TunnelProvisioner for CloudflareProvider {
    fn managed_dispatch(&self) -> bool {
        true
    }

    // A single manager operation can include several independently timed
    // HTTPS requests, including pagination and read-back checks.
    fn call_timeout(&self) -> std::time::Duration {
        super::provider::MAX_PROVIDER_CALL_TIMEOUT
    }

    fn retain_stopped(&self) -> bool {
        self.retain_stopped
    }

    async fn untracked_slots(&self) -> Result<usize> {
        self.inventory().await
    }

    async fn ensure_tunnel(&self, req: EnsureTunnelRequest) -> Result<ProvisionedTunnel> {
        let mut b = self.journal.ensure(&req).await?;
        match b.activation {
            ActivationMode::Recover => {
                return self
                    .recover_credential(InspectTunnelQuery {
                        tunnel_id: b.tunnel_id,
                        allocation_name: req.allocation_name,
                        allocation_tag: req.allocation_tag,
                    })
                    .await;
            }
            ActivationMode::Blocked => return Err(conflict()),
            ActivationMode::Create => {}
        }
        self.verify_zone(Activation).await?;
        if !self.exists(&b, Activation).await? {
            if b.tunnel_id.is_some() {
                return Err(conflict());
            }
            self.create(&mut b).await?;
        }
        self.provision(&b, true).await
    }

    async fn recover_credential(&self, q: InspectTunnelQuery) -> Result<ProvisionedTunnel> {
        let b = self.journal.lookup(&q).await?;
        if q.tunnel_id.is_none() {
            return Err(conflict());
        }
        // Preserve ownership error precedence even when both checks fail.
        let (exists, zone) =
            tokio::join!(self.exists(&b, Activation), self.verify_zone(Activation));
        if !exists? {
            return Err(conflict());
        }
        zone?;
        self.provision(&b, false).await
    }

    async fn inspect_tunnel(&self, q: InspectTunnelQuery) -> Result<Option<ProviderTunnelStatus>> {
        let Some(mut status) = self.inspect_for_revocation(q.clone()).await? else {
            return Ok(None);
        };
        status.owned_dns_record_ids = self.inspect_residual_dns_records(q).await?;
        Ok(Some(status))
    }

    async fn inspect_for_revocation(
        &self,
        q: InspectTunnelQuery,
    ) -> Result<Option<ProviderTunnelStatus>> {
        let b = self.journal.lookup(&q).await?;
        if !self.exists(&b, Cleanup).await? {
            return Ok(None);
        }
        let id = b.tunnel_id.as_deref().ok_or_else(conflict)?;
        Ok(Some(ProviderTunnelStatus {
            connector_connected: self.connected(id).await?,
            owned_dns_record_ids: Vec::new(),
            tunnel_id: id.into(),
            allocation_name: b.allocation_name,
            allocation_tag: b.allocation_tag,
        }))
    }

    async fn retire_credentials(&self, id: &str) -> Result<()> {
        let b = self.owned(id).await?;
        let req = self.api.endpoint(update_tunnel::UpdateTunnel {
            account_identifier: &self.config.account_id,
            tunnel_id: id,
            params: update_tunnel::Params {
                name: &b.name,
                tunnel_secret: &rand::random::<[u8; 32]>().to_vec(),
                metadata: None,
            },
        })?;
        let updated: tunnels::Tunnel = self.api.one(req, Cleanup).await?;
        self.verify(&b, &updated)
    }

    async fn disconnect_tunnel(&self, id: &str) -> Result<()> {
        self.owned(id).await?;
        let req = self
            .api
            .request(Method::DELETE, &self.path(id, "connections"));
        let result: Value = self.api.one(req, Cleanup).await?;
        if result.is_null() || result.as_object().is_some_and(|object| object.is_empty()) {
            Ok(())
        } else {
            Err(transient())
        }
    }

    async fn inspect_residual_dns_records(&self, q: InspectTunnelQuery) -> Result<Vec<String>> {
        let b = self.journal.lookup(&q).await?;
        self.verify_zone(Cleanup).await?;
        Ok(self.dns(&b, Cleanup).await?.into_iter().collect())
    }

    async fn delete_dns_records(&self, id: &str, ids: &[String]) -> Result<Vec<String>> {
        let b = self.journal.by_id(id).await?;
        self.remove_dns(&b, ids).await
    }

    async fn delete_residual_dns_records(
        &self,
        q: InspectTunnelQuery,
        ids: &[String],
    ) -> Result<Vec<String>> {
        let b = self.journal.lookup(&q).await?;
        self.remove_dns(&b, ids).await
    }

    async fn delete_tunnel(&self, id: &str) -> Result<DeleteTunnelOutcome> {
        let b = self.journal.by_id(id).await?;
        if !self.exists(&b, Cleanup).await? {
            return Ok(DeleteTunnelOutcome::AlreadyAbsent);
        }
        if self.connected(id).await? {
            return Err(ProviderError::ConnectorStillActive);
        }
        let req = self.api.endpoint(delete_tunnel::DeleteTunnel {
            account_identifier: &self.config.account_id,
            tunnel_id: id,
            params: delete_tunnel::Params { cascade: false },
        })?;
        self.api.one::<Value>(req, Cleanup).await?;
        if self.exists(&b, Cleanup).await? {
            return Err(transient());
        }
        Ok(DeleteTunnelOutcome::Deleted)
    }
}
