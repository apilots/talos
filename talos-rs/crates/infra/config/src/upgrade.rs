#[path = "upgrade_ownership.rs"]
mod ownership;
pub(crate) use ownership::relocate_legacy_config;

use serde_yaml::{Mapping, Value as YamlValue};
use std::path::{Path, PathBuf};

use talos_error::{TalosError, TalosResult};
use talos_fs::{FileSystem, WriteOptions};

use crate::env::{EnvSecretStore, RuntimeEnv};
use crate::loader::default_config_resource_path;
use crate::{validate, Config, ReservedOutputPolicy, TalosPaths};

const RESERVED_OUTPUT_POLICY_PATH: &[&str] = &[
    "worker",
    "agent",
    "kernel",
    "prompt",
    "window",
    "reserved_output_tokens",
];

/// Result of refreshing the product-managed default config template cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigTemplateRefreshReport {
    pub source_path: PathBuf,
    pub target_path: PathBuf,
    pub changed: bool,
}

/// Result of normalizing the product-managed default config file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigUpgradeReport {
    pub source_path: PathBuf,
    pub changed: bool,
    pub backup_path: Option<PathBuf>,
    pub added_paths: Vec<String>,
    pub removed_paths: Vec<String>,
    pub defaulted_paths: Vec<String>,
}

impl ConfigUpgradeReport {
    fn unchanged(source_path: PathBuf) -> Self {
        Self {
            source_path,
            changed: false,
            backup_path: None,
            added_paths: Vec::new(),
            removed_paths: Vec::new(),
            defaulted_paths: Vec::new(),
        }
    }
}

#[derive(Debug, Default)]
struct NormalizeReport {
    added_paths: Vec<String>,
    removed_paths: Vec<String>,
    defaulted_paths: Vec<String>,
}

/// Upgrade the default `$TALOS_HOME/conf/talos.yaml` to the current strict config shape.
pub fn upgrade_default_config() -> TalosResult<ConfigUpgradeReport> {
    let paths = TalosPaths::resolve();
    upgrade_default_config_from_template(&paths, &paths.config_template_file)
}

/// Refresh `$TALOS_HOME/conf/talos.yaml.template` from `$TALOS_RESOURCE_DIR/conf/talos.yaml`.
pub fn refresh_default_config_template() -> TalosResult<ConfigTemplateRefreshReport> {
    refresh_default_config_template_from_source(
        &TalosPaths::resolve(),
        &default_config_resource_path()?,
    )
}

pub(crate) fn refresh_default_config_template_from_source(
    paths: &TalosPaths,
    source_path: &Path,
) -> TalosResult<ConfigTemplateRefreshReport> {
    paths.ensure_base_dirs()?;

    if !source_path.is_file() {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            format!(
                "missing default config template source: {}",
                source_path.display()
            ),
        ));
    }

    let source = std::fs::read_to_string(source_path).map_err(|err| {
        let diagnostic = format!(
            "read default config template source {}: {err}",
            source_path.display()
        );
        TalosError::internal_with_source(
            "Read default config template source; technical details were withheld.",
            err,
        )
        .context(diagnostic)
    })?;
    let changed = std::fs::read_to_string(&paths.config_template_file)
        .map(|existing| existing != source)
        .unwrap_or(true);
    if changed {
        talos_fs::std_fs()
            .write_file_with(
                &paths.config_template_file,
                &source,
                WriteOptions::default(),
            )
            .map_err(|err| {
                err.context(format!(
                    "write default config template cache {}",
                    paths.config_template_file.display()
                ))
            })?;
    }

    Ok(ConfigTemplateRefreshReport {
        source_path: source_path.to_path_buf(),
        target_path: paths.config_template_file.clone(),
        changed,
    })
}

