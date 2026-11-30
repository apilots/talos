//! Relocate legacy configuration only at the managed upgrade boundary.
use serde_yaml::Value;
use talos_error::{ErrorCode, TalosError, TalosResult};

const RELOCATIONS: &[(&[&str], &[&str])] = &[
    (
        &["agent", "message_queue"],
        &["management", "message_queue"],
    ),
    (
        &["agent", "timeline_replay_batch_size"],
        &["management", "timeline_replay_batch_size"],
    ),
    (
        &["agent", "command_idempotency_ttl_hours"],
        &["management", "command_idempotency_ttl_hours"],
    ),
    (
        &["agent_node", "control_plane"],
        &["server", "control_plane"],
    ),
    (
        &["agent_node", "embedded_worker"],
        &["server", "embedded_worker"],
    ),
    (&["agent_node", "runner"], &["worker", "registration"]),
    (
        &["talos", "worker", "runtime"],
        &["server", "managed_workers"],
    ),
    (&["talos", "server", "runtime"], &["server", "runtime"]),
    (&["timezone"], &["common", "timezone"]),
    (&["logging"], &["common", "logging"]),
    (&["cloud"], &["common", "cloud"]),
    (&["gateway"], &["server", "gateway"]),
    (&["automation"], &["management", "automation"]),
    (&["channels"], &["management", "channels"]),
    (&["storage"], &["management", "storage"]),
    (&["agent"], &["worker", "agent"]),
    (&["llm"], &["worker", "llm"]),
    (&["workspaces"], &["worker", "workspaces"]),
    (&["memory"], &["worker", "memory"]),
    (&["fs"], &["worker", "fs"]),
];

pub(crate) fn relocate_legacy_config(root: &mut Value) -> TalosResult<Vec<(String, String)>> {
    let mut relocated = Vec::new();
    for &(source, destination) in RELOCATIONS {
        let Some(value) = take_path(root, source) else {
            continue;
        };
        let mut cursor = &mut *root;
        for key in &destination[..destination.len() - 1] {
            let mapping = cursor
                .as_mapping_mut()
                .ok_or_else(|| conflict(source, destination))?;
            cursor = mapping
                .entry(Value::String((*key).into()))
                .or_insert_with(|| Value::Mapping(Default::default()));
        }
        let mapping = cursor
            .as_mapping_mut()
            .ok_or_else(|| conflict(source, destination))?;
        let key = Value::String(destination.last().expect("nonempty owned path").to_string());
        if let Some(existing) = mapping.get_mut(&key) {
            merge_consistent(existing, value, source, destination)?;
        } else {
            mapping.insert(key, value);
        }
        relocated.push((source.join("."), destination.join(".")));
    }
    Ok(relocated)
}

fn merge_consistent(
    existing: &mut Value,
    value: Value,
    source: &[&str],
    destination: &[&str],
) -> TalosResult<()> {
    if let (Some(saved), Value::Mapping(incoming)) = (existing.as_mapping_mut(), &value) {
        for (key, value) in incoming {
            if let Some(previous) = saved.get_mut(key) {
                merge_consistent(previous, value.clone(), source, destination)?;
            } else {
                saved.insert(key.clone(), value.clone());
            }
        }
        return Ok(());
    }
    if *existing == value {
        Ok(())
    } else {
        Err(conflict(source, destination))
    }
}

fn take_path(root: &mut Value, path: &[&str]) -> Option<Value> {
    let map = root.as_mapping_mut()?;
    let key = Value::String(path[0].into());
    if path.len() == 1 {
        return map.remove(&key);
    }
    let child = map.get_mut(&key)?;
    let value = take_path(child, &path[1..]);
    if child.as_mapping().is_some_and(|map| map.is_empty()) {
        map.remove(&key);
    }
    value
}

fn conflict(source: &[&str], destination: &[&str]) -> TalosError {
    TalosError::new(ErrorCode::InvalidRequest, format!(
        "Configuration upgrade cannot reconcile {} with {}. Keep one consistent value before upgrading.",
        source.join("."), destination.join("."),
    ))
}
