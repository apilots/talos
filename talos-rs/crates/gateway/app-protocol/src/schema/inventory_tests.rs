use std::path::PathBuf;

use super::*;

fn inventory_fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../../sdk/contracts/inventory.json")
}

fn resign(inventory: &mut ContractInventory) {
    inventory.counts = compute_counts(&inventory.operations);
    inventory.digest = compute_inventory_digest(inventory);
}

fn find_op<'a>(inventory: &'a ContractInventory, id: &str) -> &'a InventoryOperation {
    inventory
        .operations
        .iter()
        .find(|op| op.id == id)
        .unwrap_or_else(|| panic!("missing operation {id}"))
}

fn find_op_mut<'a>(inventory: &'a mut ContractInventory, id: &str) -> &'a mut InventoryOperation {
    inventory
        .operations
        .iter_mut()
        .find(|op| op.id == id)
        .unwrap_or_else(|| panic!("missing operation {id}"))
}

#[test]
fn contract_inventory_is_deterministic_and_valid() {
    let first = generate_inventory_json();
    let second = generate_inventory_json();
    assert_eq!(first, second, "inventory generation must be deterministic");

    let parsed: ContractInventory =
        serde_json::from_str(&first).expect("generated inventory must deserialize");
    validate_inventory(&parsed).expect("generated inventory must pass validation");
    assert_eq!(parsed.schema_version, INVENTORY_SCHEMA_VERSION);
    assert_eq!(parsed.protocol_version, ProtocolVersion::CURRENT);
    assert_eq!(parsed.fixture_version, INVENTORY_FIXTURE_VERSION);
    assert!(parsed.digest.starts_with("sha256:"));
    assert_eq!(parsed.digest.len(), "sha256:".len() + 64);
}

#[test]
fn contract_inventory_fixture_is_current() {
    let expected = generate_inventory_json();
    let actual = std::fs::read_to_string(inventory_fixture_path())
        .expect("sdk/contracts/inventory.json should be checked in");
    assert_eq!(
        actual, expected,
        "sdk/contracts/inventory.json drifted; run `just gen-app-protocol`"
    );

    let parsed: ContractInventory =
        serde_json::from_str(&actual).expect("checked-in inventory should deserialize");
    validate_inventory(&parsed).expect("checked-in inventory should validate");
}

