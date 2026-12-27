use super::*;
use std::path::Path;
use std::process::Output;
use talos_gateway::SwarmRoleSocket;
use talos_service::swarm::{Role, RoleScope, SwarmService, SwarmTurn};
use talos_types::swarm::{BoardPage, BoardPost, BoardPostRequest, Revision};
use tokio::io::AsyncWriteExt;

// A controlled launch only. No arbitrary agent command, inherited environment or shell.
// Bind Seatbelt literals via parameters to keep paths out of the policy source.
fn isolated(program: &Path, socket: &Path) -> Command {
    let mut command = Command::new("/usr/bin/sandbox-exec");
    let program = program.canonicalize().unwrap();
    let socket = socket.canonicalize().unwrap();
    command
        .env_clear()
        .current_dir("/")
        .args(["-p", include_str!("isolated.sbpl")])
        .arg(format!("-DCLI={}", program.display()))
        .arg(format!("-DSOCKET={}", socket.display()))
        .arg("--")
        .arg(program)
        .env(ROLE_SOCKET_ENV, socket)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

async fn invoke(turn: &SwarmTurn, post: Option<&BoardPostRequest>) -> Output {
    let socket = SwarmRoleSocket::bind().unwrap();
    let mut child = isolated(&executable(), socket.path())
        .args([
            "swarm",
            "board",
            if post.is_some() { "post" } else { "read" },
        ])
        .spawn()
        .unwrap();
    if let Some(post) = post {
        let mut stdin = child.stdin.take().unwrap();
        stdin
            .write_all(&serde_json::to_vec(post).unwrap())
            .await
            .unwrap();
    }
    let served = socket
        .serve_once(&child, |request| turn.handle(request))
        .await;
    let output = timeout(Duration::from_secs(7), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(served.is_ok(), "{served:?} {output:?}");
    output
}

fn page(output: Output) -> BoardPage {
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn coordinator_scope() -> RoleScope {
    RoleScope {
        account_id: "alice".into(),
        computer_id: "computer".into(),
        session_id: "source".into(),
        generation: 0,
        turn_id: "turn".into(),
        task_id: "task".into(),
        revision: Revision {
            objective_revision: 1,
            plan_revision: 1,
        },
        role: Role::Coordinator,
    }
}

async fn board_service(
    directory: &Path,
    coordinator: &RoleScope,
    member: Option<&RoleScope>,
) -> SwarmService {
    let store = std::sync::Arc::new(
        talos_store::SqliteExecutionStore::open(&directory.join("execution.sqlite"))
            .await
            .unwrap(),
    );
    for scope in std::iter::once(coordinator).chain(member) {
        talos_store::test_fixtures::start(&store, &scope.session_id, None, 1).await;
    }
    let service = SwarmService::new(store);
    service
        .create(coordinator, "Review findings")
        .await
        .unwrap();
    if let Some(member) = member {
        service.bind(coordinator, member).await.unwrap();
    }
    service
}

#[tokio::test]
async fn isolated_cli_posts_once_and_reads_as_a_different_participant() {
    let coordinator = coordinator_scope();
    let member = RoleScope {
        session_id: "private".into(),
        role: Role::Member {
            member_id: "research".into(),
            assignment_id: "assignment".into(),
        },
        ..coordinator.clone()
    };
    let directory = tempfile::tempdir().unwrap();
    let service = board_service(directory.path(), &coordinator, Some(&member)).await;
    let mut turn = service.admit(member.clone()).await.unwrap();
    let post = BoardPostRequest {
        client_request_id: "retry".into(),
        expected_revision: member.revision.clone(),
        body: "Ready for review".into(),
    };
    let expected = BoardPage {
        posts: vec![BoardPost {
            seq: 1,
            sender: "member/research".into(),
            body: post.body.clone(),
        }],
        latest_seq: 1,
        has_more: false,
    };
    for _ in 0..2 {
        assert_eq!(page(invoke(&turn, Some(&post)).await), expected);
    }
    turn.revoke();
    let denied = invoke(&turn, Some(&post)).await;
    assert!(!denied.status.success());
    assert!(denied.stdout.is_empty());
    let owner = service.admit(coordinator).await.unwrap();
    assert_eq!(page(invoke(&owner, None).await), expected);
}

#[tokio::test]
async fn isolation_denies_login_loopback_and_another_role_socket() {
    const LOGIN: &str = "TEST_LOGIN_FILE";
    const OTHER: &str = "TEST_OTHER_SOCKET";
    const ADDRESS: &str = "TEST_LISTENER";
    if let Some(login) = std::env::var_os(LOGIN) {
        assert!(std::fs::read(login).is_err());
        assert!(std::net::TcpStream::connect(std::env::var(ADDRESS).unwrap()).is_err());
        assert!(std::os::unix::net::UnixStream::connect(std::env::var_os(OTHER).unwrap()).is_err());
        assert!(std::os::unix::net::UnixStream::connect(
            std::env::var_os(ROLE_SOCKET_ENV).unwrap()
        )
        .is_ok());
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let login = home.path().join("login");
    std::fs::write(&login, "synthetic credential").unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let socket = SwarmRoleSocket::bind().unwrap();
    let other = SwarmRoleSocket::bind().unwrap();
    let output = isolated(&std::env::current_exe().unwrap(), socket.path())
        .args([
            "--exact",
            "isolated::isolation_denies_login_loopback_and_another_role_socket",
        ])
        .env(LOGIN, login)
        .env(OTHER, other.path().canonicalize().unwrap())
        .env(ADDRESS, listener.local_addr().unwrap().to_string())
        .output()
        .await
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{output:?}"
    );
}

#[tokio::test]
async fn fresh_cli_without_role_environment_cannot_reach_a_user_gateway() {
    let home = tempfile::tempdir().unwrap();
    let socket = SwarmRoleSocket::bind().unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut child = isolated(&executable(), socket.path())
        .env_remove(ROLE_SOCKET_ENV)
        .env("TALOS_HOME", home.path())
        .arg("--gateway")
        .arg(format!("http://{}", listener.local_addr().unwrap()))
        .args(["--token-stdin", "status"])
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"synthetic-token\n")
        .await
        .unwrap();
    let output = timeout(Duration::from_secs(15), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert_eq!(
        String::from_utf8_lossy(&output.stderr).trim(),
        "Talos Server product API is unavailable."
    );
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert_eq!(home.path().read_dir().unwrap().count(), 0);
}

#[path = "kernel.rs"]
mod kernel;

#[cfg(feature = "acp-pi")]
#[path = "acp.rs"]
mod acp;
