use std::fs;
use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let schema_path = manifest_dir.join("schemas/app-protocol.schema.json");
    let ts_path = manifest_dir
        .join("../../../../talos-app/ts-sdk/packages/core/src/generated/app-protocol.ts");

    fs::create_dir_all(schema_path.parent().expect("schema parent should exist"))
        .expect("schema directory should be created");
    fs::create_dir_all(ts_path.parent().expect("typescript parent should exist"))
        .expect("typescript directory should be created");

    fs::write(
        schema_path,
        talos_app_protocol::schema::generate_json_schema(),
    )
    .expect("schema fixture should be written");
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
        ts_path.with_file_name("worker-runtime.ts"),
        talos_app_protocol::schema::generate_worker_runtime_typescript(),
    )
    .expect("worker runtime typescript fixture should be written");
    fs::write(
        ts_path.with_file_name("file-preview.ts"),
        talos_app_protocol::schema::generate_file_preview_typescript(),
    )
    .expect("file preview typescript fixture should be written");
    fs::write(
        ts_path.with_file_name("session-activity.ts"),
        talos_app_protocol::schema::generate_session_activity_typescript(),
    )
    .expect("session activity typescript fixture should be written");
    fs::write(
        ts_path.with_file_name("native-session.ts"),
        talos_app_protocol::schema::generate_native_session_typescript(),
    )
    .expect("native session typescript fixture should be written");
    fs::write(ts_path, talos_app_protocol::schema::generate_typescript())
        .expect("typescript fixture should be written");
}