pub(crate) fn upgrade_default_config_from_template(
    paths: &TalosPaths,
    template_path: &Path,
) -> TalosResult<ConfigUpgradeReport> {
    paths.ensure_base_dirs()?;
    let store = crate::YamlConfigStore::new(paths.config_file.clone());
    let _config_lock = talos_fs::std_fs().with_file_lock(&store.lock_path())?;
    EnvSecretStore::new(paths.env_file.clone()).ensure_file()?;

    if !template_path.is_file() {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            format!(
                "missing managed default config template cache: {}",
                template_path.display()
            ),
        ));
    }

    if !paths.config_file.exists() {
        talos_fs::copy_file(template_path, &paths.config_file).map_err(|err| {
            err.context(format!(
                "copy default config template from {} to {}",
                template_path.display(),
                paths.config_file.display()
            ))
        })?;
        return Ok(ConfigUpgradeReport {
            source_path: paths.config_file.clone(),
            changed: true,
            backup_path: None,
            added_paths: Vec::new(),
            removed_paths: Vec::new(),
            defaulted_paths: Vec::new(),
        });
    }

    let runtime_env = RuntimeEnv::load(&paths.env_file)?;
    let original = read_yaml_file(&paths.config_file)?;
    let template = read_yaml_file(template_path)?;
    validate_config_value(&template, &runtime_env).map_err(|err| {
        err.context(format!(
            "validate default config template {}",
            template_path.display()
        ))
    })?;
    // Align keys before validating values: unknown legacy keys must not poison
    // validation, and new defaults must not be skipped by a valid-group shortcut.
    let mut normalize_report = NormalizeReport::default();
    let mut migrated = original.clone();
    for (source, destination) in relocate_legacy_config(&mut migrated)? {
        normalize_report.removed_paths.push(source);
        normalize_report.added_paths.push(destination);
    }
    let mut candidate =
        align_template_shape(&template, &migrated, &mut Vec::new(), &mut normalize_report)?;
    // Optional control-plane groups have a null template, so shape alignment
    // cannot remove this retired Server-dialback setting.
    if candidate
        .get_mut("server")
        .and_then(|node| node.get_mut("control_plane"))
        .and_then(YamlValue::as_mapping_mut)
        .and_then(|control| control.remove(YamlValue::String("trusted_node_ca_file".into())))
        .is_some()
    {
        normalize_report
            .removed_paths
            .push("server.control_plane.trusted_node_ca_file".into());
    }
    let validation_template = build_validation_template(&template, &candidate, &runtime_env);
    let mut normalized = normalize_value(
        &template,
        &candidate,
        &validation_template,
        &mut Vec::new(),
        &mut normalize_report,
        &runtime_env,
    )?;

    // An invalid registration must be repaired explicitly. Defaulting it to
    // null loses the saved UUID and could make the host enroll a new Computer.
    let runner_path = ["worker", "registration"];
    if get_path(&migrated, &runner_path).is_some_and(|runner| !runner.is_null())
        && get_path(&normalized, &runner_path).is_none_or(YamlValue::is_null)
    {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "Configuration upgrade cannot preserve the Worker identity. Repair agent_node settings before upgrading.",
        ));
    }

    materialize_defaults(&mut normalized, &mut normalize_report)?;
    validate_config_value(&normalized, &runtime_env).map_err(|err| {
        err.context(format!(
            "validate normalized config {}",
            paths.config_file.display()
        ))
    })?;

    if normalized == original {
        return Ok(ConfigUpgradeReport::unchanged(paths.config_file.clone()));
    }

    let backup_path = write_backup(&paths.config_file)?;
    let output = serde_yaml::to_string(&normalized).map_err(|err| {
        let diagnostic = format!(
            "serialize normalized config {}: {err}",
            paths.config_file.display()
        );
        TalosError::internal_with_source(
            "Serialize normalized config; technical details were withheld.",
            err,
        )
        .context(diagnostic)
    })?;
    talos_fs::std_fs()
        .write_file_with(&paths.config_file, &output, WriteOptions::default())
        .map_err(|err| {
            err.context(format!(
                "write normalized config {}",
                paths.config_file.display()
            ))
        })?;

    Ok(ConfigUpgradeReport {
        source_path: paths.config_file.clone(),
        changed: true,
        backup_path: Some(backup_path),
        added_paths: normalize_report.added_paths,
        removed_paths: normalize_report.removed_paths,
        defaulted_paths: normalize_report.defaulted_paths,
    })
}

