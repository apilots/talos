use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use talos_agent::{AgentResult, AgentSessionContext};
use talos_error::{ErrorCode, TalosError};
use talos_fs::{FilePermissions, FileSystem, WriteOptions};

/// Only the native identity and its immutable working directory are durable here.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    pub(crate) cwd: PathBuf,
    pub(crate) session_id: String,
}

impl Binding {
    pub(crate) fn load(path: &Path) -> AgentResult<Option<Self>> {
        talos_fs::std_fs()
            .read_file(path)?
            .map(|contents| {
                serde_json::from_str(&contents).map_err(|error| {
                    TalosError::internal_with_source("Invalid ACP Agent session binding", error)
                })
            })
            .transpose()
    }

    pub(crate) fn save(&self, path: &Path) -> AgentResult<()> {
        talos_fs::write_json_pretty_with(
            path,
            self,
            WriteOptions::default().with_permissions(FilePermissions::unix(0o600)),
        )
    }

    pub(crate) fn require_cwd(&self, cwd: &Path) -> AgentResult<()> {
        if self.cwd != cwd {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "ACP Agent session is bound to its original working directory",
            ));
        }
        Ok(())
    }
}

pub(crate) fn path(root: &Path, provider: &str, context: &AgentSessionContext) -> PathBuf {
    let mut hash = Sha256::new();
    for value in [
        provider,
        &context.workspace.workspace_id,
        &context.workspace.user_id,
        &context.agent_id,
        &context.session_id,
    ] {
        hash.update((value.len() as u64).to_be_bytes());
        hash.update(value.as_bytes());
    }
    root.join(format!("{:x}.json", hash.finalize()))
}
