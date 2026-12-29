use super::*;
use talos_agent_provider_acp::AcpHost;
use talos_plugin::{PluginManager, PluginStateStore};

fn test_host(home: &Path, token: Option<&str>) -> AcpHost {
    let plugins = PluginManager::with_state_store(
        Default::default(),
        PluginStateStore::new(home.join("plugins")),
    );
    let host = AcpHost {
        gateway: Default::default(),
        skill_roots: Arc::new(move || plugins.skill_roots(&Default::default())),
        git_config: None,
    };
    host.gateway.attach(home, 32123, token);
    host
}

#[tokio::test]
async fn acp_skills_follow_the_current_input_across_shared_sessions() {
    for (script, token) in [("agent.py", None), ("agy.py", Some("fixture-system"))] {
        let fixture = Fixture::with_provider(|home, log, store| {
            configured_provider(home, log, store, script, &[], false, |params| {
                params.host = Some(test_host(home, token));
                params.session_artifacts = true;
                // Verify the actual child environment before starting the protocol fixture.
                let probe = r#"import os, runpy, sys
assert os.environ['TALOS_GATEWAY_URL'] == 'https://127.0.0.1:32123'
assert os.environ['TALOS_HOME'] == sys.argv[1]
assert os.environ.get('TALOS_SYSTEM_TOKEN', '') == sys.argv[2]
sys.argv = sys.argv[3:]
runpy.run_path(sys.argv[0], run_name='__main__')
"#;
                params.args.splice(
                    ..0,
                    [
                        "-c".into(),
                        probe.into(),
                        home.to_string_lossy().into_owned(),
                        token.unwrap_or_default().into(),
                    ],
                );
            })
        })
        .await;
        let roots = (test_host(fixture._home.path(), token).skill_roots)().unwrap();
        let selected = talos_skills::system_skill_selector(&roots, "artifacts").unwrap();
        let mut params = fixture.params("session-a", "first-report", "Deliver with $artifacts");
        params
            .input
            .blocks
            .push(block(AgentUserContent::SkillSelection {
                name: "artifacts".to_string(),
                path: selected
                    .path
                    .unwrap()
                    .parent()
                    .unwrap()
                    .join("../artifacts/SKILL.md")
                    .to_string_lossy()
                    .into_owned(),
            }));
        let (_, settlement) = invoke(fixture.harness.as_ref(), params).await;
        finished(settlement);
        fixture
            .run_ok("session-a", "ordinary", "Edit a source file")
            .await;
        fixture
            .run_ok("session-b", "second-report", "Publish with $artifacts")
            .await;
        let calls = fixture.requests();
        let prompts = prompt_blocks(&calls);
        assert_eq!(prompts.len(), 3);
        let deliveries: Vec<_> = prompts
            .iter()
            .map(|blocks| {
                let prompt = serde_json::to_string(blocks).unwrap();
                prompt
                    .split("talos artifacts publish --session ")
                    .skip(1)
                    .map(|s| s.split_whitespace().next().unwrap().to_owned())
                    .collect::<Vec<_>>()
            })
            .collect();
        assert_eq!(deliveries, [vec!["session-a"], vec![], vec!["session-b"]]);
        if script == "agent.py" {
            let turn = fixture.params("session-b", "active", "steer-hold");
            let identity = turn.context.identity();
            let mut execution = fixture.harness.start(turn).await.unwrap();
            execution.admission.permit.consume().await.unwrap();
            wait_block_started(&mut execution.events, "steering input ready").await;
            let mut input = input_params(&identity, "steer-report");
            input.input.blocks = vec![block(AgentUserContent::Text {
                text: "Deliver with $artifacts".into(),
            })];
            fixture
                .harness
                .submit_input(input)
                .await
                .unwrap()
                .permit
                .consume()
                .await
                .unwrap();
            while execution.events.recv().await.is_some() {}
            finished(execution.settlement.recv().await.unwrap());
            let calls = fixture.requests();
            let prompts = prompt_blocks(&calls);
            assert_eq!(prompts.len(), 5);
            assert_eq!(
                serde_json::to_string(prompts[4])
                    .unwrap()
                    .matches("talos artifacts publish --session session-b ")
                    .count(),
                1
            );
        }
        fixture.shutdown().await;
    }
}

#[tokio::test]
async fn private_agent_processes_do_not_receive_delivery_credentials_or_instructions() {
    use talos_types::SessionKind;
    let fixture = Fixture::with_provider(|home, log, store| {
        configured_provider(home, log, store, "agent.py", &[], false, |params| {
            params.host = Some(test_host(home, Some("fixture-system")));
            params.session_artifacts = true;
            params
                .env
                .insert("TALOS_SYSTEM_TOKEN".into(), "override".into());
            let probe = r#"import os, runpy, sys
assert not os.environ.get('TALOS_GATEWAY_URL')
assert not os.environ.get('TALOS_SYSTEM_TOKEN')
sys.argv = sys.argv[1:]
runpy.run_path(sys.argv[0], run_name='__main__')
"#;
            params.args.splice(..0, ["-c".into(), probe.into()]);
        })
    })
    .await;
    register_agent_roots(
        &fixture._home.path().join("execution.sqlite"),
        "user-1",
        TEST_AGENT_ID,
        "primary",
        Some("work"),
    )
    .await;
    for kind in [SessionKind::Primary, SessionKind::Work] {
        let mut params = fixture.params(kind.as_str(), kind.as_str(), "Deliver with $artifacts");
        params.context.session.session_kind = kind;
        finished(invoke(fixture.harness.as_ref(), params).await.1);
    }
    let calls = fixture.requests();
    let prompts = prompt_blocks(&calls);
    assert_eq!(prompts.len(), 2);
    for blocks in prompts {
        let text = serde_json::to_string(blocks).unwrap();
        assert!(text.contains("Deliver with $artifacts"));
        assert!(!text.contains("talos artifacts publish"));
        assert!(!text.contains("talos artifacts list"));
    }
}