fn read_yaml_file(path: &Path) -> TalosResult<YamlValue> {
    let raw = std::fs::read_to_string(path).map_err(|err| {
        let diagnostic = format!("read config yaml {}: {err}", path.display());
        TalosError::internal_with_source("Read config yaml; technical details were withheld.", err)
            .context(diagnostic)
    })?;
    serde_yaml::from_str(&raw).map_err(|err| {
        let diagnostic = format!("parse config yaml {}: {err}", path.display());
        TalosError::internal_with_source("Parse config yaml; technical details were withheld.", err)
            .context(diagnostic)
    })
}

// Serialize the unresolved typed value, never the environment-expanded runtime
// config. Only absent fields are copied: user lists, enum variants, null policies
// and secret placeholders remain authoritative, including inside dynamic maps.
fn materialize_defaults(value: &mut YamlValue, report: &mut NormalizeReport) -> TalosResult<()> {
    let config: Config = serde_yaml::from_value(value.clone()).map_err(|error| {
        TalosError::internal_with_source(
            "Inspect configuration defaults; technical details were withheld.",
            error,
        )
    })?;
    let mut defaults = serde_yaml::to_value(config).map_err(|error| {
        TalosError::internal_with_source(
            "Serialize configuration defaults; technical details were withheld.",
            error,
        )
    })?;
    for (owner, section, field) in [
        ("common", "logging", "file"),
        ("management", "storage", "connection_string"),
    ] {
        if let Some(fields) = defaults[owner][section].as_mapping_mut() {
            fields.remove(YamlValue::String(field.into()));
        }
    }
    if let Some(kernel) = defaults["worker"]["agent"]["kernel"].as_mapping_mut() {
        kernel.remove(YamlValue::String("timezone".into()));
    }
    fill_missing_defaults(value, &defaults, "", report);
    Ok(())
}

fn fill_missing_defaults(
    value: &mut YamlValue,
    defaults: &YamlValue,
    path: &str,
    report: &mut NormalizeReport,
) {
    match (value, defaults) {
        (YamlValue::Mapping(saved), YamlValue::Mapping(fields)) => {
            for (key, default) in fields {
                let Some(name) = key.as_str() else { continue };
                let next = if path.is_empty() {
                    name.to_string()
                } else {
                    format!("{path}.{name}")
                };
                if let Some(value) = saved.get_mut(key) {
                    fill_missing_defaults(value, default, &next, report);
                } else {
                    saved.insert(key.clone(), default.clone());
                    report.added_paths.push(next);
                }
            }
        }
        (YamlValue::Sequence(saved), YamlValue::Sequence(items)) => {
            // Typed deserialization can append the required official MCP source;
            // the template's shipped model/account catalogs are never merged in.
            for (index, default) in items.iter().enumerate() {
                let next = format!("{path}[{index}]");
                if let Some(value) = saved.get_mut(index) {
                    fill_missing_defaults(value, default, &next, report);
                } else {
                    saved.push(default.clone());
                    report.added_paths.push(next);
                }
            }
        }
        _ => {}
    }
}

