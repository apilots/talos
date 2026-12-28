use super::*;
use std::path::PathBuf;

#[test]
fn json_schema_fixture_is_current() {
    let expected = generate_json_schema();
    let actual = std::fs::read_to_string(schema_fixture_path())
        .expect("schema fixture should be checked in");
    assert_eq!(actual, expected);

    let schema: serde_json::Value = serde_json::from_str(&actual).unwrap();
    let definitions = &schema["definitions"];
    let requests = definitions["ClientRequestParams"]["oneOf"]
        .as_array()
        .unwrap();
    let results = definitions["GatewayRpcResults"]["properties"]
        .as_object()
        .unwrap();
    assert_eq!(requests.len(), results.len());
    for request in requests {
        let method = request["properties"]["method"]["enum"][0].as_str().unwrap();
        assert!(results.contains_key(method), "missing result for {method}");
    }
    for (method, name) in [
        ("swarm/start", "SwarmTaskSnapshot"),
        ("swarm/list", "SwarmListResponse"),
        ("swarm/get", "SwarmTaskSnapshot"),
        ("swarm/board/list", "SwarmBoardPage"),
        ("swarm/decide", "SwarmTaskSnapshot"),
        ("session/delete", "SessionDeleteResponse"),
        ("model/list", "ModelListResponse"),
        ("config/get", "ConfigResponse"),
    ] {
        assert_eq!(results[method]["$ref"], format!("#/definitions/{name}"));
        assert!(definitions[name].is_object());
    }
    let root_refs: std::collections::BTreeSet<&str> = schema["properties"]
        .as_object()
        .unwrap()
        .values()
        .filter_map(|v| v.get("$ref").and_then(|r| r.as_str()))
        .collect();
    for (method, value) in results {
        if let Some(ref_path) = value.get("$ref").and_then(|r| r.as_str()) {
            assert!(
                root_refs.contains(ref_path),
                "missing root JSON schema property for {method} ({ref_path})"
            );
        }
    }
    assert_eq!(results["desktop/streamOpen"]["type"], "null");
}

#[test]
fn typescript_fixture_is_current() {
    for (name, expected) in [
        ("app-protocol.ts", generate_typescript()),
        ("agents.ts", generate_agents_typescript()),
        ("git.ts", generate_git_typescript()),
        ("artifacts.ts", generate_artifacts_typescript()),
        ("automation.ts", generate_automation_typescript()),
        ("browser.ts", generate_browser_typescript()),
        ("desktop.ts", generate_desktop_typescript()),
        ("file-preview.ts", generate_file_preview_typescript()),
        ("gateway-client.ts", generate_gateway_client_typescript()),
        ("subagents.ts", generate_subagents_typescript()),
        ("swarm.ts", generate_swarm_typescript()),
        ("user-action.ts", generate_user_action_typescript()),
    ] {
        let actual = std::fs::read_to_string(typescript_fixture_path().with_file_name(name))
            .expect("typescript fixture should be checked in");
        assert_eq!(actual, expected, "{name}");
    }
}

fn schema_fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("schemas/app-protocol.schema.json")
}

fn typescript_fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../talos-app/ts-sdk/packages/core/src/generated/app-protocol.ts")
}
