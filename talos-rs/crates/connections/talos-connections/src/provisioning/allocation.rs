//! Control owns tenant scoping, generation checks, labels and durable receipts.
//! Provider implementations receive only opaque tags and resource metadata.
use std::collections::HashSet;

use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{
    CloudflareConfig, CloudflareProvider, EnsureTunnelRequest, InspectTunnelQuery, ProviderError,
};
use crate::{ConnectionsStore, RouteBindingState, StoredRouteBinding};

type Result<T> = std::result::Result<T, ProviderError>;

fn conflict() -> ProviderError {
    ProviderError::UnownedResource {
        reason: "Allocation identity mismatch.".into(),
    }
}

fn transient() -> ProviderError {
    ProviderError::Transient("Cannot verify allocation journal.".into())
}

/// Keep the original deterministic allocation name across retries and upgrades.
pub fn deterministic_allocation_name(node_id: &str, revision: u64) -> String {
    let mut hash = Sha256::new();
    hash.update(b"talos-tunnel-allocation-v1:");
    hash.update(node_id.as_bytes());
    hash.update(b":");
    hash.update(revision.to_le_bytes());
    label(hash)
}

fn label(hash: Sha256) -> String {
    format!(
        "tl-{:032x}",
        u128::from_be_bytes(hash.finalize()[..16].try_into().expect("16 bytes"))
    )
}

fn field(hash: &mut Sha256, value: &str) {
    hash.update((value.len() as u64).to_be_bytes());
    hash.update(value.as_bytes());
}

fn allocation_tag(owner: &str, node: &str, id: &str, name: &str, revision: u64) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"talos-allocation-tag-v1");
    for part in [owner, node, id, name] {
        field(&mut hash, part);
    }
    hash.update(revision.to_be_bytes());
    hash.finalize().into()
}

fn tag(b: &StoredRouteBinding) -> [u8; 32] {
    allocation_tag(
        &b.owner_user_id,
        &b.node_id,
        &b.allocation_id,
        &b.allocation_name,
        b.revision,
    )
}

impl EnsureTunnelRequest {
    pub(super) fn for_binding(b: &StoredRouteBinding) -> Self {
        Self {
            allocation_tag: tag(b),
            revision: b.revision,
            allocation_id: b.allocation_id.clone(),
            allocation_name: b.allocation_name.clone(),
        }
    }
}

impl InspectTunnelQuery {
    pub(super) fn for_binding(b: &StoredRouteBinding) -> Self {
        Self {
            tunnel_id: b.tunnel_id.clone(),
            allocation_name: b.allocation_name.clone(),
            allocation_tag: tag(b),
        }
    }

    pub(super) fn for_cleanup(job: &crate::store::StoredCleanupJob) -> Self {
        Self {
            tunnel_id: job.tunnel_id.clone(),
            allocation_name: job.allocation_name.clone(),
            allocation_tag: allocation_tag(
                &job.owner_user_id,
                &job.node_id,
                &job.allocation_id,
                &job.allocation_name,
                job.revision,
            ),
        }
    }
}

pub(super) enum ActivationMode {
    Create,
    Recover,
    Blocked,
}

pub(super) struct Allocation {
    pub(super) allocation_tag: [u8; 32],
    pub(super) allocation_name: String,
    pub(super) name: String,
    pub(super) hostname: String,
    pub(super) tunnel_id: Option<String>,
    pub(super) dns_record_ids: Vec<String>,
    pub(super) activation: ActivationMode,
    marker_prefix: Sha256,
}

impl Allocation {
    pub(super) fn comment(&self, id: &str) -> String {
        marker(&self.marker_prefix, id)
    }
}

fn marker(prefix: &Sha256, scope: &str) -> String {
    let mut hash = prefix.clone();
    field(&mut hash, scope);
    label(hash)
}

pub(super) struct AllocationJournal {
    store: ConnectionsStore,
    account_id: String,
    zone_id: String,
    zone_name: String,
}

impl CloudflareProvider {
    pub fn new(
        store: ConnectionsStore,
        config: CloudflareConfig,
        api_token: String,
    ) -> std::result::Result<Self, ProviderError> {
        let journal = AllocationJournal {
            store,
            account_id: config.account_id.clone(),
            zone_id: config.zone_id.clone(),
            zone_name: config.zone_name.clone(),
        };
        Self::from_journal(journal, config, api_token)
    }
}

impl AllocationJournal {
    async fn unique(&self, nodes: &[String]) -> Result<StoredRouteBinding> {
        let [node] = nodes else {
            return Err(conflict());
        };
        let b = self
            .store
            .get_route_binding(node)
            .await
            .map_err(|_| transient())?
            .ok_or_else(conflict)?;
        if b.state == RouteBindingState::Retired {
            return Err(conflict());
        }
        Ok(b)
    }

    async fn read(&self, name: &str, expected: [u8; 32]) -> Result<StoredRouteBinding> {
        let nodes: Vec<String> = sqlx::query_scalar(
            "SELECT node_id FROM computer_route_bindings WHERE allocation_name = ? AND state <> 'retired' LIMIT 2"
        ).bind(name).fetch_all(self.store.pool()).await.map_err(|_| transient())?;
        let b = self.unique(&nodes).await?;
        if b.allocation_name != name || tag(&b) != expected {
            return Err(conflict());
        }
        Ok(b)
    }