fn build_validation_template(
    template: &YamlValue,
    original: &YamlValue,
    runtime_env: &RuntimeEnv,
) -> YamlValue {
    let mut validation_template = template.clone();
    // A central ingress depends on gateway authentication. Validate these
    // together so a valid identity is not rejected against empty defaults.
    if let Some(nodes) = get_path(original, &["server"]) {
        let mut candidate = template.clone();
        let nodes_path = vec!["server".to_string()];
        let auth_path = vec![
            "server".to_string(),
            "gateway".to_string(),
            "auth".to_string(),
        ];
        if set_path(&mut candidate, &nodes_path, nodes.clone()).is_ok() {
            if let Some(auth) = get_path(original, &["server", "gateway", "auth"]) {
                let _ = set_path(&mut candidate, &auth_path, auth.clone());
            }
            if validate_config_value(&candidate, runtime_env).is_ok() {
                validation_template = candidate;
            }
        }
    }
    // Model references and their provider catalog must be validated together.
    // Otherwise a valid custom inner model is defaulted against the old catalog.
    if let Some(llm) = get_path(original, &["worker", "llm"]) {
        let mut candidate = validation_template.clone();
        let _ = set_path(
            &mut candidate,
            &["worker".to_string(), "llm".to_string()],
            llm.clone(),
        );
        if let Some(inner) = get_path(original, &["worker", "agent", "inner_model"]) {
            let _ = set_path(
                &mut candidate,
                &[
                    "worker".to_string(),
                    "agent".to_string(),
                    "inner_model".to_string(),
                ],
                inner.clone(),
            );
        }
        if validate_config_value(&candidate, runtime_env).is_ok() {
            validation_template = candidate;
        }
    }
    let backends_path = ["management", "storage", "files", "backends"];
    let default_path = ["management", "storage", "files", "default"];
    if let Some(original_backends) = get_path(original, &backends_path) {
        let backends_path = backends_path
            .iter()
            .map(|segment| (*segment).to_string())
            .collect::<Vec<_>>();
        let default_path = default_path
            .iter()
            .map(|segment| (*segment).to_string())
            .collect::<Vec<_>>();
        let mut candidate = validation_template.clone();
        if set_path(&mut candidate, &backends_path, original_backends.clone()).is_ok() {
            if let Some(original_default) =
                get_path(original, &["management", "storage", "files", "default"])
            {
                let mut candidate_with_default = candidate.clone();
                if set_path(
                    &mut candidate_with_default,
                    &default_path,
                    original_default.clone(),
                )
                .is_ok()
                    && validate_config_value(&candidate_with_default, runtime_env).is_ok()
                {
                    validation_template = candidate_with_default;
                    return validation_template;
                }
            }
            if validate_config_value(&candidate, runtime_env).is_ok() {
                validation_template = candidate;
            }
        }
    }
    validation_template
}

fn get_path<'a>(root: &'a YamlValue, path: &[&str]) -> Option<&'a YamlValue> {
    let mut cursor = root;
    for segment in path {
        let YamlValue::Mapping(map) = cursor else {
            return None;
        };
        cursor = map.get(YamlValue::String((*segment).to_string()))?;
    }
    Some(cursor)
}

fn align_template_shape(
    template: &YamlValue,
    original: &YamlValue,
    path: &mut Vec<String>,
    report: &mut NormalizeReport,
) -> TalosResult<YamlValue> {
    if is_dynamic_map_path(path) {
        return Ok(original.clone());
    }
    // A null transport means no selection, just like an omitted field. Only
    // an existing runner inherits the packaged YAML default; its identity and
    // explicit carrier stay untouched. Shared profiles keep runner: null.
    if path == ["worker", "registration", "transport"].as_slice()
        && original.is_null()
        && !template.is_null()
    {
        report.defaulted_paths.push(format_path(path));
        return Ok(template.clone());
    }
    if path == RESERVED_OUTPUT_POLICY_PATH {
        // This schema-owned sum type has variant-specific fields. Deserialize it
        // atomically instead of using the template's one variant as a key list.
        let Ok(policy) = serde_yaml::from_value::<ReservedOutputPolicy>(original.clone()) else {
            return Ok(original.clone());
        };
        let canonical = serde_yaml::to_value(policy).map_err(|error| {
            TalosError::internal_with_source(
                "Serialize configured output reservation policy; technical details were withheld.",
                error,
            )
        })?;
        if let (YamlValue::Mapping(saved), YamlValue::Mapping(current)) = (original, &canonical) {
            for key in saved.keys().filter(|key| !current.contains_key(key)) {
                if let Some(key) = key.as_str() {
                    path.push(key.to_string());
                    report.removed_paths.push(format_path(path));
                    path.pop();
                }
            }
        }
        return Ok(canonical);
    }

    let (YamlValue::Mapping(template_map), YamlValue::Mapping(original_map)) = (template, original)
    else {
        return Ok(original.clone());
    };
    let mut aligned = Mapping::new();
    for (key, template_value) in template_map {
        let Some(key_name) = key.as_str() else {
            aligned.insert(key.clone(), template_value.clone());
            continue;
        };
        path.push(key_name.to_string());
        let value = if let Some(original_value) = original_map.get(key) {
            align_template_shape(template_value, original_value, path, report)?
        } else {
            report.added_paths.push(format_path(path));
            template_value.clone()
        };
        aligned.insert(key.clone(), value);
        path.pop();
    }
    for (key, original_value) in original_map {
        if template_map.contains_key(key) {
            continue;
        }
        if let Some(key_name) = key.as_str() {
            path.push(key_name.to_string());
            // Older templates did not include the supported dynamic catalog.
            if path == ["worker", "llm", "custom_providers"].as_slice() {
                aligned.insert(key.clone(), original_value.clone());
            } else {
                report.removed_paths.push(format_path(path));
            }
            path.pop();
        }
    }
    Ok(YamlValue::Mapping(aligned))
}

