use std::path::PathBuf;

use super::*;

fn inventory_fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../../sdk/contracts/inventory.json")
}

fn find_op<'a>(inventory: &'a ContractInventory, id: &str) -> &'a InventoryOperation {
    inventory
        .operations
        .iter()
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

    assert_eq!(
        inventory.counts.generated_http_routes,
        http_route_specs().len()
    );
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
fn mobile_http_table_matches_manifest() {
    let expected = serde_json::to_string_pretty(&http_route_specs()).unwrap();
    let actual =
        std::fs::read_to_string(inventory_fixture_path().with_file_name("gateway-http.json"))
            .unwrap();
    assert_eq!(actual, format!("{expected}\n"), "run just gen-app-protocol");
}
