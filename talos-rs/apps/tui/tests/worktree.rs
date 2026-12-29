use std::process::Command;
use talos_types::harness_gateway::HarnessGateway;

#[test]
fn only_explicit_worktree_stdio_acknowledges_arguments_without_gateway_access() {
    let home = tempfile::tempdir().unwrap();
    let executable = std::env::var_os("CARGO_BIN_EXE_talos").unwrap();
    let args = ["worktree", "status", "--session", "fixture"];
    let run = |marker: &str| {
        Command::new(&executable)
            .args(args)
            .env_clear()
            .env("TALOS_HOME", home.path())
            .env(HarnessGateway::WORKTREE_STDIO, marker)
            .current_dir(home.path())
            .output()
            .unwrap()
    };
    // With ACP masking, an absent Gateway must fail instead of returning argv.
    for marker in ["", "0"] {
        let output = run(marker);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
    let output = run("1");
    assert!(output.status.success());
    assert_eq!(
        serde_json::from_slice::<Vec<String>>(&output.stdout).unwrap(),
        args
    );
}
