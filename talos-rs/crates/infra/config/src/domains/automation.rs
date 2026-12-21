use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Configuration for application-owned scheduled maintenance.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct AutomationConfig {
    /// Pause state belongs to the host that owns the maintenance callback.
    pub profile_usage_retention_paused_hosts: BTreeSet<String>,
    pub dream_memory_maintenance_paused_hosts: BTreeSet<String>,
    pub profile_usage_retention: ProfileUsageRetentionConfig,
    pub dream_memory_maintenance: DreamMemoryMaintenanceConfig,
}

/// Bounded global schedule for Dream Memory formation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct DreamMemoryMaintenanceConfig {
    pub cron: String,
    pub batch_size: usize,
    pub max_batches: usize,
}

impl Default for DreamMemoryMaintenanceConfig {
    fn default() -> Self {
        Self {
            cron: "0 30 3 * * *".to_string(),
            batch_size: 50,
            max_batches: 10,
        }
    }
}

/// Retention policy for finalized rows in `profile_turn_usage`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ProfileUsageRetentionConfig {
    pub cron: String,

    pub retention_days: u32,

    pub batch_size: usize,

    pub max_batches: usize,
}

impl Default for ProfileUsageRetentionConfig {
    fn default() -> Self {
        Self {
            cron: "0 15 3 * * 1".to_string(),
            retention_days: 366,
            batch_size: 1_000,
            max_batches: 10,
        }
    }
}
