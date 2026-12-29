use std::path::{Component, Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use talos_error::{ErrorCode, TalosError, TalosResult};
use ts_rs::TS;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(default, deny_unknown_fields)]
pub struct WorktreeConfig {
    #[ts(optional = nullable)]
    pub root: Option<String>,
    pub fetch_before_create: bool,
    pub ask_before_delete: bool,
}

impl Default for WorktreeConfig {
    fn default() -> Self {
        Self {
            root: None,
            fetch_before_create: false,
            ask_before_delete: true,
        }
    }
}

impl WorktreeConfig {
    pub fn normalized(&self) -> Self {
        let root = self
            .root
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        Self {
            root,
            fetch_before_create: self.fetch_before_create,
            ask_before_delete: self.ask_before_delete,
        }
    }

    pub fn validate(&self) -> TalosResult<()> {
        let Some(raw) = self
            .root
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return Ok(());
        };
        if raw.contains('\0') {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "worktree.root must not contain NUL characters",
            ));
        }
        let path = Path::new(raw);
        if !path.is_absolute() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "worktree.root must be an absolute path",
            ));
        }
        if path.parent().is_none() || path.file_name().is_none() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "worktree.root cannot be the filesystem root directory",
            ));
        }
        if path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "worktree.root must not contain '..' path segments",
            ));
        }
        Ok(())
    }

    pub fn effective_root(&self, talos_home: &Path) -> PathBuf {
        self.root
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| talos_home.join("worktrees"))
    }
}
