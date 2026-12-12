use chrono::Utc;
use serde_json::{json, Value};
use talos_error::{TalosError, TalosResult};
use talos_types::TalosConfig;

use super::types::EffectiveUserWorkspace;
use talos_auth::Actor;

#[derive(Clone)]
pub struct EffectiveWorkspaceResolver {
    base_config: TalosConfig,
    workspace: Option<talos_config::EffectiveWorkspace>,
}

impl EffectiveWorkspaceResolver {
    pub fn new(base_config: TalosConfig) -> Self {
        Self {
            base_config,
            workspace: None,
        }
    }

    pub fn with_workspace(mut self, workspace: talos_config::EffectiveWorkspace) -> Self {
        self.workspace = Some(workspace);
        self
    }

    pub fn resolve_for_actor(&self, actor: &Actor) -> TalosResult<EffectiveUserWorkspace> {
        self.resolve_for_user_id(
            &actor.user_id,
            actor.username.clone(),
            self.base_config.default_workspace_id(),
        )
    }

    pub async fn write_profile_snapshot(
        &self,
        workspace: &EffectiveUserWorkspace,
    ) -> TalosResult<()> {
        let path = workspace.user_workspace_dir.join("profile.json");
        if profile_snapshot_matches(&path, workspace).await? {
            return Ok(());
        }
        let payload = json!({
            "user_id": workspace.user_id,
            "username": workspace.username,
            "updated_at_ms": Utc::now().timestamp_millis(),
        });
        talos_fs::write_file(
            &path,
            &serde_json::to_string_pretty(&payload).map_err(|err| {
                TalosError::internal_with_source(
                    "Failed to serialize the workspace profile; technical details were withheld.",
                    err,
                )
            })?,
        )
        .await
    }

    fn resolve_for_user_id(
        &self,
        user_id: &str,
        username: Option<String>,
        workspace_id: &str,
    ) -> TalosResult<EffectiveUserWorkspace> {
        let resolved = match &self.workspace {
            Some(workspace) => {
                if workspace.user_id != user_id {
                    return Err(TalosError::authorization_denied());
                }
                workspace.clone()
            }
            None => self.base_config.resolve_workspace(workspace_id, user_id)?,
        };
        let mut config = self.base_config.clone();
        config.worker.agent.kernel.workspace_dir = resolved.root.to_string_lossy().into_owned();

        let base_workspace_dir = self
            .base_config
            .workspace_root_prefix(&resolved.workspace_id)?;
        Ok(EffectiveUserWorkspace {
            workspace_id: resolved.workspace_id,
            user_id: resolved.user_id,
            username,
            base_workspace_dir,
            user_workspace_dir: resolved.root,
            config,
        })
    }
}

async fn profile_snapshot_matches(
    path: &std::path::Path,
    workspace: &EffectiveUserWorkspace,
) -> TalosResult<bool> {
    let Some(content) = talos_fs::read_file(path).await? else {
        return Ok(false);
    };
    let value: Value = match serde_json::from_str(&content) {
        Ok(value) => value,
        Err(_) => return Ok(false),
    };
    let username_matches = match &workspace.username {
        Some(username) => value.get("username").and_then(Value::as_str) == Some(username.as_str()),
        None => value.get("username").is_some_and(Value::is_null),
    };
    Ok(
        value.get("user_id").and_then(Value::as_str) == Some(workspace.user_id.as_str())
            && username_matches,
    )
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
