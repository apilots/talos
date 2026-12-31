use std::any::TypeId;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use ts_rs::TS;

use super::gateway_client::{http_route_specs, GatewayHttpRouteSpec};
use crate::version::ProtocolVersion;

pub const INVENTORY_SCHEMA_VERSION: u32 = 1;
pub const INVENTORY_FIXTURE_VERSION: &str = "1";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum OperationKind {
    Rpc,
    Stream,
    Auth,
    Discovery,
    Transfer,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum TransportKind {
    InProcess,
    JsonRpcStdio,
    HttpRest,
    HttpRpcDispatch,
    HttpMultipart,
    HttpMedia,
    HttpRedirect,
    Sse,
    WebSocket,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum SupportProfile {
    RemoteClient,
    LocalIpc,
    Embedded,
}

impl SupportProfile {
    pub const ALL: [Self; 3] = [Self::RemoteClient, Self::LocalIpc, Self::Embedded];
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ProfileRequirement {
    Required,
    Optional,
    Unsupported,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum HttpBindingSource {
    Generated,
    Manual,
    RpcDispatch,
    ExplicitNonRpc,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProfileDescriptor {
    pub description: String,
    pub primary_transports: Vec<TransportKind>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HttpRouteMetadata {
    pub verb: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_verbs: Vec<String>,
    pub path: String,
    pub mode: String,
    pub scope: String,
    pub source: HttpBindingSource,
    pub supports_range: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcMethodMetadata {
    pub variant: String,
    pub rust_method: String,
    pub request_type: String,
    pub response_type: String,
    pub param_default: String,
    pub transfer_lane: String,
    pub target_binding: String,
    pub transport_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InventoryOperation {
    pub id: String,
    pub kind: OperationKind,
    pub transports: Vec<TransportKind>,
    pub profiles: BTreeMap<SupportProfile, ProfileRequirement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_flag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rpc: Option<RpcMethodMetadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http: Option<HttpRouteMetadata>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InventoryCounts {
    pub total_operations: usize,
    pub rpc_operations: usize,
    pub generated_http_routes: usize,
    pub manual_http_routes: usize,
    pub explicit_non_rpc_operations: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContractInventory {
    pub schema_version: u32,
    pub protocol_version: ProtocolVersion,
    pub fixture_version: String,
    pub digest: String,
    pub counts: InventoryCounts,
    pub profiles: BTreeMap<SupportProfile, ProfileDescriptor>,
    pub operations: Vec<InventoryOperation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InventoryValidationError {
    InvalidSchemaVersion {
        expected: u32,
        actual: u32,
    },
    InvalidProtocolVersion {
        expected: ProtocolVersion,
        actual: ProtocolVersion,
    },
    InvalidFixtureVersion {
        expected: String,
        actual: String,
    },
    InvalidDigest {
        expected: String,
        actual: String,
    },
    DuplicateOperationId(String),
    DuplicateHttpRoute {
        verb: String,
        path: String,
        first_id: String,
        second_id: String,
    },
    UnsortedOperations {
        previous: String,
        current: String,
    },
    UnclassifiedOperation {
        id: String,
        reason: String,
    },
    InvalidOperationMetadata {
        id: String,
        reason: String,
    },
    MissingManifestOperation(String),
    UnknownManifestOperation(String),
    MissingOrMismatchedHttpRoute {
        id: String,
        reason: String,
    },
    MissingNonRpcCategory(OperationKind),
    MissingProfileDefinition(SupportProfile),
    CountMismatch {
        expected: InventoryCounts,
        actual: InventoryCounts,
    },
}

impl fmt::Display for InventoryValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchemaVersion { expected, actual } => {
                write!(
                    f,
                    "invalid inventory schemaVersion: expected {expected}, got {actual}"
                )
            }
            Self::InvalidProtocolVersion { expected, actual } => {
                write!(
                    f,
                    "invalid inventory protocolVersion: expected {}.{}, got {}.{}",
                    expected.major, expected.minor, actual.major, actual.minor
                )
            }
            Self::InvalidFixtureVersion { expected, actual } => {
                write!(
                    f,
                    "invalid inventory fixtureVersion: expected {expected:?}, got {actual:?}"
                )
            }
            Self::InvalidDigest { expected, actual } => {
                write!(
                    f,
                    "invalid inventory digest: expected {expected}, got {actual}"
                )
            }
            Self::DuplicateOperationId(id) => write!(f, "duplicate operation id: {id}"),
            Self::DuplicateHttpRoute {
                verb,
                path,
                first_id,
                second_id,
            } => write!(
                f,
                "duplicate HTTP route {verb} {path} shared by {first_id} and {second_id}"
            ),
            Self::UnsortedOperations { previous, current } => {
                write!(
                    f,
                    "operations must be sorted by id: {previous} appears before {current}"
                )
            }
            Self::UnclassifiedOperation { id, reason } => {
                write!(f, "unclassified operation {id}: {reason}")
            }
            Self::InvalidOperationMetadata { id, reason } => {
                write!(f, "invalid operation metadata for {id}: {reason}")
            }
            Self::MissingManifestOperation(id) => {
                write!(f, "missing gateway_api_manifest! operation: {id}")
            }
            Self::UnknownManifestOperation(id) => {
                write!(
                    f,
                    "unknown RPC operation not in gateway_api_manifest!: {id}"
                )
            }
            Self::MissingOrMismatchedHttpRoute { id, reason } => {
                write!(f, "HTTP route mismatch for {id}: {reason}")
            }
            Self::MissingNonRpcCategory(kind) => {
                write!(
                    f,
                    "missing explicit non-RPC operations for category {kind:?}"
                )
            }
            Self::MissingProfileDefinition(profile) => {
                write!(f, "missing top-level profile definition for {profile:?}")
            }
            Self::CountMismatch { expected, actual } => {
                write!(
                    f,
                    "inventory counts mismatch: expected {expected:?}, got {actual:?}"
                )
            }
        }
    }
}

impl std::error::Error for InventoryValidationError {}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CanonicalInventoryPayload<'a> {
    schema_version: u32,
    protocol_version: ProtocolVersion,
    fixture_version: &'a str,
    counts: &'a InventoryCounts,
    profiles: &'a BTreeMap<SupportProfile, ProfileDescriptor>,
    operations: &'a [InventoryOperation],
}

pub fn compute_inventory_digest(inventory: &ContractInventory) -> String {
    let payload = CanonicalInventoryPayload {
        schema_version: inventory.schema_version,
        protocol_version: inventory.protocol_version,
        fixture_version: &inventory.fixture_version,
        counts: &inventory.counts,
        profiles: &inventory.profiles,
        operations: &inventory.operations,
    };
    let canonical =
        serde_json::to_vec(&payload).expect("canonical inventory payload should serialize");
    format!("sha256:{:x}", Sha256::digest(&canonical))
}

fn schema_type_name<T: TS + 'static>(is_null_param: bool) -> String {
    if is_null_param || TypeId::of::<T>() == TypeId::of::<()>() {
        return "null".to_owned();
    }
    T::name()
}

struct ManifestRow {
    wire: &'static str,
    variant: &'static str,
    rust_method: &'static str,
    request_type: String,
    response_type: String,
    param_default: &'static str,
    transfer_lane: &'static str,
    target_binding: &'static str,
    transport_only: bool,
}

macro_rules! collect_manifest_rows {
    ($(
        (
            $variant:ident,
            $wire:literal,
            $fn:ident,
            $req:ty,
            $resp:ty,
            [ $(#[$attr:meta])* ],
            $param_def:ident,
            $transfer:ident,
            $target:ident
        );
    )*) => {
        fn manifest_rows() -> Vec<ManifestRow> {
            vec![
                $(
                    ManifestRow {
                        wire: $wire,
                        variant: stringify!($variant),
                        rust_method: stringify!($fn),
                        request_type: schema_type_name::<$req>(stringify!($param_def) == "null"),
                        response_type: schema_type_name::<$resp>(false),
                        param_default: stringify!($param_def),
                        transfer_lane: stringify!($transfer),
                        target_binding: stringify!($target),
                        transport_only: ($wire.starts_with("file/") && stringify!($transfer) == "file")
                            || matches!(
                                $wire,
                                "initialize"
                                    | "desktop/streamOpen"
                                    | "desktop/streamSend"
                                    | "desktop/streamClose"
                                    | "desktop/computerIdentity"
                                    | "desktop/computerEnroll"
                            ),
                    },
                )*
            ]
        }
    };
}

gateway_api_manifest!(collect_manifest_rows);

fn profile_map(
    remote_client: ProfileRequirement,
    local_ipc: ProfileRequirement,
    embedded: ProfileRequirement,
) -> BTreeMap<SupportProfile, ProfileRequirement> {
    BTreeMap::from([
        (SupportProfile::RemoteClient, remote_client),
        (SupportProfile::LocalIpc, local_ipc),
        (SupportProfile::Embedded, embedded),
    ])
}

#[path = "bindings.rs"]
mod bindings;
use bindings::{
    classify_rpc_without_generated_http, default_profile_descriptors, explicit_non_rpc_operations,
    generated_rpc_profiles,
};

fn compute_counts(operations: &[InventoryOperation]) -> InventoryCounts {
    let mut rpc_operations = 0usize;
    let mut generated_http_routes = 0usize;
    let mut manual_http_routes = 0usize;
    let mut explicit_non_rpc_operations = 0usize;

    for op in operations {
        if op.kind == OperationKind::Rpc {
            rpc_operations += 1;
            if let Some(http) = &op.http {
                match http.source {
                    HttpBindingSource::Generated => generated_http_routes += 1,
                    HttpBindingSource::Manual | HttpBindingSource::RpcDispatch => {
                        manual_http_routes += 1;
                    }
                    HttpBindingSource::ExplicitNonRpc => {}
                }
            }
        } else {
            explicit_non_rpc_operations += 1;
        }
    }

    InventoryCounts {
        total_operations: operations.len(),
        rpc_operations,
        generated_http_routes,
        manual_http_routes,
        explicit_non_rpc_operations,
    }
}

/// Pure canonical inventory construction shared by generation and validation (no recursion).
fn build_canonical_inventory() -> Result<ContractInventory, InventoryValidationError> {
    let generated_routes: BTreeMap<&'static str, GatewayHttpRouteSpec> = http_route_specs()
        .into_iter()
        .map(|spec| (spec.wire, spec))
        .collect();

    let mut operations = Vec::new();
    for row in manifest_rows() {
        let rpc = RpcMethodMetadata {
            variant: row.variant.to_owned(),
            rust_method: row.rust_method.to_owned(),
            request_type: row.request_type,
            response_type: row.response_type,
            param_default: row.param_default.to_owned(),
            transfer_lane: row.transfer_lane.to_owned(),
            target_binding: row.target_binding.to_owned(),
            transport_only: row.transport_only,
        };

        let mut transports = vec![TransportKind::JsonRpcStdio];
        let (http, profiles, capability_flag) = if let Some(spec) = generated_routes.get(row.wire) {
            transports.push(TransportKind::HttpRest);
            (
                Some(HttpRouteMetadata {
                    verb: spec.verb.to_owned(),
                    additional_verbs: Vec::new(),
                    path: spec.path.clone(),
                    mode: spec.mode.to_owned(),
                    scope: spec.scope.to_owned(),
                    source: HttpBindingSource::Generated,
                    supports_range: false,
                }),
                generated_rpc_profiles(),
                None,
            )
        } else if let Some(manual) =
            classify_rpc_without_generated_http(row.wire, row.target_binding)
        {
            transports.extend_from_slice(manual.extra_transports);
            (
                manual.http,
                manual.profiles,
                manual.capability_flag.map(str::to_owned),
            )
        } else {
            return Err(InventoryValidationError::UnclassifiedOperation {
                id: row.wire.to_owned(),
                reason:
                    "RPC method has neither a generated HTTP route nor an explicit classification"
                        .to_owned(),
            });
        };

        if profiles.get(&SupportProfile::Embedded) != Some(&ProfileRequirement::Unsupported) {
            transports.push(TransportKind::InProcess);
        }
        transports.sort();
        transports.dedup();

        operations.push(InventoryOperation {
            id: row.wire.to_owned(),
            kind: OperationKind::Rpc,
            transports,
            profiles,
            capability_flag,
            rpc: Some(rpc),
            http,
        });
    }

    operations.extend(explicit_non_rpc_operations());
    operations.sort_by(|left, right| left.id.cmp(&right.id));

    let counts = compute_counts(&operations);
    let mut inventory = ContractInventory {
        schema_version: INVENTORY_SCHEMA_VERSION,
        protocol_version: ProtocolVersion::CURRENT,
        fixture_version: INVENTORY_FIXTURE_VERSION.to_owned(),
        digest: String::new(),
        counts,
        profiles: default_profile_descriptors(),
        operations,
    };
    inventory.digest = compute_inventory_digest(&inventory);
    Ok(inventory)
}

pub fn build_contract_inventory() -> Result<ContractInventory, InventoryValidationError> {
    let inventory = build_canonical_inventory()?;
    validate_inventory(&inventory)?;
    Ok(inventory)
}

pub fn validate_inventory(inventory: &ContractInventory) -> Result<(), InventoryValidationError> {
    if inventory.schema_version != INVENTORY_SCHEMA_VERSION {
        return Err(InventoryValidationError::InvalidSchemaVersion {
            expected: INVENTORY_SCHEMA_VERSION,
            actual: inventory.schema_version,
        });
    }
    if inventory.protocol_version != ProtocolVersion::CURRENT {
        return Err(InventoryValidationError::InvalidProtocolVersion {
            expected: ProtocolVersion::CURRENT,
            actual: inventory.protocol_version,
        });
    }
    if inventory.fixture_version != INVENTORY_FIXTURE_VERSION {
        return Err(InventoryValidationError::InvalidFixtureVersion {
            expected: INVENTORY_FIXTURE_VERSION.to_owned(),
            actual: inventory.fixture_version.clone(),
        });
    }
    for profile in SupportProfile::ALL {
        if !inventory.profiles.contains_key(&profile) {
            return Err(InventoryValidationError::MissingProfileDefinition(profile));
        }
    }

    let canonical = build_canonical_inventory()?;
    let canonical_ops: BTreeMap<&str, &InventoryOperation> = canonical
        .operations
        .iter()
        .map(|op| (op.id.as_str(), op))
        .collect();

    let mut seen_ids = BTreeSet::new();
    let mut seen_rpc_ids = BTreeSet::new();
    let mut seen_http_routes: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut seen_non_rpc_kinds = BTreeSet::new();
    let mut previous_id: Option<&str> = None;

    for op in &inventory.operations {
        if op.id.trim().is_empty() {
            return Err(InventoryValidationError::UnclassifiedOperation {
                id: op.id.clone(),
                reason: "operation id must not be empty".to_owned(),
            });
        }
        if !seen_ids.insert(op.id.as_str()) {
            return Err(InventoryValidationError::DuplicateOperationId(
                op.id.clone(),
            ));
        }
        if let Some(prev) = previous_id {
            if prev > op.id.as_str() {
                return Err(InventoryValidationError::UnsortedOperations {
                    previous: prev.to_owned(),
                    current: op.id.clone(),
                });
            }
        }
        previous_id = Some(op.id.as_str());

        if op.transports.is_empty() {
            return Err(InventoryValidationError::UnclassifiedOperation {
                id: op.id.clone(),
                reason: "operation must declare at least one transport".to_owned(),
            });
        }
        for profile in SupportProfile::ALL {
            if !op.profiles.contains_key(&profile) {
                return Err(InventoryValidationError::UnclassifiedOperation {
                    id: op.id.clone(),
                    reason: format!("missing support classification for profile {profile:?}"),
                });
            }
        }
        if let Some(flag) = &op.capability_flag {
            if flag.trim().is_empty() {
                return Err(InventoryValidationError::InvalidOperationMetadata {
                    id: op.id.clone(),
                    reason: "capabilityFlag must not be empty when present".to_owned(),
                });
            }
        }
        if op
            .profiles
            .values()
            .any(|req| *req == ProfileRequirement::Optional)
            && op.capability_flag.is_none()
        {
            return Err(InventoryValidationError::InvalidOperationMetadata {
                id: op.id.clone(),
                reason: "optional profile support requires an explicit capabilityFlag".to_owned(),
            });
        }
        if op.profiles.get(&SupportProfile::RemoteClient) != Some(&ProfileRequirement::Unsupported)
            && (op.http.is_none()
                || !op
                    .transports
                    .iter()
                    .any(|t| !matches!(t, TransportKind::JsonRpcStdio | TransportKind::InProcess)))
        {
            return Err(InventoryValidationError::InvalidOperationMetadata {
                id: op.id.clone(),
                reason: "remote_client operation requires HTTP/stream route and remote transport"
                    .to_owned(),
            });
        }
        if op.profiles.get(&SupportProfile::Embedded) != Some(&ProfileRequirement::Unsupported)
            && !op.transports.contains(&TransportKind::InProcess)
        {
            return Err(InventoryValidationError::InvalidOperationMetadata {
                id: op.id.clone(),
                reason: "embedded operation requires in_process transport".to_owned(),
            });
        }

        if let Some(http) = &op.http {
            if http.verb.trim().is_empty() || !http.path.starts_with('/') {
                return Err(InventoryValidationError::InvalidOperationMetadata {
                    id: op.id.clone(),
                    reason: format!("invalid HTTP route {} {}", http.verb, http.path),
                });
            }
            if http.source != HttpBindingSource::RpcDispatch {
                for verb in std::iter::once(&http.verb).chain(&http.additional_verbs) {
                    if verb.trim().is_empty() {
                        return Err(InventoryValidationError::InvalidOperationMetadata {
                            id: op.id.clone(),
                            reason: "HTTP verb must not be empty".to_owned(),
                        });
                    }
                    let key = (verb.clone(), http.path.clone());
                    if let Some(first_id) = seen_http_routes.insert(key.clone(), op.id.clone()) {
                        return Err(InventoryValidationError::DuplicateHttpRoute {
                            verb: key.0,
                            path: key.1,
                            first_id,
                            second_id: op.id.clone(),
                        });
                    }
                }
            }
        }
    }

    for op in &inventory.operations {
        match op.kind {
            OperationKind::Rpc => {
                let Some(expected) = canonical_ops
                    .get(op.id.as_str())
                    .copied()
                    .filter(|entry| entry.kind == OperationKind::Rpc)
                else {
                    return Err(InventoryValidationError::UnknownManifestOperation(
                        op.id.clone(),
                    ));
                };
                seen_rpc_ids.insert(op.id.as_str());
                if expected
                    .http
                    .as_ref()
                    .is_some_and(|h| h.source == HttpBindingSource::Generated)
                    && op.http != expected.http
                {
                    return Err(InventoryValidationError::MissingOrMismatchedHttpRoute {
                        id: op.id.clone(),
                        reason: "generated HTTP route metadata does not match manifest".to_owned(),
                    });
                }
                if op != expected {
                    return Err(InventoryValidationError::InvalidOperationMetadata {
                        id: op.id.clone(),
                        reason: "RPC operation metadata diverges from canonical definition"
                            .to_owned(),
                    });
                }
            }
            non_rpc_kind => {
                seen_non_rpc_kinds.insert(non_rpc_kind);
                let Some(expected) = canonical_ops
                    .get(op.id.as_str())
                    .copied()
                    .filter(|entry| entry.kind != OperationKind::Rpc)
                else {
                    return Err(InventoryValidationError::UnclassifiedOperation {
                        id: op.id.clone(),
                        reason: "unexpected explicit non-RPC binding".to_owned(),
                    });
                };
                if op != expected {
                    return Err(InventoryValidationError::InvalidOperationMetadata {
                        id: op.id.clone(),
                        reason: "explicit non-RPC binding diverges from canonical definition"
                            .to_owned(),
                    });
                }
            }
        }
    }

    for expected in &canonical.operations {
        if expected.kind == OperationKind::Rpc && !seen_rpc_ids.contains(expected.id.as_str()) {
            return Err(InventoryValidationError::MissingManifestOperation(
                expected.id.clone(),
            ));
        }
    }

    for required_category in [
        OperationKind::Discovery,
        OperationKind::Stream,
        OperationKind::Auth,
        OperationKind::Transfer,
    ] {
        if !seen_non_rpc_kinds.contains(&required_category) {
            return Err(InventoryValidationError::MissingNonRpcCategory(
                required_category,
            ));
        }
    }

    for expected in canonical
        .operations
        .iter()
        .filter(|op| op.kind != OperationKind::Rpc)
    {
        if !seen_ids.contains(expected.id.as_str()) {
            return Err(InventoryValidationError::InvalidOperationMetadata {
                id: expected.id.clone(),
                reason: "missing explicit non-RPC binding".to_owned(),
            });
        }
    }

    if inventory.profiles != canonical.profiles {
        return Err(InventoryValidationError::InvalidOperationMetadata {
            id: "profiles".to_owned(),
            reason: "top-level profile descriptors diverge from canonical definition".to_owned(),
        });
    }

    let expected_counts = compute_counts(&inventory.operations);
    if inventory.counts != expected_counts {
        return Err(InventoryValidationError::CountMismatch {
            expected: expected_counts,
            actual: inventory.counts.clone(),
        });
    }

    let expected_digest = compute_inventory_digest(inventory);
    if inventory.digest != expected_digest {
        return Err(InventoryValidationError::InvalidDigest {
            expected: expected_digest,
            actual: inventory.digest.clone(),
        });
    }

    Ok(())
}

pub fn generate_inventory_json() -> String {
    let inventory =
        build_contract_inventory().expect("generated contract inventory must pass validation");
    let mut json =
        serde_json::to_string_pretty(&inventory).expect("contract inventory should serialize");
    json.push('\n');
    json
}

#[cfg(test)]
#[path = "inventory_tests.rs"]
mod tests;
