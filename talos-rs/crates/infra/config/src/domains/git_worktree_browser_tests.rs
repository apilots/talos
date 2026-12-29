use crate::{
    BrowserLinkOpenDestination, BrowserPreferencesConfig, Config, ConfigStore, GitConfig,
    GitPrMergeMethod, WorktreeConfig, YamlConfigStore, MAX_GIT_INSTRUCTIONS_CHARS,
};

#[test]
fn browser_git_worktree_defaults_match_spec() {
    let config = Config::default();
    assert_eq!(
        config.browser.link_open_destination,
        BrowserLinkOpenDestination::InApp
    );
    assert_eq!(
        config.browser.local_url_open_destination,
        BrowserLinkOpenDestination::InApp
    );
    assert!(!config.browser.show_full_url);

    assert_eq!(config.git.branch_prefix, "talos/");
    assert_eq!(config.git.pr_merge_method, GitPrMergeMethod::Squash);
    assert!(!config.git.always_force_push);
    assert!(!config.git.create_draft_prs);
    assert!(config.git.commit_instructions.is_empty());
    assert!(config.git.pr_instructions.is_empty());

    assert_eq!(config.worktree.root, None);
    assert!(!config.worktree.fetch_before_create);
    assert!(config.worktree.ask_before_delete);
}

#[test]
fn git_config_validates_branch_prefix_and_instruction_lengths() {
    for valid in ["", "talos/", "feat/", "dev-team/", "user_1/task-"] {
        let cfg = GitConfig {
            branch_prefix: valid.into(),
            ..Default::default()
        };
        assert!(cfg.validate().is_ok(), "expected `{valid}` to be valid");
    }

    for invalid in [
        "-bad/",
        "/leading",
        "bad..seq/",
        "double//slash/",
        "has space/",
        "bad~ref/",
        "bad^ref/",
        "bad:ref/",
        "bad?ref/",
        "bad*ref/",
        "bad[ref/",
        "bad\\ref/",
        "bad@{ref}/",
        ".hidden/",
        "foo/.bar/",
        "foo.lock/",
        "trailing.",
        "ctrl\x07/",
    ] {
        let cfg = GitConfig {
            branch_prefix: invalid.into(),
            ..Default::default()
        };
        assert!(cfg.validate().is_err(), "expected `{invalid}` to fail");
    }

    let max_ok = GitConfig {
        commit_instructions: "a".repeat(MAX_GIT_INSTRUCTIONS_CHARS),
        pr_instructions: "b".repeat(MAX_GIT_INSTRUCTIONS_CHARS),
        ..Default::default()
    };
    assert!(max_ok.validate().is_ok());

    let too_long_commit = GitConfig {
        commit_instructions: "a".repeat(MAX_GIT_INSTRUCTIONS_CHARS + 1),
        ..Default::default()
    };
    assert!(too_long_commit.validate().is_err());

    let too_long_pr = GitConfig {
        pr_instructions: "b".repeat(MAX_GIT_INSTRUCTIONS_CHARS + 1),
        ..Default::default()
    };
    assert!(too_long_pr.validate().is_err());
}

#[test]
fn worktree_config_validates_absolute_root_and_rejects_traversal() {
    let default_cfg = WorktreeConfig::default();
    assert!(default_cfg.validate().is_ok());

    let blank_cfg = WorktreeConfig {
        root: Some("   ".into()),
        ..Default::default()
    };
    assert!(blank_cfg.validate().is_ok());
    assert_eq!(blank_cfg.normalized().root, None);

    let abs_root = std::env::temp_dir().join("talos-custom-worktrees");
    let valid_cfg = WorktreeConfig {
        root: Some(abs_root.to_string_lossy().into_owned()),
        fetch_before_create: true,
        ask_before_delete: false,
    };
    assert!(valid_cfg.validate().is_ok());
    assert_eq!(
        valid_cfg.effective_root(std::path::Path::new("/unused")),
        abs_root
    );

    let relative = WorktreeConfig {
        root: Some("relative/worktrees".into()),
        ..Default::default()
    };
    assert!(relative.validate().is_err());

    let fs_root = WorktreeConfig {
        root: Some("/".into()),
        ..Default::default()
    };
    assert!(fs_root.validate().is_err());

    let traversal = WorktreeConfig {
        root: Some(
            std::env::temp_dir()
                .join("a/../b")
                .to_string_lossy()
                .into_owned(),
        ),
        ..Default::default()
    };
    assert!(traversal.validate().is_err());
}

#[test]
fn yaml_config_store_persists_browser_git_worktree_without_clobbering_other_sections() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("talos.yaml");
    std::fs::write(
        &config_path,
        "agent:\n  name: talos\nllm:\n  provider: openai\n  openai:\n    api_key: ${TALOS_LLM_OPENAI_API_KEY}\n",
    )
    .unwrap();
    let store = YamlConfigStore::new(config_path.clone());

    assert_eq!(
        store.load_browser_preferences().unwrap(),
        BrowserPreferencesConfig::default()
    );
    assert_eq!(store.load_git_config().unwrap(), GitConfig::default());
    assert_eq!(
        store.load_worktree_config().unwrap(),
        WorktreeConfig::default()
    );

    let browser = BrowserPreferencesConfig {
        link_open_destination: BrowserLinkOpenDestination::SystemBrowser,
        local_url_open_destination: BrowserLinkOpenDestination::InApp,
        show_full_url: true,
    };
    let git = GitConfig {
        branch_prefix: "feat/".into(),
        pr_merge_method: GitPrMergeMethod::Rebase,
        always_force_push: true,
        create_draft_prs: true,
        commit_instructions: "Use Conventional Commits.".into(),
        pr_instructions: "Include verification commands.".into(),
    };
    let custom_root = temp.path().join("wt-root").to_string_lossy().into_owned();
    let worktree = WorktreeConfig {
        root: Some(custom_root),
        fetch_before_create: true,
        ask_before_delete: false,
    };

    assert_eq!(store.save_browser_preferences(&browser).unwrap(), browser);
    assert_eq!(store.save_git_config(&git).unwrap(), git);
    assert_eq!(store.save_worktree_config(&worktree).unwrap(), worktree);

    assert_eq!(store.load_browser_preferences().unwrap(), browser);
    assert_eq!(store.load_git_config().unwrap(), git);
    assert_eq!(store.load_worktree_config().unwrap(), worktree);

    let persisted = std::fs::read_to_string(&config_path).unwrap();
    assert!(persisted.contains("${TALOS_LLM_OPENAI_API_KEY}"));
    assert!(persisted.contains("name: talos"));
}
