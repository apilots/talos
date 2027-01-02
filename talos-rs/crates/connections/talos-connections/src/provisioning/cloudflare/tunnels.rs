use std::collections::HashSet;

use ::cloudflare::endpoints::cfd_tunnel::{create_tunnel, list_tunnels, ConfigurationSrc};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::{
    conflict, transient, Activation, Binding, Cleanup, CloudflareProvider, ProvisionedTunnel,
    Purpose, Result,
};

#[derive(Deserialize)]
pub(super) struct Tunnel {
    id: Uuid,
    name: String,
    account_tag: String,
    deleted_at: Option<String>,
    remote_config: Option<bool>,
    config_src: Option<String>,
}

// Cloudflare may omit false flags or materialize empty option maps.
// Normalize only these exact defaults, then compare the entire config.
fn normalize_ingress(config: &mut Value) -> Result<()> {
    let object = config.as_object_mut().ok_or_else(conflict)?;
    if object.get("warp-routing") == Some(&json!({"enabled": false})) {
        object.remove("warp-routing");
    }
    if object.get("originRequest") == Some(&json!({})) {
        object.remove("originRequest");
    }
    let Some([primary, deny]) = object
        .get_mut("ingress")
        .and_then(Value::as_array_mut)
        .map(Vec::as_mut_slice)
    else {
        return Err(conflict());
    };
    let origin = primary
        .get_mut("originRequest")
        .and_then(Value::as_object_mut)
        .ok_or_else(conflict)?;
    origin.entry("noTLSVerify").or_insert(Value::Bool(false));
    let deny = deny.as_object_mut().ok_or_else(conflict)?;
    if deny.get("originRequest") == Some(&json!({})) {
        deny.remove("originRequest");
    }
    Ok(())
}

impl CloudflareProvider {
    pub(super) fn path(&self, id: &str, action: &str) -> String {
        format!(
            "accounts/{}/cfd_tunnel/{id}/{action}",
            self.config.account_id
        )
    }

    async fn list(&self, binding: Option<&Binding>, purpose: Purpose) -> Result<Vec<Tunnel>> {
        let tunnels: Vec<Tunnel> = self
            .api
            .list(purpose, |page| {
                self.api.endpoint(list_tunnels::ListTunnels {
                    account_identifier: &self.config.account_id,
                    params: list_tunnels::Params {
                        name: binding
                            .filter(|b| b.tunnel_id.is_none())
                            .map(|b| b.name.clone()),
                        uuid: binding.and_then(|b| b.tunnel_id.clone()),
                        is_deleted: Some(false),
                        pagination_params: Some(list_tunnels::PaginationParams {
                            page: page as u64,
                            per_page: 100,
                        }),
                        ..Default::default()
                    },
                })
            })
            .await?;
        let mut seen = HashSet::new();
        if tunnels.iter().any(|t| {
            t.account_tag != self.config.account_id || t.deleted_at.is_some() || !seen.insert(t.id)
        }) {
            return Err(conflict());
        }
        Ok(tunnels)
    }

    pub(super) async fn inventory(&self) -> Result<usize> {
        let tunnels = self.list(None, Activation).await?;
        let tracked = self.journal.tracked_tunnels().await?;
        Ok(tunnels
            .iter()
            .filter(|t| !tracked.contains(&t.id.to_string()))
            .count())
    }

    pub(super) fn verify(&self, b: &Binding, t: &Tunnel) -> Result<()> {
        if t.name != b.name
            || t.account_tag != self.config.account_id
            || t.deleted_at.is_some()
            || t.id.is_nil()
            || b.tunnel_id.as_ref().is_none_or(|s| s != &t.id.to_string())
            || t.remote_config == Some(false)
            || t.config_src
                .as_deref()
                .is_some_and(|src| src != "cloudflare")
            || (t.config_src.is_none() && t.remote_config != Some(true))
        {
            return Err(conflict());
        }
        Ok(())
    }

    pub(super) async fn exists(&self, b: &Binding, purpose: Purpose) -> Result<bool> {
        match self.list(Some(b), purpose).await?.as_slice() {
            [] => Ok(false),
            [t] => {
                // An interrupted POST without a durable UUID is ambiguous.
                // Never adopt a name match, even if the label was unpredictable.
                self.verify(b, t)?;
                Ok(true)
            }
            _ => Err(conflict()),
        }
    }

    pub(super) async fn create(&self, b: &mut Binding) -> Result<()> {
        let req = self.api.endpoint(create_tunnel::CreateTunnel {
            account_identifier: &self.config.account_id,
            params: create_tunnel::Params {
                name: &b.name,
                config_src: &ConfigurationSrc::Cloudflare,
                tunnel_secret: &rand::random::<[u8; 32]>().to_vec(),
                metadata: None,
            },
        })?;
        let tunnel: Tunnel = self.api.one(req, Activation).await?;
        b.tunnel_id = Some(tunnel.id.to_string());
        self.verify(b, &tunnel)?;
        self.journal.record_tunnel(b).await
    }

    pub(super) async fn connected(&self, id: &str) -> Result<bool> {
        let req = self.api.request(Method::GET, &self.path(id, "connections"));
        let replicas: Vec<Value> = self.api.one(req, Cleanup).await?;
        Ok(!replicas.is_empty())
    }

    pub(super) async fn provision(
        &self,
        b: &Binding,
        configure: bool,
    ) -> Result<ProvisionedTunnel> {
        let id = b.tunnel_id.as_deref().ok_or_else(conflict)?;
        let hostname = b.hostname.clone();
        let config = json!({"ingress": [{
            "hostname": hostname, "service": format!("https://127.0.0.1:{}", self.config.origin_port),
            "originRequest": {
                "originServerName": self.config.origin_server_name,
                "caPool": self.config.ca_pool,
                "noTLSVerify": false
            }
        }, {"service": "http_status:404"}]});
        let path = self.path(id, "configurations");
        if configure {
            let put = self
                .api
                .request(Method::PUT, &path)
                .json(&json!({"config": config}));
            self.api.one::<Value>(put, Activation).await?;
        }
        let verify_ingress = async {
            let read = self.api.request(Method::GET, &path);
            let mut current: Value = self.api.one(read, Activation).await?;
            normalize_ingress(current.get_mut("config").ok_or_else(conflict)?)?;
            if current["config"] != config || current.get("tunnel_id").is_some_and(|v| v != id) {
                return Err(conflict());
            }
            Ok(())
        };
        let dns = if configure {
            verify_ingress.await?;
            self.dns(b, Activation).await?
        } else {
            let (ingress, dns) = tokio::join!(verify_ingress, self.dns(b, Activation));
            ingress?;
            dns?
        };
        let record = match dns {
            Some(record) => record,
            None if configure && b.dns_record_ids.is_empty() => self.create_dns(b, id).await?,
            None => return Err(conflict()),
        };
        if configure && b.dns_record_ids.is_empty() {
            self.journal.record_dns(b, &record).await?;
        }
        let token = self.api.request(Method::GET, &self.path(id, "token"));
        let credential: String = self.api.one(token, Activation).await?;
        if credential.is_empty()
            || credential.len() > 16384
            || !credential.bytes().all(|c| c.is_ascii_graphic())
        {
            return Err(transient());
        }
        Ok(ProvisionedTunnel {
            tunnel_id: id.into(),
            hostname,
            dns_record_ids: vec![record],
            connector_credential: credential,
        })
    }
}