fn normalize_value(
    template: &YamlValue,
    original: &YamlValue,
    root_template: &YamlValue,
    path: &mut Vec<String>,
    report: &mut NormalizeReport,
    runtime_env: &RuntimeEnv,
) -> TalosResult<YamlValue> {
    // Validate a complete configured group first. Valid related values must not
    // be checked one at a time against unrelated production defaults.
    if validates_at_path(root_template, path, original, runtime_env) {
        return Ok(original.clone());
    }
    let (YamlValue::Mapping(template_map), YamlValue::Mapping(original_map)) = (template, original)
    else {
        return Err(configuration_group_requires_repair(path));
    };

    let mut normalized = original_map.clone();
    for (key, original_value) in original_map {
        let Some(template_value) = template_map.get(key) else {
            // Shape alignment permits this only for an older template's
            // supported dynamic catalog. Final validation still applies.
            continue;
        };
        let Some(key_name) = key.as_str() else {
            continue;
        };
        path.push(key_name.to_string());
        if template_value.is_mapping()
            && original_value.is_mapping()
            && !is_dynamic_map_path(path)
            && path != RESERVED_OUTPUT_POLICY_PATH
        {
            normalized.insert(
                key.clone(),
                normalize_value(
                    template_value,
                    original_value,
                    root_template,
                    path,
                    report,
                    runtime_env,
                )?,
            );
        }
        path.pop();
    }
    let normalized = YamlValue::Mapping(normalized);
    if validates_at_path(root_template, path, &normalized, runtime_env) {
        return Ok(normalized);
    }

    // A single default is safe only when it repairs the complete group and no
    // other leaf default does. Do not guess between coupled invalid settings.
    let mut repair = None;
    for (key, template_value) in template_map {
        let Some(original_value) = normalized.get(key) else {
            continue;
        };
        let Some(key_name) = key.as_str() else {
            continue;
        };
        path.push(key_name.to_string());
        let is_leaf = !template_value.is_mapping() && !original_value.is_mapping();
        let eligible = is_leaf || path == RESERVED_OUTPUT_POLICY_PATH;
        path.pop();
        if !eligible || original_value == template_value {
            continue;
        }
        let mut candidate = normalized.clone();
        candidate[key.clone()] = template_value.clone();
        if validates_at_path(root_template, path, &candidate, runtime_env) {
            if repair.is_some() {
                return Err(configuration_group_requires_repair(path));
            }
            repair = Some((key_name.to_string(), candidate));
        }
    }
    if let Some((key, candidate)) = repair {
        path.push(key);
        report.defaulted_paths.push(format_path(path));
        path.pop();
        return Ok(candidate);
    }
    Err(configuration_group_requires_repair(path))
}

fn configuration_group_requires_repair(path: &[String]) -> TalosError {
    TalosError::new(
        talos_error::ErrorCode::InvalidRequest,
        format!(
            "Configuration upgrade cannot safely repair {}. Repair this configuration group before upgrading.",
            format_path(path)
        ),
    )
}

fn validates_at_path(
    root_template: &YamlValue,
    path: &[String],
    value: &YamlValue,
    runtime_env: &RuntimeEnv,
) -> bool {
    let mut candidate = root_template.clone();
    if set_path(&mut candidate, path, value.clone()).is_err() {
        return false;
    }
    validate_config_value(&candidate, runtime_env).is_ok()
}

