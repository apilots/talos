use super::*;

#[test]
fn packaged_connections_config_seeds_once_and_preserves_local_settings() {
    let home = tempfile::tempdir().unwrap();
    let paths = TalosPaths::from_home(home.path().to_owned());
    let resources = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    let config = ServiceConfig::load_at(&paths, None, || Ok(resources)).unwrap();
    assert_eq!(
        config.connections.base_url,
        "https://connections.talos.love"
    );
    assert_eq!(
        config.connections.preview_base_url.as_deref(),
        Some("https://preview.talos.love")
    );
    assert_eq!(
        PathBuf::from(config.logging.file.unwrap()),
        paths.logs_dir.join("talos-connections.log")
    );
    let custom = "gateway: {host: localhost, port: 9876, auth: true}
cloud: {api_base_url: https://api.example.org, web_base_url: https://cloud.example.org}
connections: {base_url: https://Connections.example.org:8443/}";
    let file = paths.conf_dir.join(FILE);
    talos_fs::write_bytes(&file, custom.as_bytes()).unwrap();
    let local = ServiceConfig::load_at(&paths, None, || unreachable!()).unwrap();
    assert_eq!(
        local.connections.base_url,
        "https://connections.example.org:8443"
    );
    assert_eq!(local.gateway.port, 9876);
    let external = home.path().join("custom.yaml");
    talos_fs::write_bytes(&external, custom.replace("9876", "8787").as_bytes()).unwrap();
    let configured = ServiceConfig::load_at(&paths, Some(&external), || unreachable!()).unwrap();
    assert_eq!(configured.gateway.port, 8787);
}
