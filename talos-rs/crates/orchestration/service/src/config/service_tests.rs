use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use talos_config::{ConfigStore, InMemoryLlmConfigStore};
use talos_types::{
    ConfigGetRequest, ConfigPath, ConfigReloadRequest, ConfigResponse, ConfigUpdateRequest,
    ConfigValue,
};

use super::{ConfigReloadPlan, ConfigReloadTrigger, ConfigService};

fn new_service(store: Arc<dyn talos_config::ConfigStore>) -> ConfigService {
    ConfigService::new(
        store,
        Arc::new(tokio::sync::RwLock::new(())),
        Arc::new(|_| Ok(ConfigReloadPlan::new(|| {}))),
    )
}

fn new_service_with_reload_hook(
    store: Arc<dyn talos_config::ConfigStore>,
    reload_hook: super::ConfigReloadHook,
) -> ConfigService {
    ConfigService::new(store, Arc::new(tokio::sync::RwLock::new(())), reload_hook)
}

fn test_service() -> ConfigService {
    let mut llm = talos_config::LlmConfig {
        model: "qwen-plus".to_string(),
        ..Default::default()
    };
    llm.anthropic.models = vec![talos_config::ProviderModelConfig {
        name: "Qwen Plus".to_string(),
        context_window: 32_768,
        ..talos_config::ProviderModelConfig::new("qwen-plus")
    }];
    new_service(Arc::new(InMemoryLlmConfigStore::new(llm)))
}

#[tokio::test]
async fn reload_config_invokes_explicit_runtime_reload() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_hook = calls.clone();
    let service = new_service_with_reload_hook(
        Arc::new(InMemoryLlmConfigStore::new(
            talos_config::LlmConfig::default(),
        )),
        Arc::new(move |trigger| {
            assert!(matches!(trigger, ConfigReloadTrigger::Explicit));
            calls_for_hook.fetch_add(1, Ordering::SeqCst);
            Ok(ConfigReloadPlan::new(|| {}))
        }),
    );

    let response = service
        .reload_config(ConfigReloadRequest { node_id: None })
        .await
        .unwrap();

    assert!(response.success);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn get_config_reads_web_search_variant() {
    let service = test_service();

    let response = service
        .get_config(ConfigGetRequest {
            node_id: None,
            path: ConfigPath::WebSearch,
        })
        .expect("web search config should load");

    assert!(matches!(response, ConfigResponse::WebSearch { .. }));
}

#[tokio::test]
async fn send_policy_is_local_and_does_not_reload_or_interrupt_a_turn() {
    use talos_config::SessionMessageSendPolicy::{Queue, Steer};

    let gate = Arc::new(tokio::sync::RwLock::new(()));
    let _turn = gate.clone().read_owned().await;
    let store = Arc::new(InMemoryLlmConfigStore::new(Default::default()));
    let service = ConfigService::new(
        store.clone(),
        gate,
        Arc::new(|_| panic!("send policy must not reload the execution runtime")),
    );
    let other = test_service();
    let read = |config_service: &ConfigService| {
        config_service
            .get_config(ConfigGetRequest {
                node_id: None,
                path: ConfigPath::SessionMessageSendPolicy,
            })
            .unwrap()
    };
    for policy in [Steer, Queue] {
        let response = service
            .update_config(ConfigUpdateRequest {
                node_id: None,
                value: ConfigValue::SessionMessageSendPolicy(policy),
            })
            .await
            .unwrap();
        assert_eq!(
            response,
            ConfigResponse::SessionMessageSendPolicy { policy }
        );
        assert_eq!(store.load_session_message_send_policy().unwrap(), policy);
        assert_eq!(read(&service), response);
        assert_eq!(
            read(&other),
            ConfigResponse::SessionMessageSendPolicy { policy: Queue }
        );
    }
}

