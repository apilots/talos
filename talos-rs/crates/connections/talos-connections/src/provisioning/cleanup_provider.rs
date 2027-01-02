use crate::provisioning::demand::ConnectorManager;
use crate::provisioning::provider::{InspectTunnelQuery, ProviderError};
use crate::store::{CleanupReason, StoredCleanupJob};

impl ConnectorManager {
    pub(super) async fn execute_provider_deletion(
        &self,
        job: &mut StoredCleanupJob,
    ) -> Result<(), ProviderError> {
        let query = InspectTunnelQuery::for_cleanup(job);
        let forced = matches!(
            job.reason,
            CleanupReason::Unlinked | CleanupReason::AbandonedCreate
        );
        let inspect = if forced {
            self.provisioner.inspect_for_revocation(query.clone())
        } else {
            self.provisioner.inspect_tunnel(query.clone())
        };
        let Some(status) = self.call_provider("inspect_tunnel", inspect).await? else {
            return self.reconcile_residual_dns_without_tunnel(job, query).await;
        };

        Self::verify_owned_tunnel_status(&status, &query)?;

        let tunnel_id = status.tunnel_id.clone();
        job.tunnel_id = Some(tunnel_id.clone());
        Self::merge_unique_dns_ids(&mut job.dns_record_ids, status.owned_dns_record_ids);

        let owned_query = InspectTunnelQuery {
            tunnel_id: Some(tunnel_id.clone()),
            ..query
        };
        if forced {
            self.call_provider(
                "retire_credentials",
                self.provisioner.retire_credentials(&tunnel_id),
            )
            .await?;
            self.call_provider(
                "disconnect_tunnel",
                self.provisioner.disconnect_tunnel(&tunnel_id),
            )
            .await?;
            match self
                .call_provider(
                    "inspect_tunnel",
                    self.provisioner.inspect_for_revocation(owned_query.clone()),
                )
                .await?
            {
                Some(rechecked) => {
                    Self::verify_owned_tunnel_status(&rechecked, &owned_query)?;
                    Self::merge_unique_dns_ids(
                        &mut job.dns_record_ids,
                        rechecked.owned_dns_record_ids,
                    );
                    if rechecked.tunnel_id != tunnel_id {
                        return Err(ProviderError::UnownedResource {
                            reason: "Tunnel identity changed during disconnect.".into(),
                        });
                    }
                    if rechecked.connector_connected {
                        return Err(ProviderError::ConnectorStillActive);
                    }
                }
                None => {
                    return self
                        .reconcile_residual_dns_without_tunnel(job, owned_query)
                        .await;
                }
            }
        }

        // DNS conflicts must isolate records without delaying forced revocation.
        let extra_dns = self
            .call_provider(
                "inspect_residual_dns_records",
                self.provisioner
                    .inspect_residual_dns_records(owned_query.clone()),
            )
            .await?;
        Self::merge_unique_dns_ids(&mut job.dns_record_ids, extra_dns);

        if !forced {
            if status.connector_connected {
                return Err(ProviderError::ConnectorStillActive);
            }
            self.call_provider(
                "retire_credentials",
                self.provisioner.retire_credentials(&tunnel_id),
            )
            .await?;
        }

        if !job.dns_record_ids.is_empty() {
            let remaining = self
                .call_provider(
                    "delete_dns_records",
                    self.provisioner
                        .delete_dns_records(&tunnel_id, &job.dns_record_ids),
                )
                .await?;
            job.dns_record_ids = remaining;
            if !job.dns_record_ids.is_empty() {
                return Err(ProviderError::Transient(format!(
                    "partial DNS cleanup: {} record(s) remain",
                    job.dns_record_ids.len()
                )));
            }
        }

        self.call_provider("delete_tunnel", self.provisioner.delete_tunnel(&tunnel_id))
            .await?;

        let confirm = self
            .call_provider(
                "inspect_tunnel",
                self.provisioner.inspect_tunnel(owned_query.clone()),
            )
            .await?;
        if confirm.is_some() {
            return Err(ProviderError::Transient(
                "provider tunnel still present after delete".to_owned(),
            ));
        }

        self.reconcile_residual_dns_without_tunnel(job, owned_query)
            .await
    }

    async fn reconcile_residual_dns_without_tunnel(
        &self,
        job: &mut StoredCleanupJob,
        query: InspectTunnelQuery,
    ) -> Result<(), ProviderError> {
        let discovered = self
            .call_provider(
                "inspect_residual_dns_records",
                self.provisioner.inspect_residual_dns_records(query.clone()),
            )
            .await?;
        Self::merge_unique_dns_ids(&mut job.dns_record_ids, discovered);

        if !job.dns_record_ids.is_empty() {
            let remaining = self
                .call_provider(
                    "delete_residual_dns_records",
                    self.provisioner
                        .delete_residual_dns_records(query.clone(), &job.dns_record_ids),
                )
                .await?;
            job.dns_record_ids = remaining;
            if !job.dns_record_ids.is_empty() {
                return Err(ProviderError::Transient(format!(
                    "partial residual DNS cleanup: {} record(s) remain",
                    job.dns_record_ids.len()
                )));
            }
        }

        let still_present = self
            .call_provider(
                "inspect_residual_dns_records",
                self.provisioner.inspect_residual_dns_records(query),
            )
            .await?;
        if !still_present.is_empty() {
            Self::merge_unique_dns_ids(&mut job.dns_record_ids, still_present);
            return Err(ProviderError::Transient(format!(
                "residual DNS cleanup incomplete: {} record(s) still present",
                job.dns_record_ids.len()
            )));
        }

        Ok(())
    }
}
