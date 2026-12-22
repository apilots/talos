use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use semver::Version;
use serde::{Deserialize, Serialize};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_fs::FileSystem;

use crate::clients::LocalProduct;

const STATE_SCHEMA_VERSION: u32 = 1;
pub(crate) const UPGRADE_DIR: &str = "upgrades";
pub(crate) const UPGRADE_STATE_FILE: &str = "state.json";
pub(crate) const UPGRADE_LOCK_FILE: &str = ".lock";

/// Startup result for product version tracking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradeRunReport {
    pub state_path: PathBuf,
    pub previous_version: String,
    pub current_version: String,
    pub fresh_install: bool,
    pub applied: Vec<String>,
    pub skipped: Vec<String>,
    pub deferred: Vec<String>,
}

/// Strongly typed on-disk Product Upgrade ledger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpgradeState {
    pub schema_version: u32,
    pub product_version: Version,
    #[serde(default)]
    pub products: BTreeSet<LocalProduct>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_version: Option<Version>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tasks: BTreeMap<String, serde_json::Value>,
}

impl UpgradeState {
    pub(crate) fn new(product_version: Version) -> Self {
        Self {
            schema_version: STATE_SCHEMA_VERSION,
            product_version,
            products: BTreeSet::new(),
            pending_version: None,
            tasks: BTreeMap::new(),
        }
    }
}

pub(crate) fn record_product_startup(
    talos_home: &Path,
    product: LocalProduct,
    current_version: &str,
) -> TalosResult<UpgradeRunReport> {
    let current = parse_version(current_version, "current Talos product version")?;
    let upgrade_dir = talos_home.join(UPGRADE_DIR);
    fs::create_dir_all(&upgrade_dir)
        .map_err(|error| io_error("create upgrade state directory", &upgrade_dir, error))?;
    let _lock = talos_fs::std_fs().with_file_lock(&upgrade_dir.join(UPGRADE_LOCK_FILE))?;
    let state_path = upgrade_dir.join(UPGRADE_STATE_FILE);
    let loaded = load_state(&state_path)?;
    let fresh_install = loaded.is_none();
    let mut state = loaded.unwrap_or_else(|| UpgradeState::new(current.clone()));
    let previous_version = state.product_version.clone();
    if compare_product_versions(&previous_version, &current).is_gt() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            format!(
                "Talos product downgrade is not supported: installed {previous_version}, current {current}"
            ),
        ));
    }
    let first_use = state.products.insert(product);
    if fresh_install || first_use || previous_version != current || state.pending_version.is_some()
    {
        state.pending_version = None;
        state.product_version = current.clone();
        write_state(&state_path, &state)?;
        tracing::info!(
            previous_version = %previous_version,
            current_version = %current,
            ?product,
            "Talos product version and participants recorded"
        );
    }
    Ok(UpgradeRunReport {
        state_path,
        previous_version: previous_version.to_string(),
        current_version: current.to_string(),
        fresh_install,
        applied: Vec::new(),
        skipped: Vec::new(),
        deferred: Vec::new(),
    })
}

/// Numeric maintenance releases follow the stable version of the same release line.
pub(crate) fn compare_product_versions(left: &Version, right: &Version) -> Ordering {
    let release_line = |version: &Version| {
        let maintenance = match version.pre.as_str().as_bytes() {
            [b'1'..=b'9', rest @ ..] => rest.iter().all(u8::is_ascii_digit),
            _ => false,
        };
        (version.major, version.minor, version.patch, maintenance)
    };
    release_line(left)
        .cmp(&release_line(right))
        .then_with(|| left.cmp(right))
}

pub(crate) fn load_state(path: &Path) -> TalosResult<Option<UpgradeState>> {
    if !path.exists() {
        return Ok(None);
    }
    let raw = fs::read(path).map_err(|error| io_error("read upgrade state", path, error))?;
    let state: UpgradeState = serde_json::from_slice(&raw).map_err(|error| {
        TalosError::new(
            ErrorCode::InvalidRequest,
            format!("invalid upgrade state at {}: {error}", path.display()),
        )
    })?;
    if state.schema_version != STATE_SCHEMA_VERSION {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            format!(
                "unsupported upgrade state schema version {} at {}",
                state.schema_version,
                path.display()
            ),
        ));
    }
    Ok(Some(state))
}

pub(crate) fn write_state(target: &Path, state: &UpgradeState) -> TalosResult<()> {
    talos_fs::std_fs().write_json_pretty(target, state)
}

pub(crate) fn parse_version(value: &str, label: &str) -> TalosResult<Version> {
    Version::parse(value).map_err(|error| {
        TalosError::new(
            ErrorCode::InvalidRequest,
            format!("invalid {label} '{value}': {error}"),
        )
    })
}

fn io_error(operation: &str, path: &Path, error: std::io::Error) -> TalosError {
    let diagnostic = format!("{operation} {}: {error}", path.display());
    TalosError::internal_with_source(
        "Upgrade filesystem operation failed; technical details were withheld.",
        error,
    )
    .context(diagnostic)
}
