use super::*;

use talos_types::AgentTurnRef;

#[test]
fn other_owner_gets_a_typed_refusal_until_the_session_is_released() {
    let root = tempfile::tempdir().unwrap();
    let first = SessionOwner::new(root.path(), SessionOwnerKind::Tui);
    let second = SessionOwner::new(root.path(), SessionOwnerKind::Server);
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
    let owner = SessionOwner::new(root.path(), SessionOwnerKind::Server);
    let other = SessionOwner::new(root.path(), SessionOwnerKind::Server);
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
