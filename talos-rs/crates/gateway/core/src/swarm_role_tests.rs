use super::*;
use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use talos_types::swarm::{BoardPage, BoardPageRequest};
use tokio::process::Command;

const TEST_SOCKET: &str = "TALOS_TEST_ROLE_SOCKET";

fn spawn_peer(socket: &SwarmRoleSocket, test: &str) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test])
        .env(TEST_SOCKET, socket.path())
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

#[tokio::test]
async fn only_spawned_cli_can_read_once() {
    if let Some(path) = std::env::var_os(TEST_SOCKET) {
        let mut peer = UnixStream::connect(&path).unwrap();
        let request = BoardRequest::Read(BoardPageRequest {
            after_seq: Some(5),
            before_seq: None,
            limit: Some(1),
        });
        let request = serde_json::to_vec(&request).unwrap();
        peer.write_all(&(request.len() as u32).to_be_bytes())
            .unwrap();
        peer.write_all(&request).unwrap();
        let mut prefix = [0; 4];
        peer.read_exact(&mut prefix).unwrap();
        let mut reply = vec![0; u32::from_be_bytes(prefix) as usize];
        peer.read_exact(&mut reply).unwrap();
        assert!(matches!(
            serde_json::from_slice(&reply).unwrap(),
            BoardReply::Success(BoardPage { latest_seq: 5, .. })
        ));
        assert!(UnixStream::connect(path).is_err());
        return;
    }

    let socket = SwarmRoleSocket::bind().unwrap();
    let path = socket.path().to_owned();
    assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
    assert_eq!(
        path.parent().unwrap().metadata().unwrap().mode() & 0o777,
        0o700
    );
    let mut child = spawn_peer(&socket, "swarm_role::tests::only_spawned_cli_can_read_once");
    socket
        .serve_once(&child, |request| async move {
            assert!(matches!(
                request,
                BoardRequest::Read(BoardPageRequest {
                    after_seq: Some(5),
                    ..
                })
            ));
            BoardReply::Success(BoardPage {
                posts: vec![],
                latest_seq: 5,
                has_more: false,
            })
        })
        .await
        .unwrap();
    assert!(child.wait().await.unwrap().success());
    assert!(!path.parent().unwrap().exists());
}

#[tokio::test]
async fn oversized_frame_is_rejected_before_reading_payload() {
    if let Some(path) = std::env::var_os(TEST_SOCKET) {
        let mut peer = UnixStream::connect(path).unwrap();
        peer.write_all(&u32::MAX.to_be_bytes()).unwrap();
        // macOS can only return peer credentials while the client is connected.
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
        return;
    }
    let socket = SwarmRoleSocket::bind().unwrap();
    let mut child = spawn_peer(
        &socket,
        "swarm_role::tests::oversized_frame_is_rejected_before_reading_payload",
    );
    let error = socket
        .serve_once(&child, |_| async { panic!("oversized request") })
        .await
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(child.wait().await.unwrap().success());
}

fn idle_child() -> Child {
    Command::new("/bin/cat")
        .stdin(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

#[tokio::test(start_paused = true)]
async fn timeout_closes_listener_and_removes_directory() {
    let mut child = idle_child();
    let socket = SwarmRoleSocket::bind().unwrap();
    let path = socket.path().to_owned();
    let error = socket
        .serve_once(&child, |_| async { panic!("unexpected connection") })
        .await
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert!(!path.parent().unwrap().exists());
    child.wait().await.unwrap();
}

#[tokio::test]
async fn same_uid_with_different_pid_and_reaped_child_are_denied() {
    let mut child = idle_child();
    for reaped in [false, true] {
        if reaped {
            child.wait().await.unwrap();
        }
        let socket = SwarmRoleSocket::bind().unwrap();
        let path = socket.path().to_owned();
        let _peer = UnixStream::connect(&path).unwrap();
        let error = socket
            .serve_once(&child, |_| async { panic!("unauthorized request") })
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(!path.parent().unwrap().exists());
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn adapter_requires_both_cli_identity_and_ancestry() {
    let mut child = idle_child();
    let pid = child.id().unwrap();
    let cli = Path::new("/bin/cat").canonicalize().unwrap();
    assert!(local::is_role_cli(pid, std::process::id(), &cli));
    assert!(!local::is_role_cli(
        pid,
        std::process::id(),
        Path::new("/bin/bash")
    ));
    assert!(!local::is_role_cli(pid, pid, &cli));
    child.wait().await.unwrap();
}
