use super::*;
use talos_types::*;

#[tokio::test]
async fn publication_conflicts_release_preparations_and_running_turns_allow_retries() {
    for updating in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let skill = root.path().join("catalog/skills/writer");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: writer\ndescription: Write.\n---\nWrite.\n",
        )
        .unwrap();
        let plugins = crate::manager::plugins::PluginManagerService::with_manager(
            talos_plugin::PluginManager::with_state_store(
                talos_config::PluginsRuntimeConfig {
                    sources: vec![],
                    roots: vec![],
                },
                talos_plugin::PluginStateStore::new(root.path().join("plugins")),
            ),
        );
        let source = plugins
            .add_source(PluginSourceAddRequest {
                node_id: None,
                source: MarketplaceSourceInput::LocalFolder {
                    path: root.path().join("catalog"),
                    sparse_paths: vec![],
                },
                refresh: true,
            })
            .unwrap();
        let install = PluginInstallRequest {
            node_id: None,
            target: PluginInstallTarget::Plugin {
                plugin_id: source.plugins[0].id.clone(),
                expected_source_commit: None,
            },
            enable: Some(false),
            conflict_policy: PluginInstallConflictPolicy::Reject,
        };
        let update = if updating {
            Some(PluginUpdateRequest {
                node_id: None,
                install_id: plugins.install(install.clone()).await.unwrap().install.id,
                expected_source_commit: None,
                conflict_policy: PluginUpdateConflictPolicy::RejectLocalChanges,
            })
        } else {
            None
        };
        let publication = plugins.try_begin_publication().unwrap();
        let config = configured_test_config();
        let environment_journal = Arc::new(
            talos_store::SqliteExecutionStore::open(&root.path().join("execution.sqlite"))
                .await
                .unwrap(),
        );
        let environment = Arc::new(
            crate::manager::Manager::new(
                Arc::new(std::sync::RwLock::new(config.clone())),
                Some(root.path().to_path_buf()),
            )
            .with_execution_history(environment_journal.clone())
            .with_worktrees(Arc::new(crate::workspace::WorktreeService::new(
                environment_journal.clone(),
                config.talos_paths().talos_home.clone(),
            )))
            .with_plugin_manager(plugins),
        );
        let (service, store, journal) = test_application_with_execution_storage(
            TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
            Arc::new(crate::test_support::NoopAgentCoordinator),
            config,
            Some(environment),
            Arc::new(
                SqliteStorage::new_with_max_connections(":memory:", 1)
                    .await
                    .unwrap(),
            ),
            None,
        )
        .await;
        let actor = Actor::regular("member-user");
        service
            .create_http_session(&actor, "blocked")
            .await
            .unwrap();
        let identity = AgentTurnRef::new("blocked", "running");
        let message = crate::turn::completed_agent_user_input(
            &identity.turn_id,
            "input",
            crate::test_support::test_user_input("running"),
            1,
        )
        .unwrap();
        let events = crate::test_support::canonical_user_admission(identity, message, 1, true);
        seed_execution_fixture(&service, &store, &journal, events.clone(), None).await;
        let record = service
            .sessions
            .load_record("blocked")
            .await
            .unwrap()
            .unwrap();
        let context = service
            .sessions
            .build_agent_context(&record, events[0].identity.clone())
            .await
            .unwrap();
        crate::test_runtime::seed_journal(
            &environment_journal,
            async { context },
            events,
            None,
            None,
        )
        .await;
        for _ in 0..4 {
            let result = match &update {
                Some(request) => service
                    .update_plugin(&actor, request.clone())
                    .await
                    .map(|_| ()),
                None => service
                    .install_plugin(&actor, install.clone())
                    .await
                    .map(|_| ()),
            };
            assert_eq!(
                result.unwrap_err().error_code(),
                talos_error::ErrorCode::Conflict
            );
        }
        drop(publication);
        match update {
            Some(request) => {
                service.update_plugin(&actor, request).await.unwrap();
            }
            None => {
                service.install_plugin(&actor, install).await.unwrap();
            }
        }
    }
}
