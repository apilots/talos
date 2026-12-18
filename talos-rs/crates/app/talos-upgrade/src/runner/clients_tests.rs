use super::*;
use crate::runner::{write_state, UpgradeState};

fn setup(version: &str, product: LocalProduct) -> (tempfile::TempDir, TalosPaths) {
    let home = tempfile::tempdir().unwrap();
    let paths = TalosPaths::from_home(home.path().into());
    let mut state = UpgradeState::new(Version::parse(version).unwrap());
    state.products.insert(product);
    write_state(
        &home.path().join(UPGRADE_DIR).join(UPGRADE_STATE_FILE),
        &state,
    )
    .unwrap();
    (home, paths)
}

fn open(client: LocalProduct, paths: &TalosPaths, version: &str) -> ClientAccess {
    client
        .admit(paths, &Version::parse(version).unwrap())
        .unwrap()
}

#[test]
fn desktop_binds_only_its_own_home_and_terminal_cannot_advance_it() {
    let (_home, paths) = setup("0.1.21", LocalProduct::Desktop);
    let (_other, other) = setup("0.1.21", LocalProduct::Tui);
    let desktop = open(LocalProduct::Desktop, &paths, "0.1.21");
    assert!(matches!(desktop, ClientAccess::Granted(_)));
    assert!(matches!(
        open(LocalProduct::Tui, &paths, "0.1.21"),
        ClientAccess::Granted(_)
    ));
    drop(desktop);
    for version in ["0.1.20", "0.1.21-1", "0.1.22-SNAPSHOT"] {
        assert!(matches!(open(LocalProduct::Tui, &paths, version),
            ClientAccess::RequiresVersion(v) if v == "0.1.21"));
    }
    assert!(matches!(
        open(LocalProduct::Tui, &other, "0.1.22"),
        ClientAccess::Granted(_)
    ));
    assert!(!paths.conf_dir.exists());
    assert!(!paths.data_dir.exists());
}

#[test]
fn upgrades_wait_for_the_last_running_client_and_ignore_stale_metadata() {
    let (_home, paths) = setup("0.1.21", LocalProduct::Tui);
    let first = open(LocalProduct::Tui, &paths, "0.1.21");
    let last = open(LocalProduct::Tui, &paths, "0.1.21");
    drop(first);
    assert!(matches!(open(LocalProduct::Desktop, &paths, "0.1.21-1"),
        ClientAccess::Busy(v) if v == "0.1.21"));
    drop(last);
    let upgrading = open(LocalProduct::Desktop, &paths, "0.1.21-1");
    assert!(matches!(upgrading, ClientAccess::Granted(_)));
    assert!(matches!(open(LocalProduct::Tui, &paths, "0.1.21"),
        ClientAccess::RequiresHostUpgrade(v) if v == "0.1.21-1"));
}

#[test]
fn reject_a_downgrade_before_touching_configuration_or_migrations() {
    let (_home, paths) = setup("0.1.21-1", LocalProduct::Tui);
    for client in [LocalProduct::Tui, LocalProduct::Desktop] {
        assert!(matches!(open(client, &paths, "0.1.21"),
            ClientAccess::RequiresVersion(v) if v == "0.1.21-1"));
    }
    assert!(!paths.conf_dir.exists());
    assert!(!paths.data_dir.exists());
}

#[test]
fn server_home_does_not_require_desktop_and_same_version_terminal_can_join() {
    let (_home, paths) = setup("0.1.22", LocalProduct::Server);
    let server = open(LocalProduct::Server, &paths, "0.1.22");
    assert!(matches!(server, ClientAccess::Granted(_)));
    assert!(matches!(
        open(LocalProduct::Tui, &paths, "0.1.22"),
        ClientAccess::Granted(_)
    ));
    drop(server);
    assert!(matches!(
        open(LocalProduct::Tui, &paths, "0.1.23"),
        ClientAccess::RequiresVersion(_)
    ));
    assert!(matches!(
        open(LocalProduct::Server, &paths, "0.1.23"),
        ClientAccess::Granted(_)
    ));
}

#[test]
fn interrupted_upgrade_protects_the_old_home_without_claiming_success() {
    let (_home, paths) = setup("0.1.21", LocalProduct::Tui);
    let path = paths.talos_home.join(UPGRADE_DIR).join(UPGRADE_STATE_FILE);
    assert!(matches!(
        open(LocalProduct::Desktop, &paths, "0.1.22"),
        ClientAccess::Granted(_)
    ));
    let state = load_state(&path).unwrap().unwrap();
    assert_eq!(state.product_version, Version::new(0, 1, 21));
    assert_eq!(state.pending_version, Some(Version::new(0, 1, 22)));
    assert!(matches!(
        open(LocalProduct::Tui, &paths, "0.1.21"),
        ClientAccess::RequiresHostUpgrade(_)
    ));
    for guest in [LocalProduct::Tui, LocalProduct::AppServer] {
        assert!(matches!(open(guest, &paths, "0.1.22"),
            ClientAccess::RequiresHostUpgrade(v) if v == "0.1.22"));
    }
    assert!(matches!(
        open(LocalProduct::Desktop, &paths, "0.1.22"),
        ClientAccess::Granted(_)
    ));
}

#[test]
fn generic_sdk_use_does_not_bind_a_home_to_desktop() {
    let (_home, paths) = setup("0.1.21", LocalProduct::AppServer);
    assert!(matches!(
        open(LocalProduct::Tui, &paths, "0.1.22"),
        ClientAccess::Granted(_)
    ));
}
