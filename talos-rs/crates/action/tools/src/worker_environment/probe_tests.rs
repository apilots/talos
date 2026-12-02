use super::*;

fn fixture_frame(payload: &[u8]) -> Vec<u8> {
    [
        b"startup\n".as_slice(),
        FRAME,
        payload,
        END_FRAME,
        b"logout\n",
    ]
    .concat()
}

#[test]
fn parser_accepts_noise_and_filters_credentials_and_process_state() {
    let frame = fixture_frame(b"PATH=/one:/two\0JAVA_HOME=/java\0MULTILINE=first\nsecond=value\0API_KEY=private\0PWD=/\0SHLVL=2\0");
    assert_eq!(
        parse_environment(&frame),
        Ok(BTreeMap::from([
            ("PATH".into(), "/one:/two".into()),
            ("JAVA_HOME".into(), "/java".into()),
            ("MULTILINE".into(), "first\nsecond=value".into()),
        ]))
    );
}

#[test]
fn parser_rejects_missing_duplicate_and_incomplete_frames() {
    let mut duplicate = fixture_frame(b"PATH=/one\0");
    duplicate.extend(fixture_frame(b"PATH=/two\0"));
    for malformed in [
        b"PATH=/one".to_vec(),
        [FRAME, b"PATH=/one\0"].concat(),
        fixture_frame(b"PATH=:relative\0"),
        fixture_frame(b"PATH=/one"),
        fixture_frame(b"PATH=/one\0PATH=/two\0"),
        fixture_frame(b"PATH=/one\0broken\0"),
        duplicate,
    ] {
        assert_eq!(
            parse_environment(&malformed),
            Err(Unavailable::InvalidEnvironment)
        );
    }
}

#[test]
fn selects_only_supported_account_shells() {
    assert_eq!(
        shell_probe(Path::new("/bin/zsh")),
        Some(("-ilc", ZSH_CAPTURE))
    );
    assert_eq!(shell_probe(Path::new("/bin/bash")), Some(("-lc", CAPTURE)));
    assert_eq!(shell_probe(Path::new("/bin/sh")), Some(("-lc", CAPTURE)));
    assert_eq!(shell_probe(Path::new("/usr/sbin/nologin")), None);
}

fn shell(script: &str) -> Command {
    let mut command = Command::new("/bin/sh");
    command.env_clear().current_dir("/").args(["-c", script]);
    command
}

#[tokio::test]
async fn fixed_capture_works_without_an_executable_printf_on_path() {
    let mut command = shell(CAPTURE);
    command.env("PATH", "/fixture");
    assert_eq!(
        capture(command, TIMEOUT).await,
        Ok(BTreeMap::from([("PATH".into(), "/fixture".into())]))
    );
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn zsh_login_probe_reads_disposable_profile_under_sparse_path() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join(".zprofile"),
        "export PATH='/discovered-fixture:/inherited-fixture'\n",
    )
    .unwrap();
    std::fs::write(
        home.path().join(".zshrc"),
        "export JAVA_HOME='/fixture/java'\nexport CLIENT_SECRET='private'\n",
    )
    .unwrap();
    let mut command = Command::new("/bin/zsh");
    command
        .env_clear()
        .current_dir("/")
        .env("HOME", home.path())
        .env("ZDOTDIR", home.path())
        .env("TERM", "dumb")
        .env("PATH", "/inherited-fixture")
        .args(["-ilc", ZSH_CAPTURE]);
    let variables = capture(command, TIMEOUT).await.unwrap();
    assert_eq!(
        variables.get("PATH").map(String::as_str),
        Some("/discovered-fixture:/inherited-fixture")
    );
    assert_eq!(
        variables.get("JAVA_HOME").map(String::as_str),
        Some("/fixture/java")
    );
    assert!(!variables.contains_key("CLIENT_SECRET"));
}