fn set_path(root: &mut YamlValue, path: &[String], value: YamlValue) -> TalosResult<()> {
    if path.is_empty() {
        *root = value;
        return Ok(());
    }

    let mut cursor = root;
    for segment in &path[..path.len() - 1] {
        let key = YamlValue::String(segment.clone());
        let YamlValue::Mapping(map) = cursor else {
            return Err(
                TalosError::internal("Config path is not a mapping.").context(format!(
                    "config path {} is not a mapping",
                    format_path(path)
                )),
            );
        };
        cursor = map.get_mut(&key).ok_or_else(|| {
            TalosError::internal("Config path is missing segment; technical details were withheld.")
                .context(format!(
                    "config path {} is missing segment {segment}",
                    format_path(path)
                ))
        })?;
    }

    let key = YamlValue::String(path[path.len() - 1].clone());
    let YamlValue::Mapping(map) = cursor else {
        return Err(
            TalosError::internal("Config path is not a mapping.").context(format!(
                "config path {} is not a mapping",
                format_path(path)
            )),
        );
    };
    map.insert(key, value);
    Ok(())
}

fn validate_config_value(value: &YamlValue, runtime_env: &RuntimeEnv) -> TalosResult<()> {
    let raw_value = serde_json::to_value(value).map_err(|err| {
        TalosError::internal_with_source(
            "convert config yaml; technical details were withheld.",
            err,
        )
    })?;
    validate::validate_required_paths(&raw_value)?;
    validate::validate_forbidden_paths(&raw_value)?;
    let config = serde_json::from_value::<Config>(raw_value).map_err(|err| {
        TalosError::internal_with_source(
            "Failed to inspect configuration for backup; technical details were withheld.",
            err,
        )
    })?;
    crate::loader::resolve_env_placeholders(config, runtime_env)?.validate_runtime()
}

fn write_backup(config_path: &Path) -> TalosResult<PathBuf> {
    let parent = config_path.parent().ok_or_else(|| {
        TalosError::internal(
            "config path has no parent directory; technical details were withheld.",
        )
        .context(format!(
            "config path has no parent directory: {}",
            config_path.display()
        ))
    })?;
    let stem = config_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("talos.yaml");
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|err| {
            TalosError::internal_with_source(
                "read system time for backup; technical details were withheld.",
                err,
            )
        })?
        .as_secs();
    for index in 0..100 {
        let suffix = if index == 0 {
            format!("{timestamp}")
        } else {
            format!("{timestamp}.{index}")
        };
        let backup_path = parent.join(format!("{stem}.bak.{suffix}"));
        match talos_fs::std_fs().write_file_with(
            &backup_path,
            &std::fs::read_to_string(config_path).map_err(|err| {
                let diagnostic =
                    format!("read config before backup {}: {err}", config_path.display());
                TalosError::internal_with_source(
                    "Read config before backup; technical details were withheld.",
                    err,
                )
                .context(diagnostic)
            })?,
            WriteOptions::create_new(),
        ) {
            Ok(()) => return Ok(backup_path),
            Err(err) if err.is_code(talos_error::ErrorCode::Conflict) => continue,
            Err(err) => {
                return Err(err.context(format!("write config backup {}", backup_path.display())))
            }
        }
    }
    Err(TalosError::internal(
        "could not allocate unique config backup path under; technical details were withheld.",
    )
    .context(format!(
        "could not allocate unique config backup path under {}",
        parent.display()
    )))
}

fn is_dynamic_map_path(path: &[String]) -> bool {
    path == ["worker", "llm", "custom_providers"].as_slice()
        || path == ["management", "storage", "files", "backends"].as_slice()
        || path == ["common", "logging", "target_levels"].as_slice()
}

fn format_path(path: &[String]) -> String {
    if path.is_empty() {
        "<root>".to_string()
    } else {
        path.join(".")
    }
}

#[cfg(test)]
#[path = "upgrade_tests.rs"]
mod tests;