#[tokio::test]
async fn browser_git_worktree_updates_do_not_reload_or_block_active_turns() {
    use talos_config::{
        BrowserLinkOpenDestination, BrowserPreferencesConfig, GitConfig, GitPrMergeMethod,
        WorktreeConfig,
    };

    let gate = Arc::new(tokio::sync::RwLock::new(()));
    let _turn = gate.clone().read_owned().await;
    let store = Arc::new(InMemoryLlmConfigStore::new(Default::default()));
    let service = ConfigService::new(
        store,
        gate,
        Arc::new(|_| panic!("browser/git/worktree updates must not reload execution runtime")),
    );

    let browser = BrowserPreferencesConfig {
        link_open_destination: BrowserLinkOpenDestination::SystemBrowser,
        local_url_open_destination: BrowserLinkOpenDestination::InApp,
        show_full_url: true,
    };
    let saved_browser = service
        .update_config(ConfigUpdateRequest {
            node_id: None,
            value: ConfigValue::Browser(browser.clone()),
        })
        .await
        .unwrap();
    assert_eq!(saved_browser, ConfigResponse::Browser { config: browser });

    let git = GitConfig {
        branch_prefix: "feat/".into(),
        pr_merge_method: GitPrMergeMethod::Merge,
        always_force_push: true,
        create_draft_prs: true,
        commit_instructions: "Short imperative subject.".into(),
        pr_instructions: "Link issue.".into(),
    };
    let saved_git = service
        .update_config(ConfigUpdateRequest {
            node_id: None,
            value: ConfigValue::Git(git.clone()),
        })
        .await
        .unwrap();
    assert_eq!(saved_git, ConfigResponse::Git { config: git });

    let invalid_git = service
        .update_config(ConfigUpdateRequest {
            node_id: None,
            value: ConfigValue::Git(GitConfig {
                branch_prefix: "-invalid/".into(),
                ..Default::default()
            }),
        })
        .await;
    assert!(invalid_git.is_err());

    let worktree = WorktreeConfig {
        root: Some(
            std::env::temp_dir()
                .join("talos-wt-test")
                .to_string_lossy()
                .into_owned(),
        ),
        fetch_before_create: true,
        ask_before_delete: false,
    };
    let saved_wt = service
        .update_config(ConfigUpdateRequest {
            node_id: None,
            value: ConfigValue::Worktree(worktree.clone()),
        })
        .await
        .unwrap();
    assert_eq!(saved_wt, ConfigResponse::Worktree { config: worktree });

    let invalid_wt = service
        .update_config(ConfigUpdateRequest {
            node_id: None,
            value: ConfigValue::Worktree(WorktreeConfig {
                root: Some("relative/dir".into()),
                ..Default::default()
            }),
        })
        .await;
    assert!(invalid_wt.is_err());
}

#[tokio::test]
async fn update_config_saves_web_search_and_invokes_reload_hook() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_hook = calls.clone();
    let service = new_service_with_reload_hook(
        Arc::new(InMemoryLlmConfigStore::new(
            talos_config::LlmConfig::default(),
        )),
        Arc::new(move |_| {
            calls_for_hook.fetch_add(1, Ordering::SeqCst);
            Ok(ConfigReloadPlan::new(|| {}))
        }),
    );
    let web_search = talos_config::WebSearchToolConfig {
        provider: talos_config::WebSearchProviderConfig::Tavily,
        ..Default::default()
    };

    let response = service
        .update_config(ConfigUpdateRequest {
            node_id: None,
            value: ConfigValue::WebSearch(Box::new(web_search)),
        })
        .await
        .expect("web search config should save");

    match response {
        ConfigResponse::WebSearch { config } => {
            assert_eq!(
                config.provider,
                talos_config::WebSearchProviderConfig::Tavily
            );
        }
        other => panic!("unexpected response: {other:?}"),
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn update_config_rejects_active_execution_before_persistence_or_reload() {
    let gate = Arc::new(tokio::sync::RwLock::new(()));
    let _execution = gate.clone().read_owned().await;
    let config_store = Arc::new(InMemoryLlmConfigStore::new(
        talos_config::LlmConfig::default(),
    ));
    let before = config_store.load_web_search_read().unwrap();
    let prepared = Arc::new(AtomicUsize::new(0));
    let prepared_for_hook = prepared.clone();
    let service = ConfigService::new(
        config_store.clone(),
        gate,
        Arc::new(move |_| {
            prepared_for_hook.fetch_add(1, Ordering::SeqCst);
            Ok(ConfigReloadPlan::new(|| {}))
        }),
    );
    let updated = talos_config::WebSearchToolConfig {
        provider: talos_config::WebSearchProviderConfig::Tavily,
        ..Default::default()
    };

    let error = service
        .update_config(ConfigUpdateRequest {
            node_id: None,
            value: ConfigValue::WebSearch(Box::new(updated)),
        })
        .await
        .unwrap_err();

    assert!(error.is_code(talos_error::ErrorCode::Conflict));
    assert_eq!(config_store.load_web_search_read().unwrap(), before);
    assert_eq!(prepared.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn update_config_rejects_invalid_web_search_base_urls() {
    let service = test_service();
    for (provider, base_url) in [
        ("brave", "ftp://brave.example/search"),
        ("firecrawl", "not a url"),
        ("firecrawl", "http:/foo"),
        ("firecrawl", "http:///foo"),
    ] {
        let mut web_search = talos_config::WebSearchToolConfig::default();
        let target = match provider {
            "brave" => &mut web_search.brave,
            "firecrawl" => &mut web_search.firecrawl,
            _ => unreachable!(),
        };
        target.base_url = Some(base_url.to_owned());
        let error = service
            .update_config(ConfigUpdateRequest {
                node_id: None,
                value: ConfigValue::WebSearch(Box::new(web_search)),
            })
            .await
            .expect_err(base_url);
        assert!(
            error.is_code(talos_error::ErrorCode::InvalidRequest),
            "{provider}: {base_url}"
        );
    }
}

#[tokio::test]
async fn update_config_rejects_zero_web_search_timeout() {
    let service = test_service();
    let web_search = talos_config::WebSearchToolConfig {
        tavily: talos_config::WebSearchProviderRuntimeConfig {
            timeout_ms: 0,
            ..Default::default()
        },
        ..Default::default()
    };

    let error = service
        .update_config(ConfigUpdateRequest {
            node_id: None,
            value: ConfigValue::WebSearch(Box::new(web_search)),
        })
        .await
        .expect_err("zero timeout should be rejected");

    assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
}
