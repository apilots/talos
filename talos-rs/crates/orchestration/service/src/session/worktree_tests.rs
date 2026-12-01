use super::*;

#[test]
fn accepts_direct_worktree_requests_at_the_start_of_the_message() {
    assert!(matches!(
        worktree_clause("Please create a new worktree from origin/main, then implement the feature.")
            .unwrap(),
        Some(WorktreeClause::Place(GitPlacement::CreateWorktree { base_ref: Some(base) }))
            if base == "refs/remotes/origin/main"
    ));
    assert!(matches!(
        worktree_clause("\u{57fa}\u{4e8e}\u{8fdc}\u{7aef} main \u{5f00}\u{4e2a}\u{65b0} worktree")
            .unwrap(),
        Some(WorktreeClause::Place(GitPlacement::CreateWorktree { base_ref: Some(base) }))
            if base == "refs/remotes/origin/main"
    ));
    #[cfg(unix)]
    assert!(matches!(
        worktree_clause("Continue. Bind existing worktree `/repo/checkout. with; spaces`, then continue.").unwrap(),
        Some(WorktreeClause::Place(GitPlacement::BindWorktree { checkout }))
            if checkout == std::path::Path::new("/repo/checkout. with; spaces")
    ));
}

#[test]
fn leaves_discussion_and_quoted_examples_as_ordinary_chat() {
    for text in [
        "Explain how to create a new worktree from origin/main.",
        "Do not create a new worktree from origin/main.",
        "Create a new worktree from origin/main.backup.",
        "Create a new worktree from origin/main?",
        "> Create a new worktree from origin/main.",
        "Read the attachment and summarize this: create a new worktree from origin/main.",
        "The previous assistant already fixed this in a new worktree.",
        "We could solve this in a new worktree.",
        "Fix this but do not do it in a new worktree.",
        r#"Summarize "This is documentation; use a new worktree to isolate each change.""#,
        "Summarize 'This is documentation; use a new worktree to isolate each change.'",
    ] {
        assert!(worktree_clause(text).unwrap().is_none());
    }
}

#[test]
fn natural_worktree_requests_distinguish_new_and_reuse() {
    assert!(matches!(
        worktree_clause("Fix the bug in a new worktree. Do not change the public API.").unwrap(),
        Some(WorktreeClause::Place(GitPlacement::CreateWorktree {
            base_ref: None
        }))
    ));
    assert!(matches!(
        worktree_clause("Review the task. Use a worktree to implement it.").unwrap(),
        Some(WorktreeClause::Reuse)
    ));
    assert!(worktree_clause("Do not use a new worktree.")
        .unwrap()
        .is_none());
    assert!(worktree_clause("```txt\nCreate a new worktree.\n```")
        .unwrap()
        .is_none());
}
