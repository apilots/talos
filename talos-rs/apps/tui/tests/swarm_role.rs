//! Exercise the single installed entry point with a real peer and no user profile.
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use talos_types::swarm::ROLE_SOCKET_ENV;
use tokio::process::Command;
use tokio::time::timeout;

fn executable() -> PathBuf {
    std::env::var_os("CARGO_BIN_EXE_talos").unwrap().into()
}

#[tokio::test]
async fn no_control_or_credential_fallback() {
    let home = tempfile::tempdir().unwrap();
    let missing = home.path().join("missing");
    let invoke = |args: &[&str]| {
        let mut command = Command::new(executable());
        command
            .env_clear()
            .env("TALOS_HOME", home.path())
            .current_dir(home.path())
            .args(args)
            .kill_on_drop(true)
            .stdin(Stdio::null());
        command
    };
    let read = &["swarm", "board", "read"];
    for (args, role) in [
        (&read[..], false),
        (read, true),
        (&["--browser-mcp"], true),
        (&["status"], true),
        (&["artifacts", "list"], true),
        (
            &["artifacts", "publish", "--session", "s", "--", "report.txt"],
            true,
        ),
        (&["session", "list"], true),
        (&["swarm", "start", "--session", "s", "verify"], true),
        (&["swarm", "list", "--session", "s"], true),
        (&["swarm", "confirm"], true),
        (
            &[
                "swarm",
                "confirm",
                "--session",
                "s",
                "--task",
                "t",
                "--request-id",
                "r",
                "--objective-revision",
                "1",
                "--plan-revision",
                "2",
            ],
            true,
        ),
        (&["swarm", "status", "--session", "s", "--task", "t"], true),
        (&["swarm", "cancel"], true),
        (&["swarm", "message"], true),
        (
            &[
                "--gateway",
                "http://127.0.0.1:1",
                "--token-stdin",
                "swarm",
                "board",
                "read",
            ],
            true,
        ),
    ] {
        let mut command = invoke(args);
        if role {
            command.env(ROLE_SOCKET_ENV, &missing);
        }
        let output = timeout(Duration::from_secs(15), command.output())
            .await
            .unwrap()
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(output.stdout.is_empty());
    }
    for key in ["TALOS_SYSTEM_TOKEN", "TALOS_GATEWAY_URL"] {
        let output = invoke(read)
            .env(ROLE_SOCKET_ENV, &missing)
            .env(key, "never-print-this")
            .output()
            .await
            .unwrap();
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("private Swarm role channel"), "{error}");
        assert!(!error.contains("never-print-this"));
    }
    for args in [
        &["swarm", "status", "--session", "source", "--task", "task"][..],
        &["swarm", "start", "--session", "source", "verify"],
        &["swarm", "list", "--session", "source"],
    ] {
        let owner = invoke(args)
            .env("TALOS_SYSTEM_TOKEN", "never-print-this")
            .output()
            .await
            .unwrap();
        assert!(!owner.status.success());
        let diagnostic = String::from_utf8_lossy(&owner.stderr);
        assert!(diagnostic.contains("Swarm cannot use system credentials."));
        assert!(!diagnostic.contains("never-print-this"));
    }
    assert_eq!(home.path().read_dir().unwrap().count(), 0);
}

#[cfg(target_os = "macos")]
#[path = "swarm_role/isolated.rs"]
mod isolated;
