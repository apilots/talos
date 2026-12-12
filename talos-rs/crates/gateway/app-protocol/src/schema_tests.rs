use super::*;
use std::path::PathBuf;

#[test]
fn json_schema_fixture_is_current() {
    let expected = generate_json_schema();
    let actual = std::fs::read_to_string(schema_fixture_path())
        .expect("schema fixture should be checked in");
    assert_eq!(actual, expected);
}

#[test]
fn typescript_fixture_is_current() {
    for (name, expected) in [
        ("app-protocol.ts", generate_typescript()),
        ("agents.ts", generate_agents_typescript()),
        ("automation.ts", generate_automation_typescript()),
        ("browser.ts", generate_browser_typescript()),
        ("desktop.ts", generate_desktop_typescript()),
        ("file-preview.ts", generate_file_preview_typescript()),
        (
            "external-permission.ts",
            generate_external_permission_typescript(),
        ),
        ("worker-runtime.ts", generate_worker_runtime_typescript()),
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