#[tokio::test]
async fn bounds_noisy_and_unsuccessful_probes() {
    assert_eq!(
        capture(
            shell("while :; do printf 'noise-noise-noise'; done"),
            TIMEOUT
        )
        .await,
        Err(Unavailable::OutputLimit)
    );
    assert_eq!(
        capture(shell("exit 1"), TIMEOUT).await,
        Err(Unavailable::ShellExit)
    );
}

#[tokio::test]
async fn times_out_and_stops_descendants_that_inherit_the_capture_pipe() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("descendant-survived");
    #[cfg(target_os = "macos")]
    let (binary, flags) = ("/bin/zsh", &["-f", "-ilc"][..]);
    #[cfg(target_os = "linux")]
    let (binary, flags) = ("/bin/bash", &["--noprofile", "--norc", "-lc"][..]);
    let mut command = Command::new(binary);
    command.env_clear().current_dir("/").args(flags).arg(
        "if ( : </dev/tty ) 2>/dev/null; then exit 21; fi; (/bin/sleep 0.7; printf survived > \"$MARKER\") & wait",
    );
    command.env("MARKER", &marker);
    assert_eq!(
        capture(command, Duration::from_millis(150)).await,
        Err(Unavailable::Timeout)
    );
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!marker.exists());
}

#[tokio::test]
async fn bash_probe_preserves_login_profile_initialization_order() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join(".bashrc"),
        "export RC_COUNT=$(( ${RC_COUNT:-0} + 1 ))\nexport JAVA_HOME=/rc/java\n",
    )
    .unwrap();
    std::fs::write(
        home.path().join(".bash_profile"),
        ". \"$HOME/.bashrc\"\nexport JAVA_HOME=/profile/java\n",
    )
    .unwrap();
    let (mode, script) = shell_probe(Path::new("/bin/bash")).unwrap();
    // Load the fixture profile without depending on the host's system profiles.
    let script = format!(". \"$HOME/.bash_profile\"\n{script}");
    let mut command = Command::new("/bin/bash");
    command
        .env_clear()
        .env("HOME", home.path())
        .env("PATH", "/usr/bin:/bin")
        .args(["--noprofile", mode, &script]);
    let variables = capture(command, TIMEOUT).await.unwrap();
    assert_eq!(
        (
            variables.get("JAVA_HOME").map(String::as_str),
            variables.get("RC_COUNT").map(String::as_str)
        ),
        (Some("/profile/java"), Some("1")),
    );
}

#[test]
fn non_utf8_exports_and_path_entries_do_not_discard_usable_paths() {
    assert_eq!(
        parse_environment(&fixture_frame(
            b"PATH=/one:/invalid-\xff:/two\0INVALID=\xff\0JAVA_HOME=/java\0"
        )),
        Ok(BTreeMap::from([
            ("PATH".into(), "/one:/two".into()),
            ("JAVA_HOME".into(), "/java".into()),
        ]))
    );
}

#[tokio::test]
async fn synthetic_probe_term_does_not_replace_the_tool_terminal() {
    let mut command = shell(CAPTURE);
    command.env("PATH", "/usr/bin:/bin").env("TERM", "dumb");
    let variables = capture(command, TIMEOUT).await.unwrap();
    let worker = WorkerToolEnvironment::from_discovery(&[], variables, None);
    let mut environment = BTreeMap::from([("TERM".into(), "xterm-256color".into())]);
    worker
        .search_path(&[])
        .apply_environment(&mut environment)
        .unwrap();
    assert_eq!(
        environment.get("TERM").map(String::as_str),
        Some("xterm-256color")
    );
}

#[tokio::test]
async fn failed_capture_does_not_publish_a_partial_environment() {
    let script = CAPTURE.replace("/usr/bin/env -0", "{ printf 'PATH=/fixture\\0'; false; }");
    assert_eq!(
        capture(shell(&script), TIMEOUT).await,
        Err(Unavailable::ShellExit)
    );
}
