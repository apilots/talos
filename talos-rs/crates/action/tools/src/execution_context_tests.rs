use super::*;

#[test]
fn runtime_readable_roots_cover_the_host_file_system() {
    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let workspace = root.join("workspace");
    std::fs::create_dir_all(&workspace).expect("runtime root should be created");
    let workspace = AbsolutePathBuf::new(
        workspace
            .canonicalize()
            .expect("workspace should canonicalize"),
    )
    .expect("workspace should be absolute");

    let roots = resolve_runtime_readable_roots(std::slice::from_ref(&workspace));
    let expected = AbsolutePathBuf::new(
        workspace
            .as_path()
            .ancestors()
            .last()
            .expect("workspace must have a file-system root")
            .to_path_buf(),
    )
    .expect("file-system root should be absolute");

    assert_eq!(roots, vec![expected]);
    std::fs::remove_dir_all(root).expect("sandbox fixtures should be removed");
}