#[test]
fn contract_inventory_covers_manifest_profiles_and_custom_modes() {
    let inventory = build_contract_inventory().expect("inventory should build");

    assert_eq!(inventory.counts.rpc_operations, 142);
    assert_eq!(inventory.counts.generated_http_routes, 106);
    assert_eq!(
        inventory.counts.rpc_operations + inventory.counts.explicit_non_rpc_operations,
        inventory.counts.total_operations
    );

    let side_chat = find_op(&inventory, "session/sideChat");
    assert_eq!(side_chat.kind, OperationKind::Rpc);
    let side_chat_rpc = side_chat.rpc.as_ref().expect("rpc metadata");
    assert_eq!(side_chat_rpc.variant, "SessionSideChat");
    assert_eq!(side_chat_rpc.rust_method, "session_side_chat");
    assert_eq!(side_chat_rpc.request_type, "SessionSideChatRequest");
    assert_eq!(side_chat_rpc.response_type, "AgentTurnRef");
    let side_chat_http = side_chat.http.as_ref().expect("http metadata");
    assert_eq!(side_chat_http.verb, "POST");
    assert_eq!(side_chat_http.path, "/v1/sessions/{sessionId}/side-chat");
    assert_eq!(side_chat_http.source, HttpBindingSource::Generated);

    // Embedded profile matches actual GatewayClient / EmbeddedServerClient implementations.
    for id in [
        "file/preview/prepare",
        "file/preview/read",
        "file/preview/close",
    ] {
        assert_eq!(
            find_op(&inventory, id).profiles[&SupportProfile::Embedded],
            ProfileRequirement::Unsupported,
            "{id}"
        );
    }
    for id in [
        "auth/session/read",
        "auth/session/clear",
        "auth/logout",
        "user/current",
        "auth/login/start",
        "computer/create",
        "config/delete",
    ] {
        assert_eq!(
            find_op(&inventory, id).profiles[&SupportProfile::Embedded],
            ProfileRequirement::Required,
            "{id}"
        );
    }
    assert_eq!(
        find_op(&inventory, "config/delete").profiles[&SupportProfile::RemoteClient],
        ProfileRequirement::Required
    );

    // Custom-encoded manual routes never overload GATEWAY_HTTP_ROUTES encoding modes.
    for id in [
        "agent/read",
        "session/activity",
        "timeline/recover",
        "config/update",
        "workspace/doc/write",
        "transfer/llmConfigWrite",
        "stream/sessionEvents",
    ] {
        assert_eq!(
            find_op(&inventory, id).http.as_ref().unwrap().mode,
            "custom",
            "{id}"
        );
    }

    // Optional support always carries a capability flag.
    for op in &inventory.operations {
        if op
            .profiles
            .values()
            .any(|req| *req == ProfileRequirement::Optional)
        {
            assert!(
                op.capability_flag.is_some(),
                "missing capabilityFlag on {}",
                op.id
            );
        }
    }

    assert_eq!(
        inventory.profiles[&SupportProfile::Embedded].primary_transports,
        vec![TransportKind::InProcess]
    );
    assert!(inventory.profiles[&SupportProfile::RemoteClient]
        .primary_transports
        .contains(&TransportKind::HttpRedirect));
    assert!(find_op(&inventory, "session/sideChat")
        .transports
        .contains(&TransportKind::InProcess));
    assert!(!find_op(&inventory, "file/preview/prepare")
        .transports
        .contains(&TransportKind::InProcess));
    // These flows have no independently negotiated discovery flags in P9.
    for id in ["stream/desktop", "auth/mcpOauthCallback"] {
        let op = find_op(&inventory, id);
        assert_eq!(
            op.profiles[&SupportProfile::RemoteClient],
            ProfileRequirement::Required
        );
        assert_eq!(op.capability_flag, None);
    }

    assert!(
        find_op(&inventory, "transfer/filePreviewResource")
            .http
            .as_ref()
            .unwrap()
            .supports_range
    );
}

#[test]
fn validator_rejects_duplicate_ids_and_routes() {
    let mut inventory = build_contract_inventory().unwrap();
    let duplicate = inventory.operations[0].clone();
    inventory.operations.insert(1, duplicate.clone());
    resign(&mut inventory);
    assert_eq!(
        validate_inventory(&inventory).unwrap_err(),
        InventoryValidationError::DuplicateOperationId(duplicate.id)
    );

    let mut inventory = build_contract_inventory().unwrap();
    inventory.operations.push(InventoryOperation {
        id: "transfer/duplicateHealth".to_owned(),
        kind: OperationKind::Transfer,
        transports: vec![TransportKind::HttpRest],
        profiles: profile_map(
            ProfileRequirement::Required,
            ProfileRequirement::Unsupported,
            ProfileRequirement::Unsupported,
        ),
        capability_flag: None,
        rpc: None,
        http: Some(HttpRouteMetadata {
            verb: "GET".to_owned(),
            additional_verbs: Vec::new(),
            path: "/health".to_owned(),
            mode: "none".to_owned(),
            scope: "none".to_owned(),
            source: HttpBindingSource::ExplicitNonRpc,
            supports_range: false,
        }),
    });
    inventory.operations.sort_by(|a, b| a.id.cmp(&b.id));
    resign(&mut inventory);
    assert!(matches!(
        validate_inventory(&inventory).unwrap_err(),
        InventoryValidationError::DuplicateHttpRoute { ref verb, ref path, .. }
            if verb == "GET" && path == "/health"
    ));

    // additionalVerbs collision against another route's primary verb.
    let mut inventory = build_contract_inventory().unwrap();
    find_op_mut(&mut inventory, "transfer/llmConfigRead")
        .http
        .as_mut()
        .unwrap()
        .additional_verbs
        .push("PUT".to_owned());
    resign(&mut inventory);
    assert!(matches!(
        validate_inventory(&inventory).unwrap_err(),
        InventoryValidationError::DuplicateHttpRoute { ref verb, ref path, .. }
            if verb == "PUT" && path == "/v1/llm"
    ));
}

