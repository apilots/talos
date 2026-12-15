use super::*;

#[test]
fn windows_lookup_respects_path_and_pathext_order_and_explicit_extensions() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let path = std::env::join_paths([first.path(), second.path()]).unwrap();
    let command = Path::new("codex-acp");
    let shim = first.path().join("codex-acp.CMD");
    let binary = second.path().join("codex-acp.EXE");
    let custom = first.path().join("codex-acp.TEST");
    std::fs::write(first.path().join(command), "").unwrap();
    std::fs::create_dir(first.path().join("codex-acp.BAT")).unwrap();
    assert_eq!(windows_executable(&path, command, None), None);
    for file in [&shim, &binary, &custom] {
        std::fs::write(file, "").unwrap();
    }
    assert_eq!(windows_executable(&path, command, None), Some(shim.clone()));
    assert_eq!(
        windows_executable(&path, command, Some(".EXE")),
        Some(binary)
    );
    assert_eq!(
        windows_executable(&path, command, Some(".TEST;.CMD")),
        Some(custom)
    );
    assert_eq!(
        windows_executable(&path, Path::new("codex-acp.CMD"), Some(".EXE")),
        Some(shim)
    );
}

#[cfg(unix)]
#[test]
fn adapter_detection_requires_an_executable_file() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().as_os_str();
    let command = Path::new("test-adapter");
    let file = directory.path().join(command);
    assert_eq!(executable(path, command), None);
    std::fs::write(&file, "").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(executable(path, command), None);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(executable(path, command), Some(file));
}
