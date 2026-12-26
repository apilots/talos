use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use talos_error::{ErrorCode, TalosError, TalosResult};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConnectionsConfig {
    pub base_url: String,
    pub trusted_ca_file: Option<PathBuf>,
    pub registration: Option<ConnectionsRegistration>,
}

impl Default for ConnectionsConfig {
    fn default() -> Self {
        Self {
            base_url: "https://connections.talos.love".into(),
            trusted_ca_file: None,
            registration: None,
        }
    }
}

/// The issuer is bound to the credential at enrollment, independently of the destination.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionsRegistration {
    pub node_id: String,
    pub issuer: String,
    pub credential_file: PathBuf,
}

impl ConnectionsRegistration {
    /// Verify the destination before reading or sending a saved credential.
    pub fn verify_issuer(&self, destination: &str) -> TalosResult<()> {
        if origin(&self.issuer)?.origin() != origin(destination)?.origin() {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Computer registration belongs to a different Connections origin.",
            ));
        }
        Ok(())
    }
}

impl ConnectionsConfig {
    pub fn validate(&self) -> TalosResult<()> {
        let destination = origin(&self.base_url)?;
        if self
            .trusted_ca_file
            .as_ref()
            .is_some_and(|path| path.as_os_str().is_empty())
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Connections CA file must be nonempty.",
            ));
        }
        if let Some(registration) = &self.registration {
            registration.verify_issuer(&self.base_url)?;
            if registration.node_id.trim().is_empty()
                || registration.node_id == "local"
                || destination.scheme() != "https"
                || registration.credential_file.as_os_str().is_empty()
            {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Computer registration requires a node ID, matching HTTPS issuer and credential file.",
                ));
            }
        }
        Ok(())
    }
}

pub(crate) fn origin(raw: &str) -> TalosResult<url::Url> {
    let error = || {
        crate::validate::invalid(
            "Connections requires HTTP(S) origins without credentials, paths, queries or fragments",
        )
    };
    let url = url::Url::parse(raw).map_err(|_| error())?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || raw.split_once("://").is_none_or(|(_, authority)| {
            authority.trim_end_matches('/').contains(['/', '@', '\\']) || authority.ends_with("//")
        })
        || raw.chars().any(char::is_whitespace)
    {
        return Err(error());
    }
    Ok(url)
}

#[cfg(test)]
#[path = "connections_tests.rs"]
mod tests;
