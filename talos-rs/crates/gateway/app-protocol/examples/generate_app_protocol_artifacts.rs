use std::fs;
use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let schema_path = manifest_dir.join("schemas/app-protocol.schema.json");
    let ts_path = manifest_dir
        .join("../../../../talos-app/ts-sdk/packages/core/src/generated/app-protocol.ts");
    let inventory_path = manifest_dir.join("../../../../sdk/contracts/inventory.json");

    fs::create_dir_all(schema_path.parent().expect("schema parent should exist"))
        .expect("schema directory should be created");
    fs::create_dir_all(ts_path.parent().expect("typescript parent should exist"))
        .expect("typescript directory should be created");
    fs::create_dir_all(
        inventory_path
            .parent()
            .expect("inventory parent should exist"),
    )
    .expect("inventory directory should be created");

    fs::write(
        schema_path,
        talos_app_protocol::schema::generate_json_schema(),
    )
    .expect("schema fixture should be written");
    fs::write(
        ts_path.with_file_name("agents.ts"),
        talos_app_protocol::schema::generate_agents_typescript(),
    )
    .expect("Agent typescript fixture should be written");
    fs::write(
        ts_path.with_file_name("git.ts"),
        talos_app_protocol::schema::generate_git_typescript(),
    )
    .expect("Git typescript fixture should be written");
    fs::write(
        ts_path.with_file_name("artifacts.ts"),
        talos_app_protocol::schema::generate_artifacts_typescript(),
    )
    .expect("Artifact typescript fixture should be written");
    fs::write(
        ts_path.with_file_name("automation.ts"),
        talos_app_protocol::schema::generate_automation_typescript(),
    )
    .expect("automation typescript fixture should be written");
    fs::write(
        ts_path.with_file_name("browser.ts"),
        talos_app_protocol::schema::generate_browser_typescript(),
    )
    .expect("browser typescript fixture should be written");
    fs::write(
        ts_path.with_file_name("desktop.ts"),
        talos_app_protocol::schema::generate_desktop_typescript(),
    )
    .expect("desktop typescript fixture should be written");
    fs::write(
        ts_path.with_file_name("file-preview.ts"),
        talos_app_protocol::schema::generate_file_preview_typescript(),
    )
    .expect("file preview typescript fixture should be written");
    fs::write(
        ts_path.with_file_name("gateway-client.ts"),
        talos_app_protocol::schema::generate_gateway_client_typescript(),
    )
    .expect("gateway client typescript fixture should be written");
    fs::write(
        ts_path.with_file_name("subagents.ts"),
        talos_app_protocol::schema::generate_subagents_typescript(),
    )
    .expect("subagents typescript fixture should be written");
    fs::write(
        ts_path.with_file_name("swarm.ts"),
        talos_app_protocol::schema::generate_swarm_typescript(),
    )
    .expect("swarm typescript fixture should be written");
    fs::write(
        ts_path.with_file_name("user-action.ts"),
        talos_app_protocol::schema::generate_user_action_typescript(),
    )
    .expect("user-action typescript fixture should be written");
    fs::write(ts_path, talos_app_protocol::schema::generate_typescript())
        .expect("typescript fixture should be written");
    let routes = talos_app_protocol::schema::gateway_http_route_specs();
    let json = serde_json::to_string_pretty(&routes).expect("serialize SDK HTTP routes");
    fs::write(
        inventory_path.with_file_name("gateway-http.json"),
        format!("{json}\n"),
    )
    .expect("SDK HTTP route fixture should be written");
    fs::write(
        inventory_path,
        talos_app_protocol::schema::generate_inventory_json(),
    )
    .expect("contract inventory fixture should be written");
}
