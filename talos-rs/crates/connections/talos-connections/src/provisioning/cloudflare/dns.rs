use ::cloudflare::endpoints::dns::dns::{
    DeleteDnsRecord, DeleteDnsRecordResponse, ListDnsRecords, ListDnsRecordsParams,
};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{
    conflict, tag, transient, Activation, Binding, Cleanup, CloudflareProvider, Purpose, Result,
};

#[derive(Deserialize)]
struct Record {
    id: String,
    name: String,
    #[serde(rename = "type")]
    kind: String,
    content: String,
    proxied: bool,
    comment: Option<String>,
}

impl CloudflareProvider {
    pub(super) async fn verify_zone(&self, purpose: Purpose) -> Result<()> {
        let req = self
            .api
            .request(Method::GET, &format!("zones/{}", self.config.zone_id));
        let zone: Value = self.api.one(req, purpose).await?;
        if zone["id"] != self.config.zone_id
            || zone["name"] != self.config.zone_name
            || zone["account"]["id"] != self.config.account_id
        {
            return Err(conflict());
        }
        Ok(())
    }

    fn verify_record(&self, b: &Binding, record: &Record) -> Result<()> {
        let id = b.tunnel_id.as_deref().ok_or_else(conflict)?;
        if !tag(&record.id)
            || record.name != b.hostname
            || record.kind != "CNAME"
            || !record.proxied
            || record.content != format!("{id}.cfargotunnel.com")
            || record.comment.as_ref() != Some(&b.comment(id))
            || (!b.dns_record_ids.is_empty()
                && b.dns_record_ids.as_slice() != std::slice::from_ref(&record.id))
        {
            return Err(conflict());
        }
        Ok(())
    }

    pub(super) async fn dns(&self, b: &Binding, purpose: Purpose) -> Result<Option<String>> {
        let records: Vec<Record> = self
            .api
            .list(purpose, |page| {
                self.api.endpoint(ListDnsRecords {
                    zone_identifier: &self.config.zone_id,
                    params: ListDnsRecordsParams {
                        name: Some(b.hostname.clone()),
                        page: Some(page as u32),
                        per_page: Some(100),
                        ..Default::default()
                    },
                })
            })
            .await?;
        match records.as_slice() {
            [] => Ok(None),
            [record] => {
                self.verify_record(b, record)?;
                Ok(Some(record.id.clone()))
            }
            _ => Err(conflict()),
        }
    }

    pub(super) async fn create_dns(&self, b: &Binding, id: &str) -> Result<String> {
        // The SDK's CreateDnsRecordParams has no ownership comment.
        let req = self
            .api
            .request(
                Method::POST,
                &format!("zones/{}/dns_records", self.config.zone_id),
            )
            .json(&json!({
                "type": "CNAME", "name": b.hostname.clone(), "proxied": true,
                "content": format!("{id}.cfargotunnel.com"), "ttl": 1, "comment": b.comment(id)
            }));
        let created: Record = self.api.one(req, Activation).await?;
        self.verify_record(b, &created)?;
        if self.dns(b, Activation).await?.as_ref() != Some(&created.id) {
            return Err(transient());
        }
        Ok(created.id)
    }

    pub(super) async fn remove_dns(&self, b: &Binding, ids: &[String]) -> Result<Vec<String>> {
        self.verify_zone(Cleanup).await?;
        let [id] = ids else {
            return Err(conflict());
        };
        if !tag(id) || (!b.dns_record_ids.is_empty() && b.dns_record_ids != ids) {
            return Err(conflict());
        }
        let current = self.dns(b, Cleanup).await?;
        if current.as_ref().is_some_and(|actual| actual != id) {
            return Err(conflict());
        }
        // A record renamed between attempts is not evidence of absence.
        let path = format!("zones/{}/dns_records/{id}", self.config.zone_id);
        if let Some(record) = self.api.dns_by_id::<Record>(&path).await? {
            self.verify_record(b, &record)?;
            if record.id != *id || current.is_none() {
                return Err(conflict());
            }
            let req = self.api.endpoint(DeleteDnsRecord {
                zone_identifier: &self.config.zone_id,
                identifier: id,
            })?;
            let deleted: DeleteDnsRecordResponse = self.api.one(req, Cleanup).await?;
            if deleted.id != *id {
                return Err(conflict());
            }
            if self.api.dns_by_id::<Record>(&path).await?.is_some() {
                return Ok(ids.to_vec());
            }
        }
        Ok(self.dns(b, Cleanup).await?.into_iter().collect())
    }
}