#[tokio::test]
async fn swarm_skill_injected_once_only_in_selected_acp_turn() {
    let fixture = Fixture::with_provider(|home, log, store| {
        configured_provider(home, log, store, "agent.py", &[], false, |params| {
            params.host = Some(test_host(home, None));
        })
    })
    .await;
    let roots = (test_host(fixture._home.path(), None).skill_roots)().unwrap();
    let selected = talos_skills::system_skill_selector(&roots, "swarm").unwrap();
    fixture
        .run_ok("source", "ordinary", "Review documentation")
        .await;
    let mut params = fixture.params("member", "assignment", "Report evidence");
    params
        .input
        .blocks
        .push(block(AgentUserContent::SkillSelection {
            name: "swarm".to_string(),
            path: selected.path.unwrap().to_string_lossy().into_owned(),
        }));
    let (_, settlement) = invoke(fixture.harness.as_ref(), params).await;
    finished(settlement);
    fixture.run_ok("source", "other", "Review files").await;
    let calls = fixture.requests();
    let deliveries: Vec<_> = prompt_blocks(&calls)
        .iter()
        .map(|blocks| {
            serde_json::to_string(blocks)
                .unwrap()
                .matches("For a host-published assignment")
                .count()
        })
        .collect();
    assert_eq!(deliveries, [0, 1, 0]);
    fixture.shutdown().await;
}

#[tokio::test]
async fn acp_git_skill_projects_live_preferences_only_in_git_directories() {
    let git_cfg = Arc::new(std::sync::RwLock::new(talos_config::GitConfig {
        branch_prefix: "team/".into(),
        pr_merge_method: talos_config::GitPrMergeMethod::Squash,
        always_force_push: true,
        create_draft_prs: false,
        commit_instructions: "Follow team commit style.".into(),
        pr_instructions: "Add screenshots.".into(),
    }));
    let git_cfg_reader = git_cfg.clone();
    let fixture = Fixture::with_provider(move |home, log, store| {
        let reader = git_cfg_reader.clone();
        configured_provider(home, log, store, "agent.py", &[], false, move |params| {
            let mut host = test_host(home, None);
            host.git_config = Some(Arc::new(move || Ok(reader.read().unwrap().clone())));
            params.host = Some(host);
        })
    })
    .await;

    let git_dir = fixture._home.path().join("repo");
    let plain_dir = fixture._home.path().join("plain");
    std::fs::create_dir_all(git_dir.join(".git")).unwrap();
    std::fs::create_dir_all(&plain_dir).unwrap();

    // Non-Git directory: omitted even when $git is mentioned
    let mut non_git_turn = fixture.params("s-plain", "t-1", "Check files with $git");
    non_git_turn.context.working_directory = Some(plain_dir);
    finished(invoke(fixture.harness.as_ref(), non_git_turn).await.1);

    // Ordinary Git turn without $git mention or SkillSelection: NOT auto-injected
    let mut ordinary_git_turn = fixture.params("s-git", "t-2", "Commit changes");
    ordinary_git_turn.context.working_directory = Some(git_dir.clone());
    finished(invoke(fixture.harness.as_ref(), ordinary_git_turn).await.1);

    // Git directory with explicit $git mention: injected with initial config
    let mut git_turn_1 = fixture.params("s-git", "t-3", "Commit changes using $git");
    git_turn_1.context.working_directory = Some(git_dir.clone());
    finished(invoke(fixture.harness.as_ref(), git_turn_1).await.1);

    // Update config on warm ACP adapter and run another Turn with $git mention
    {
        let mut guard = git_cfg.write().unwrap();
        guard.branch_prefix = "hotfix/".into();
        guard.commit_instructions = "Updated commit rule.".into();
    }
    let mut git_turn_2 = fixture.params("s-git", "t-4", "Commit again with $git");
    git_turn_2.context.working_directory = Some(git_dir);
    finished(invoke(fixture.harness.as_ref(), git_turn_2).await.1);

    let calls = fixture.requests();
    let prompts = prompt_blocks(&calls);
    assert_eq!(prompts.len(), 4);
    let plain_prompt = serde_json::to_string(prompts[0]).unwrap();
    let ordinary_git_prompt = serde_json::to_string(prompts[1]).unwrap();
    let git_prompt_1 = serde_json::to_string(prompts[2]).unwrap();
    let git_prompt_2 = serde_json::to_string(prompts[3]).unwrap();

    assert!(!plain_prompt.contains("Follow team commit style."));
    assert!(!ordinary_git_prompt.contains("Follow team commit style."));
    assert!(git_prompt_1.contains("Follow team commit style."));
    assert!(git_prompt_1.contains("`team/`"));
    assert!(git_prompt_1.contains("--force-with-lease"));
    assert!(git_prompt_2.contains("Updated commit rule."));
    assert!(git_prompt_2.contains("`hotfix/`"));
    fixture.shutdown().await;
}
