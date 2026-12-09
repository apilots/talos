//! Logging policy belongs to configuration; the writer only consumes its limits.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LoggingConfig {
    pub level: String,
    pub format: String,
    pub file: Option<String>,
    pub stdout: bool,
    /// Retain validated upstream model request IDs in private diagnostics.
    pub upstream_request_id: bool,
    /// Exact tracing target thresholds, overriding `level` for those targets.
    pub target_levels: BTreeMap<String, LogLevel>,
    /// Calendar-day or size rotation. None keeps the configured file unbounded.
    pub rotation: Option<LogRotation>,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: "info".into(),
            format: "text".into(),
            file: None,
            stdout: true,
            upstream_request_id: true,
            target_levels: BTreeMap::new(),
            rotation: Some(LogRotation::default()),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Off,
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

impl From<LogLevel> for tracing::level_filters::LevelFilter {
    fn from(value: LogLevel) -> Self {
        match value {
            LogLevel::Off => Self::OFF,
            LogLevel::Error => Self::ERROR,
            LogLevel::Warn => Self::WARN,
            LogLevel::Info => Self::INFO,
            LogLevel::Debug => Self::DEBUG,
            LogLevel::Trace => Self::TRACE,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LogRotation {
    /// Soft byte threshold; complete records may exceed it. Must be positive.
    pub max_bytes: u64,
    /// Total files, including the active file. Must be at least two.
    pub max_files: usize,
}

impl Default for LogRotation {
    fn default() -> Self {
        Self {
            max_bytes: 20 * 1024 * 1024,
            max_files: 5,
        }
    }
}
