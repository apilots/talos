use super::*;

#[tokio::test]
async fn git_context_reads_nested_project_with_full_refs_and_skips_remote_head() {
    let root = tempfile::tempdir().unwrap();
    let repository = root.path().join("repository");
    let nested = repository.join("nested");
    tokio::fs::create_dir_all(&nested).await.unwrap();
    assert!(inspect(&nested).await.unwrap().checkout.is_none());
    super::super::placement::tests::repository(&repository).await;
    git(
        &repository,
        &["update-ref", "refs/remotes/origin/main", "HEAD"],
    )
    .await
    .unwrap();
    git(
        &repository,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    )
    .await
    .unwrap();
    let checkout = inspect(&nested).await.unwrap().checkout.unwrap();
    assert_eq!(checkout.current_branch.as_deref(), Some("refs/heads/main"));
    assert_eq!(
        checkout
            .branches
            .into_iter()
            .map(|reference| reference.full_ref)
            .collect::<Vec<_>>(),
        ["refs/heads/main", "refs/remotes/origin/main"]
    );
}
