use super::*;

#[test]
fn enabled_network_mounts_the_resolver_symlink_target_read_only() {
    let scratch = tempfile::tempdir().unwrap();
    let config = scratch.path().join("etc");
    let runtime = scratch.path().join("run");
    std::fs::create_dir(&config).unwrap();
    std::fs::create_dir(&runtime).unwrap();
    let target = runtime.join("generated-resolver.conf");
    std::fs::write(&target, "nameserver 127.0.0.1\n").unwrap();
    let link = config.join("resolv.conf");
    std::os::unix::fs::symlink("local-resolver.conf", &link).unwrap();
    std::os::unix::fs::symlink("../run/current.conf", config.join("local-resolver.conf")).unwrap();
    std::os::unix::fs::symlink(&target, runtime.join("current.conf")).unwrap();

    let mut args = Vec::new();
    mount_network_resolver(&mut args, NetworkIsolationSpec::Restricted, &link);
    assert!(args.is_empty());
    mount_network_resolver(&mut args, NetworkIsolationSpec::Enabled, &link);
    let source = target.canonicalize().unwrap().display().to_string();
    let destination = runtime.join("current.conf").display().to_string();
    assert_eq!(args, ["--ro-bind-try".to_string(), source, destination]);
}

#[test]
fn rejects_unknown_protocol_version() {
    let protocol_version = crate::protocol::PROTOCOL_VERSION;
    let request = LauncherRequest {
        protocol_version: protocol_version + 1,
        bubblewrap_executable: "/bin/true".into(),
        helper_executable: "/opt/talos/launcher".into(),
        command: crate::protocol::LauncherCommand {
            program: "/opt/talos/program".into(),
            args: Vec::new(),
            env: Default::default(),
            cwd: "/".into(),
            stdin: SandboxStdin::Closed,
        },
        file_system: crate::protocol::LauncherFileSystem {
            readable_roots: vec!["/".into()],
            writable_roots: Vec::new(),
            denied_roots: Vec::new(),
        },
        network: NetworkIsolationSpec::Restricted,
    };

    assert_eq!(
        request.validate(),
        Err(format!(
            "unsupported launcher protocol version: {}",
            protocol_version + 1
        ))
    );
}

#[test]
fn restricted_mount_plan_uses_declared_roots_without_host_root() {
    let request = LauncherRequest {
        protocol_version: crate::protocol::PROTOCOL_VERSION,
        bubblewrap_executable: "/bin/true".into(),
        helper_executable: "/opt/talos/launcher".into(),
        command: crate::protocol::LauncherCommand {
            program: "/opt/talos/program".into(),
            args: Vec::new(),
            env: Default::default(),
            cwd: "/workspace".into(),
            stdin: SandboxStdin::Closed,
        },
        file_system: crate::protocol::LauncherFileSystem {
            readable_roots: vec!["/workspace".into(), "/readonly".into()],
            writable_roots: vec!["/workspace".into()],
            denied_roots: vec!["/workspace/secret".into()],
        },
        network: NetworkIsolationSpec::Restricted,
    };

    let args = build_bubblewrap_options(&request).expect("mount plan should be built");

    assert!(!args
        .windows(3)
        .any(|window| window == ["--ro-bind", "/", "/"]));
    assert!(args
        .windows(3)
        .any(|window| window == ["--ro-bind", "/readonly", "/readonly"]));
    assert!(args
        .windows(3)
        .any(|window| { window == ["--ro-bind", "/opt/talos/launcher", "/opt/talos/launcher"] }));
    assert!(args
        .windows(3)
        .any(|window| { window == ["--ro-bind", "/opt/talos/program", "/opt/talos/program"] }));
    assert!(args
        .windows(3)
        .any(|window| window == ["--bind", "/workspace", "/workspace"]));
    assert!(args
        .windows(2)
        .any(|window| window == ["--tmpfs", "/workspace/secret"]));
}

#[test]
fn pseudo_filesystems_override_readable_host_root() {
    let request = LauncherRequest {
        protocol_version: crate::protocol::PROTOCOL_VERSION,
        bubblewrap_executable: "/bin/true".into(),
        helper_executable: "/opt/talos/launcher".into(),
        command: crate::protocol::LauncherCommand {
            program: "/opt/talos/program".into(),
            args: Vec::new(),
            env: Default::default(),
            cwd: "/workspace".into(),
            stdin: SandboxStdin::Closed,
        },
        file_system: crate::protocol::LauncherFileSystem {
            readable_roots: vec!["/".into()],
            writable_roots: vec!["/workspace".into()],
            denied_roots: vec!["/workspace/secret".into()],
        },
        network: NetworkIsolationSpec::Restricted,
    };

    let args = build_bubblewrap_options(&request).expect("mount plan should be built");
    let root_bind = args
        .windows(3)
        .position(|window| window == ["--ro-bind", "/", "/"])
        .expect("readable host root must be mounted");
    let dev_mount = args
        .windows(2)
        .position(|window| window == ["--dev", "/dev"])
        .expect("private dev must be mounted");
    let expected_proc: &[&str] = if Path::new("/.dockerenv").exists() {
        &["--tmpfs", "/proc", "--remount-ro", "/proc"]
    } else {
        &["--proc", "/proc"]
    };
    let proc_mount = args
        .windows(expected_proc.len())
        .position(|window| window == expected_proc)
        .expect("private proc must be mounted");
    let denied_mount = args
        .windows(2)
        .position(|window| window == ["--tmpfs", "/workspace/secret"])
        .expect("denied root must be masked");

    assert!(root_bind < dev_mount);
    assert!(root_bind < proc_mount);
    assert!(dev_mount < denied_mount);
    assert!(proc_mount < denied_mount);
}

#[test]
fn argument_file_rejects_embedded_nul_values() {
    assert_eq!(
        stage_bubblewrap_arguments(&["before\0after".into()]).unwrap_err(),
        "launcher argument contains a NUL byte"
    );
}