    fn project(&self, b: StoredRouteBinding) -> Result<Allocation> {
        // Preserve the deployed marker transcript, including field order and framing.
        let mut prefix = Sha256::new();
        for part in [
            "talos-cf-v1",
            &self.account_id,
            &self.zone_id,
            &b.allocation_id,
            &b.allocation_name,
            &b.node_id,
            &b.owner_user_id,
        ] {
            field(&mut prefix, part);
        }
        let hostname = format!("{}.{}", marker(&prefix, "host"), self.zone_name);
        if b.hostname.as_ref().is_some_and(|h| h != &hostname)
            || b.tunnel_id
                .as_ref()
                .is_some_and(|id| Uuid::parse_str(id).is_err())
        {
            return Err(conflict());
        }
        Ok(Allocation {
            allocation_tag: tag(&b),
            allocation_name: b.allocation_name,
            name: marker(&prefix, "tunnel"),
            hostname,
            marker_prefix: prefix,
            tunnel_id: b.tunnel_id,
            dns_record_ids: b.dns_record_ids,
            activation: match b.state {
                RouteBindingState::Provisioning => ActivationMode::Create,
                RouteBindingState::Starting | RouteBindingState::Ready => ActivationMode::Recover,
                _ => ActivationMode::Blocked,
            },
        })
    }

    pub(super) async fn ensure(&self, req: &EnsureTunnelRequest) -> Result<Allocation> {
        let b = self.read(&req.allocation_name, req.allocation_tag).await?;
        if b.revision != req.revision || b.allocation_id != req.allocation_id {
            return Err(conflict());
        }
        self.project(b)
    }

    pub(super) async fn lookup(&self, query: &InspectTunnelQuery) -> Result<Allocation> {
        let b = self
            .read(&query.allocation_name, query.allocation_tag)
            .await?;
        if query.tunnel_id.is_some() && query.tunnel_id != b.tunnel_id {
            return Err(conflict());
        }
        self.project(b)
    }

    pub(super) async fn by_id(&self, id: &str) -> Result<Allocation> {
        let nodes: Vec<String> = sqlx::query_scalar(
            "SELECT node_id FROM computer_route_bindings WHERE tunnel_id = ? AND state <> 'retired' LIMIT 2"
        ).bind(id).fetch_all(self.store.pool()).await.map_err(|_| transient())?;
        let b = self.unique(&nodes).await?;
        if b.tunnel_id.as_deref() != Some(id) {
            return Err(conflict());
        }
        self.project(b)
    }

    pub(super) async fn tracked_tunnels(&self) -> Result<HashSet<String>> {
        // Subtract at most one confirmed object per occupied reservation.
        let tracked: Vec<String> = sqlx::query_scalar(
            "SELECT MIN(tunnel_id) FROM (
                SELECT node_id, revision, tunnel_id FROM computer_route_bindings
                WHERE state <> 'retired' AND tunnel_id IS NOT NULL
                UNION ALL SELECT node_id, revision, tunnel_id FROM computer_route_cleanup_jobs
                WHERE state NOT IN ('completed','cancelled') AND tunnel_id IS NOT NULL
            ) GROUP BY node_id, revision HAVING COUNT(DISTINCT tunnel_id) = 1",
        )
        .fetch_all(self.store.pool())
        .await
        .map_err(|_| transient())?;
        Ok(tracked.into_iter().collect())
    }

    pub(super) async fn record_tunnel(&self, allocation: &Allocation) -> Result<()> {
        let b = self
            .read(&allocation.allocation_name, allocation.allocation_tag)
            .await?;
        // Persist an in-flight POST even if unlink began. A draining allocation
        // needs the UUID for cleanup but cannot continue provisioning.
        let state: Option<String> = sqlx::query_scalar(
            "UPDATE computer_route_bindings
            SET tunnel_id = ?, hostname = ? WHERE node_id = ? AND owner_user_id = ?
            AND revision = ? AND allocation_id = ? AND allocation_name = ?
            AND state <> 'retired' AND tunnel_id IS NULL
            AND NOT EXISTS (SELECT 1 FROM computer_route_bindings WHERE tunnel_id = ?)
            RETURNING state",
        )
        .bind(&allocation.tunnel_id)
        .bind(&allocation.hostname)
        .bind(&b.node_id)
        .bind(&b.owner_user_id)
        .bind(b.revision as i64)
        .bind(&b.allocation_id)
        .bind(&b.allocation_name)
        .bind(&allocation.tunnel_id)
        .fetch_optional(self.store.pool())
        .await
        .map_err(|_| transient())?;
        if state.as_deref() != Some("provisioning") {
            return Err(conflict());
        }
        Ok(())
    }

    pub(super) async fn record_dns(&self, allocation: &Allocation, record: &str) -> Result<()> {
        let b = self
            .read(&allocation.allocation_name, allocation.allocation_tag)
            .await?;
        let ids = serde_json::to_string(&[record]).map_err(|_| transient())?;
        let update = sqlx::query(
            "UPDATE computer_route_bindings SET dns_records_json = ?
            WHERE node_id = ? AND owner_user_id = ? AND allocation_id = ? AND allocation_name = ?
            AND revision = ? AND tunnel_id = ? AND state = 'provisioning' AND dns_records_json = '[]'",
        )
        .bind(ids)
        .bind(&b.node_id)
        .bind(&b.owner_user_id)
        .bind(&b.allocation_id)
        .bind(&b.allocation_name)
        .bind(b.revision as i64)
        .bind(&allocation.tunnel_id)
        .execute(self.store.pool())
        .await
        .map_err(|_| transient())?;
        if update.rows_affected() != 1 {
            return Err(conflict());
        }
        Ok(())
    }
}
