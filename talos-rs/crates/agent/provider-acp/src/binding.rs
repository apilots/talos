use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use talos_agent::{AgentResult, AgentSessionContext};
use talos_error::{ErrorCode, TalosError};
use talos_fs::{FilePermissions, FileSystem, WriteOptions};

use crate::prompt::ContextRevision;

/// Native identity, permission baseline and exact fork coordinates. Message content stays in the Agent.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    #[serde(default, skip_serializing_if = "ContextRevision::is_empty")]
    pub(crate) context: ContextRevision,
    pub(crate) cwd: PathBuf,
    pub(crate) session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) restore_mode: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) turn_ends: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) forked_from: Option<(String, String)>,
}

impl Binding {
    pub(crate) fn new(cwd: PathBuf, session_id: String) -> Self {
        Self {
            context: ContextRevision::default(),
            cwd,
            session_id,
            restore_mode: None,
            turn_ends: BTreeMap::new(),
            forked_from: None,
        }
    }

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
        self.write(path, WriteOptions::default())
    }

    pub(crate) fn create(&self, path: &Path) -> AgentResult<()> {
        self.write(path, WriteOptions::create_new())
    }

    fn write(&self, path: &Path, options: WriteOptions) -> AgentResult<()> {
        talos_fs::write_json_pretty_with(
            path,
            self,
            options.with_permissions(FilePermissions::unix(0o600)),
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
