use super::*;

use talos_types::AgentTurnRef;

#[test]
fn other_owner_gets_a_typed_refusal_until_the_session_is_released() {
    let root = tempfile::tempdir().unwrap();
    let first = SessionOwner::new(
        root.path(),
        SessionOwnerKind::Tui,
        SessionScanScope::Selected,
    );
    let second = SessionOwner::new(root.path(), SessionOwnerKind::Server, SessionScanScope::All);
    let lease = first.pin("session-a").unwrap();
    let Err(error) = second.pin("session-a") else {
        panic!("the active operation must remain locked");
    };
    assert!(error.is_code(ErrorCode::SessionHeld));
    assert!(matches!(
        error.to_api_error().localization,
        Some(ErrorLocalization::SessionHeld { session_id, owner_kind: SessionOwnerKind::Tui, pid, .. })
            if session_id == "session-a" && pid == u64::from(std::process::id())
    ));
    drop(lease);
    assert!(second.pin("session-a").is_ok());
}

#[test]
fn settling_a_turn_does_not_release_a_new_admission() {
    let root = tempfile::tempdir().unwrap();
    let owner = SessionOwner::new(root.path(), SessionOwnerKind::Server, SessionScanScope::All);
    let other = SessionOwner::new(root.path(), SessionOwnerKind::Server, SessionScanScope::All);
    let old = AgentTurnRef::new("session", "old");
    let new = AgentTurnRef::new("session", "new");
    let old_admission = owner.pin("session").unwrap();
    old_admission.retain_turn(&old.turn_id);
    drop(old_admission);
    let new_admission = owner.pin("session").unwrap();
    owner.release_turn(&old);
    assert!(other.pin("session").is_err());
    new_admission.retain_turn(&new.turn_id);
    drop(new_admission);
    owner.release_turn(&old);
    assert!(other.pin("session").is_err());
    owner.release_turn(&new);
    assert!(other.pin("session").is_ok());
}

#[test]
fn scan_scope_distinguishes_resident_foreground_and_one_shot_commands() {
    let root = tempfile::tempdir().unwrap();
    let server = SessionOwner::new(root.path(), SessionOwnerKind::Server, SessionScanScope::All);
    let exec = SessionOwner::new(
        root.path(),
        SessionOwnerKind::Exec,
        SessionScanScope::Disabled,
    );
    let foreground = SessionOwner::new(
        root.path(),
        SessionOwnerKind::Cli,
        SessionScanScope::Selected,
    );
    let tui = SessionOwner::new(
        root.path(),
        SessionOwnerKind::Tui,
        SessionScanScope::Selected,
    );
    exec.select_for_scan("exec");
    foreground.select_for_scan("foreground");
    tui.select_for_scan("tui");
    assert!(exec.try_for_scan("exec").unwrap().is_none());
    assert!(exec.try_for_scan("free").unwrap().is_none());
    assert!(foreground.try_for_scan("free").unwrap().is_none());
    assert!(foreground.try_for_scan("foreground").unwrap().is_some());
    assert!(tui.try_for_scan("free").unwrap().is_none());
    let permit = tui.try_for_scan("tui").unwrap().unwrap();
    tui.select_for_scan("other");
    assert!(server.try_for_scan("tui").unwrap().is_none());
    drop(permit);
    assert!(server.try_for_scan("foreground").unwrap().is_some());
    assert!(server.try_for_scan("free").unwrap().is_some());
    assert!(server.try_for_scan("tui").unwrap().is_some());
}

#[test]
fn tui_turn_selection_scopes_new_scans_without_reserving_or_abandoning_work() {
    let root = tempfile::tempdir().unwrap();
    let tui = SessionOwner::new(
        root.path(),
        SessionOwnerKind::Tui,
        SessionScanScope::Selected,
    );
    let peer = SessionOwner::new(
        root.path(),
        SessionOwnerKind::Desktop,
        SessionScanScope::All,
    );
    assert!(tui.background_scan_enabled());
    assert!(tui.try_for_scan("a").unwrap().is_none());
    tui.select_for_scan("a");
    let busy = peer.pin("a").unwrap();
    assert!(tui.try_for_scan("a").unwrap().is_none());
    drop(busy);
    let scan = tui.try_for_scan("a").unwrap().unwrap();
    scan.retain_turn("turn");
    drop(scan);
    tui.select_for_scan("b");
    assert!(tui.try_for_scan("a").unwrap().is_none());
    assert!(peer.pin("a").err().unwrap().is_code(ErrorCode::SessionHeld));
    tui.release_turn(&AgentTurnRef::new("a", "turn"));
    assert!(peer.pin("a").is_ok());
    drop(tui.try_for_scan("b").unwrap().unwrap());
    assert!(peer.pin("b").is_ok()); // Still selected.
}