#[test]
fn validator_rejects_missing_unknown_and_unclassified_entries() {
    let mut inventory = build_contract_inventory().unwrap();
    inventory
        .operations
        .retain(|op| op.id != "session/sideChat");
    resign(&mut inventory);
    assert_eq!(
        validate_inventory(&inventory).unwrap_err(),
        InventoryValidationError::MissingManifestOperation("session/sideChat".to_owned())
    );

    let mut inventory = build_contract_inventory().unwrap();
    let mut fake = find_op(&inventory, "session/sideChat").clone();
    fake.id = "session/unknownSynthetic".to_owned();
    fake.http = None;
    fake.profiles.insert(
        SupportProfile::RemoteClient,
        ProfileRequirement::Unsupported,
    );
    inventory.operations.push(fake);
    inventory.operations.sort_by(|a, b| a.id.cmp(&b.id));
    resign(&mut inventory);
    assert_eq!(
        validate_inventory(&inventory).unwrap_err(),
        InventoryValidationError::UnknownManifestOperation("session/unknownSynthetic".to_owned())
    );

    let mut inventory = build_contract_inventory().unwrap();
    find_op_mut(&mut inventory, "session/sideChat")
        .profiles
        .remove(&SupportProfile::RemoteClient);
    resign(&mut inventory);
    assert!(matches!(
        validate_inventory(&inventory).unwrap_err(),
        InventoryValidationError::UnclassifiedOperation { ref id, .. } if id == "session/sideChat"
    ));

    let mut inventory = build_contract_inventory().unwrap();
    find_op_mut(&mut inventory, "discovery/health")
        .transports
        .clear();
    resign(&mut inventory);
    assert!(matches!(
        validate_inventory(&inventory).unwrap_err(),
        InventoryValidationError::UnclassifiedOperation { ref id, .. } if id == "discovery/health"
    ));
}

