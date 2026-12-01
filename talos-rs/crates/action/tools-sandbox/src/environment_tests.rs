use super::*;

#[test]
fn inherited_tool_environment_excludes_sensitive_values() {
    let environment = filter_inherited_tool_environment([
        ("PATH", "/usr/bin"),
        ("LANG", "en_US.UTF-8"),
        ("TALOS_LLM_ANTHROPIC_API_KEY", "secret-api-key"),
        ("TALOS_CLOUD_API_TOKEN", "secret-token"),
        ("CLIENT_SECRET", "secret-client-value"),
        ("DATABASE_PASSWORD", "private"),
        ("AWS_ACCESS_KEY_ID", "private"),
        ("GOOGLE_APPLICATION_CREDENTIALS", "private"),
        ("TOKENIZERS_PARALLELISM", "false"),
    ]);

    assert_eq!(
        environment,
        BTreeMap::from([
            ("LANG".to_string(), "en_US.UTF-8".to_string()),
            ("PATH".to_string(), "/usr/bin".to_string()),
            ("TOKENIZERS_PARALLELISM".to_string(), "false".to_string()),
        ])
    );
}

#[test]
fn sandbox_environment_preserves_toolchains_and_rejects_startup_injection() {
    for name in [
        "JAVA_HOME",
        "GOPROXY",
        "NVM_DIR",
        "PYENV_ROOT",
        "CARGO_HOME",
        "LC_ALL",
    ] {
        assert!(allowed_sandbox_environment(name), "{name}");
    }
    for name in [
        "CLIENT_SECRET",
        "API_KEY",
        "github_token",
        "LD_PRELOAD",
        "LD_LIBRARY_PATH",
        "DYLD_INSERT_LIBRARIES",
        "_RLD_LIST",
        "BASH_ENV",
        "ENV",
        "SHELLOPTS",
        "BASHOPTS",
        "BASH_FUNC_command%%",
        "ZDOTDIR",
        "GCONV_PATH",
        "GLIBC_TUNABLES",
    ] {
        assert!(!allowed_sandbox_environment(name), "{name}");
    }
}
