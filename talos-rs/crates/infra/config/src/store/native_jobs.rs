//! Host-owned native maintenance pause state, independent of Server business storage.
use super::{nested_mapping, parse_yaml_root, YamlConfigStore};
use crate::AutomationConfig;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_fs::FileSystem;

impl YamlConfigStore {
    pub fn load_native_job_pauses(&self, host: &str) -> TalosResult<Vec<String>> {
        validate_host(host)?;
        if !self.config_path.try_exists().map_err(|error| {
            TalosError::internal_with_source("Inspect maintenance pause settings.", error)
        })? {
            return Ok(Vec::new());
        }
        let root = parse_yaml_root(&self.read_config_text()?)?;
        let config: AutomationConfig = root
            .get("automation")
            .map(|value| serde_yaml::from_value(value.clone()))
            .transpose()
            .map_err(|error| {
                TalosError::internal_with_source("Read maintenance pause settings.", error)
            })?
            .unwrap_or_default();
        Ok([
            (
                "dream-memory-maintenance",
                config.dream_memory_maintenance_paused_hosts,
            ),
            (
                "profile-usage-retention",
                config.profile_usage_retention_paused_hosts,
            ),
        ]
        .into_iter()
        .filter_map(|(job, hosts)| hosts.contains(host).then_some(job.into()))
        .collect())
    }

    /// Persist before changing the live scheduler; preserve other hosts and deployment settings.
    pub fn set_native_job_paused(&self, host: &str, job: &str, paused: bool) -> TalosResult<()> {
        validate_host(host)?;
        let _lock = talos_fs::std_fs().with_file_lock(&self.lock_path())?;
        let mut root = parse_yaml_root(&self.read_config_text()?)?;
        let root_map = root
            .as_mapping_mut()
            .ok_or_else(|| TalosError::internal("Config root is not a YAML mapping."))?;
        let automation = nested_mapping(root_map, "automation")?;
        let key = match job {
            "profile-usage-retention" => "profile_usage_retention_paused_hosts",
            "dream-memory-maintenance" => "dream_memory_maintenance_paused_hosts",
            _ => {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Unknown maintenance job.",
                ))
            }
        };
        let mut hosts: std::collections::BTreeSet<String> = automation
            .get(key)
            .map(|value| serde_yaml::from_value(value.clone()))
            .transpose()
            .map_err(|error| {
                TalosError::internal_with_source("Read maintenance pause settings.", error)
            })?
            .unwrap_or_default();
        if paused {
            hosts.insert(host.into());
        } else {
            hosts.remove(host);
        }
        automation.insert(
            serde_yaml::Value::String(key.into()),
            serde_yaml::to_value(hosts).map_err(|error| {
                TalosError::internal_with_source("Encode maintenance pause settings.", error)
            })?,
        );
        let text = serde_yaml::to_string(&root).map_err(|error| {
            TalosError::internal_with_source("Save maintenance pause settings.", error)
        })?;
        talos_fs::std_fs().write_file(&self.config_path, &text)
    }
}

fn validate_host(host: &str) -> TalosResult<()> {
    if host.trim().is_empty() {
        Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "An execution instance is required.",
        ))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_patch_preserves_other_hosts_schedules_and_environment_placeholders() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("talos.yaml");
        std::fs::write(&path, "timezone: ${TASK_TIMEZONE}\nautomation:\n  dream_memory_maintenance:\n    cron: '0 30 3 * * *'\n  dream_memory_maintenance_paused_hosts: [other]\n").unwrap();
        let store = YamlConfigStore::new(path.clone());
        store
            .set_native_job_paused("current", "dream-memory-maintenance", true)
            .unwrap();
        store
            .set_native_job_paused("current", "profile-usage-retention", true)
            .unwrap();
        store
            .set_native_job_paused("current", "dream-memory-maintenance", false)
            .unwrap();
        let reopened = YamlConfigStore::new(path.clone());
        assert_eq!(
            reopened.load_native_job_pauses("current").unwrap(),
            vec!["profile-usage-retention"]
        );
        assert_eq!(
            reopened.load_native_job_pauses("other").unwrap(),
            vec!["dream-memory-maintenance"]
        );
        let root = parse_yaml_root(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(root["timezone"].as_str(), Some("${TASK_TIMEZONE}"));
        assert_eq!(
            root["automation"]["dream_memory_maintenance"]["cron"].as_str(),
            Some("0 30 3 * * *")
        );
    }
}
