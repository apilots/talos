#![cfg(unix)]

use super::*;
use std::os::unix::fs::PermissionsExt;

fn executable(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn environment(bin: &Path) -> BTreeMap<String, String> {
    BTreeMap::from([("PATH".into(), bin.display().to_string())])
}

#[tokio::test]
async fn requires_original_cli_even_with_existing_adapter() {
    for adapter in [CODEX, CLAUDE, PI] {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let env = environment(home);
        executable(&home.join("npm"), "exit 1");
        executable(&home.join("node"), ":");
        executable(&home.join(adapter.command), ":");
        assert_eq!(adapter.discover(home, &env), Some(Reason::MissingCli));
        adapter.install(home, &env["PATH"]).await;
        executable(&home.join(adapter.cli), ":");
        assert_eq!(adapter.discover(home, &env), None);
        adapter.install(home, &env["PATH"]).await;
        assert!(!home.join("tool-bin").exists());
    }
}

#[tokio::test]
async fn publishes_once_and_prepared_launch_sees_install_without_restart() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let env = environment(home);
    let mut launch = env.clone();
    CODEX.extend_path(home, &mut launch);
    executable(&home.join("codex"), ":");
    assert_eq!(CODEX.discover(home, &env), Some(Reason::MissingNode));
    executable(&home.join("node"), ":");
    assert_eq!(CODEX.discover(home, &env), Some(Reason::MissingNpm));
    executable(
        &home.join("npm"),
        r#"
case " $* " in
  *" --ignore-scripts "*" @agentclientprotocol/codex-acp@2.14.1 "*) ;;
  *) exit 2 ;;
esac
echo called >> "$PATH/calls"
/bin/mkdir -p node_modules/.bin
/bin/cp "$PATH/node" node_modules/.bin/codex-acp
"#,
    );
    assert_eq!(CODEX.discover(home, &env), Some(Reason::MissingAdapter));
    let command = Path::new(CODEX.command);
    assert!(find_executable_in_env(command, &launch).is_none());
    tokio::join!(
        CODEX.install(home, &env["PATH"]),
        CODEX.install(home, &env["PATH"])
    );
    assert_eq!(CODEX.discover(home, &env), None);
    assert!(find_executable_in_env(command, &launch)
        .unwrap()
        .starts_with(CODEX.directory(home)));
    CODEX.install(home, &env["PATH"]).await;
    assert_eq!(
        std::fs::read_to_string(home.join("calls")).unwrap(),
        "called\n"
    );
    executable(&home.join(command), ":");
    assert_eq!(
        find_executable_in_env(command, &launch),
        Some(home.join(command))
    );
    std::fs::remove_file(home.join("codex")).unwrap();
    assert_eq!(CODEX.discover(home, &env), Some(Reason::MissingCli));
}

#[tokio::test]
async fn never_publishes_failed_or_incomplete_installs() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let env = environment(home);
    executable(&home.join("pi"), ":");
    executable(&home.join("node"), ":");
    for body in ["exit 1", "exit 0"] {
        executable(&home.join("npm"), body);
        PI.install(home, &env["PATH"]).await;
        assert!(!PI.directory(home).exists());
        assert_eq!(PI.discover(home, &env), Some(Reason::MissingAdapter));
    }
}

#[test]
fn logs_only_npm_error_codes() {
    use super::installer::npm_error_code;
    assert_eq!(
        npm_error_code(b"npm warn notice\nnpm error code EAI_AGAIN\nnpm error https://private"),
        "EAI_AGAIN"
    );
    assert_eq!(npm_error_code(b"npm ERR! code E404"), "E404");
    assert_eq!(
        npm_error_code(b"npm error code E403 https://private"),
        "unknown"
    );
    assert_eq!(npm_error_code(b"npm error https://private"), "unknown");
}

#[test]
fn missing_or_empty_worker_path_never_searches_the_current_directory() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let mut env = BTreeMap::new();
    assert_eq!(CODEX.discover(home, &env), Some(Reason::MissingCli));
    env.insert("PATH".into(), String::new());
    assert_eq!(CODEX.discover(home, &env), Some(Reason::MissingCli));
    CODEX.extend_path(home, &mut env);
    assert_eq!(
        std::env::split_paths(&env["PATH"]).collect::<Vec<_>>(),
        [CODEX.directory(home).join("node_modules/.bin")]
    );
}