#[test]
fn validator_rejects_resigned_mutated_metadata() {
    // Stale schemaVersion, protocolVersion, and fixtureVersion.
    let mut inventory = build_contract_inventory().unwrap();
    inventory.schema_version = INVENTORY_SCHEMA_VERSION + 1;
    resign(&mut inventory);
    assert!(matches!(
        validate_inventory(&inventory).unwrap_err(),
        InventoryValidationError::InvalidSchemaVersion { .. }
    ));

    let mut inventory = build_contract_inventory().unwrap();
    inventory.protocol_version = ProtocolVersion { major: 0, minor: 5 };
    resign(&mut inventory);
    assert!(matches!(
        validate_inventory(&inventory).unwrap_err(),
        InventoryValidationError::InvalidProtocolVersion { .. }
    ));

    for bad_fixture in ["", "0", "999"] {
        let mut inventory = build_contract_inventory().unwrap();
        inventory.fixture_version = bad_fixture.to_owned();
        resign(&mut inventory);
        assert!(matches!(
            validate_inventory(&inventory).unwrap_err(),
            InventoryValidationError::InvalidFixtureVersion { .. }
        ));
    }

    // Mutated RPC requestType.
    let mut inventory = build_contract_inventory().unwrap();
    find_op_mut(&mut inventory, "session/sideChat")
        .rpc
        .as_mut()
        .unwrap()
        .request_type = "WrongRequest".to_owned();
    resign(&mut inventory);
    assert!(matches!(
        validate_inventory(&inventory).unwrap_err(),
        InventoryValidationError::InvalidOperationMetadata { ref id, .. }
            if id == "session/sideChat"
    ));

    // Mutated generated HTTP route.
    let mut inventory = build_contract_inventory().unwrap();
    find_op_mut(&mut inventory, "session/sideChat")
        .http
        .as_mut()
        .unwrap()
        .path = "/v1/sessions/{sessionId}/wrong-path".to_owned();
    resign(&mut inventory);
    assert!(matches!(
        validate_inventory(&inventory).unwrap_err(),
        InventoryValidationError::MissingOrMismatchedHttpRoute { ref id, .. }
            if id == "session/sideChat"
    ));

    // Mutated manual HTTP route.
    let mut inventory = build_contract_inventory().unwrap();
    find_op_mut(&mut inventory, "turn/start")
        .http
        .as_mut()
        .unwrap()
        .path = "/v1/turns/wrong".to_owned();
    resign(&mut inventory);
    assert!(matches!(
        validate_inventory(&inventory).unwrap_err(),
        InventoryValidationError::InvalidOperationMetadata { ref id, .. } if id == "turn/start"
    ));

    // Cleared capabilityFlag on optional operation.
    let mut inventory = build_contract_inventory().unwrap();
    find_op_mut(&mut inventory, "swarm/start").capability_flag = None;
    resign(&mut inventory);
    assert!(matches!(
        validate_inventory(&inventory).unwrap_err(),
        InventoryValidationError::InvalidOperationMetadata { ref id, .. } if id == "swarm/start"
    ));

    // Remote client marked required without HTTP route/transport.
    let mut inventory = build_contract_inventory().unwrap();
    find_op_mut(&mut inventory, "initialize")
        .profiles
        .insert(SupportProfile::RemoteClient, ProfileRequirement::Required);
    resign(&mut inventory);
    assert!(matches!(
        validate_inventory(&inventory).unwrap_err(),
        InventoryValidationError::InvalidOperationMetadata { ref id, .. } if id == "initialize"
    ));

    // Mutated top-level profile descriptor.
    let mut inventory = build_contract_inventory().unwrap();
    inventory
        .profiles
        .get_mut(&SupportProfile::Embedded)
        .unwrap()
        .description = "tampered".to_owned();
    resign(&mut inventory);
    assert!(matches!(
        validate_inventory(&inventory).unwrap_err(),
        InventoryValidationError::InvalidOperationMetadata { ref id, .. } if id == "profiles"
    ));
}

#[test]
fn validator_rejects_digest_order_and_stream_removal() {
    let mut inventory = build_contract_inventory().unwrap();
    inventory.digest = format!("sha256:{}", "0".repeat(64));
    assert!(matches!(
        validate_inventory(&inventory).unwrap_err(),
        InventoryValidationError::InvalidDigest { .. }
    ));

    let mut inventory = build_contract_inventory().unwrap();
    inventory.operations.swap(0, 1);
    resign(&mut inventory);
    assert!(matches!(
        validate_inventory(&inventory).unwrap_err(),
        InventoryValidationError::UnsortedOperations { .. }
    ));

    let mut inventory = build_contract_inventory().unwrap();
    inventory
        .operations
        .retain(|op| op.kind != OperationKind::Stream);
    resign(&mut inventory);
    assert_eq!(
        validate_inventory(&inventory).unwrap_err(),
        InventoryValidationError::MissingNonRpcCategory(OperationKind::Stream)
    );

    let mut inventory = build_contract_inventory().unwrap();
    inventory
        .operations
        .retain(|op| op.id != "stream/sessionEvents");
    resign(&mut inventory);
    assert!(matches!(
        validate_inventory(&inventory).unwrap_err(),
        InventoryValidationError::InvalidOperationMetadata { ref id, .. }
            if id == "stream/sessionEvents"
    ));
}

#[test]
fn mobile_http_table_matches_manifest() {
    let expected = serde_json::to_string_pretty(&http_route_specs()).unwrap();
    let actual =
        std::fs::read_to_string(inventory_fixture_path().with_file_name("gateway-http.json"))
            .unwrap();
    assert_eq!(actual, format!("{expected}\n"), "run just gen-app-protocol");
}
