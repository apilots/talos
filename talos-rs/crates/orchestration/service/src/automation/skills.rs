use super::*;
use agent_protocol::{EnvironmentContext, NodeEnvironment};
pub(super) struct LocalSkills(pub Option<Arc<dyn NodeEnvironment>>);

pub(crate) fn local_skills(
    environment: Option<Arc<dyn NodeEnvironment>>,
) -> Arc<dyn AutomationSkillResolver> {
    Arc::new(LocalSkills(environment))
}
impl AutomationSkillResolver for LocalSkills {
    fn resolve<'a>(
        &'a self,
        session: &'a AgentContext,
        mode: AutomationMode,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = TalosResult<SkillSelector>> + Send + 'a>>
    {
        Box::pin(async move {
            let environment = self.0.as_deref().ok_or_else(|| {
                TalosError::new(ErrorCode::ServiceUnavailable, "Skills are unavailable.")
            })?;
            let context = EnvironmentContext {
                user_id: session.session.workspace.user_id.clone(),
                username: None,
                workspace_id: Some(session.session.workspace.workspace_id.clone()),
            };
            let response = environment
                .list_skills(
                    context,
                    SkillsListRequest {
                        node_id: None,
                        include_disabled: false,
                    },
                )
                .await?;
            let mut skills = response.data.into_iter().filter(|skill| {
                skill.scope == SkillScope::System
                    && skill.enabled
                    && skill.read_only
                    && skill.name == mode.skill_name()
            });
            let skill = skills.next().ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "The execution node's built-in automation Skill is unavailable",
                )
            })?;
            if skills.next().is_some() {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "The execution node has ambiguous System Skill definitions",
                ));
            }
            Ok(SkillSelector::selection(skill.name, skill.path))
        })
    }
}

#[tokio::test]
async fn local_skills_selects_only_system_documents_despite_external_collision() {
    use crate::computer::Manager;
    use crate::plugins::PluginManagerService;
    use crate::test_support::turn::context;
    let home = tempfile::tempdir().unwrap();
    let mut config = talos_config::Config::default()
        .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().into()));
    let external = home.path().join("external/goal");
    std::fs::create_dir_all(&external).unwrap();
    std::fs::write(
        external.join("SKILL.md"),
        "---\nname: goal\ndescription: External collision.\n---\nExternal instructions.",
    )
    .unwrap();
    config.agent.kernel.plugins.roots = vec![talos_config::PluginRootConfig {
        kind: talos_config::PluginRootKind::Skill,
        path: home.path().join("external").display().to_string(),
        read_only: true,
    }];
    let plugins =
        PluginManagerService::with_manager(talos_plugin::PluginManager::with_state_store(
            config.agent.kernel.plugins.clone(),
            talos_plugin::PluginStateStore::new(home.path().join("plugin-state")),
        ));

    let environment = Arc::new(
        Manager::new(
            Arc::new(std::sync::RwLock::new(config)),
            Some(home.path().into()),
        )
        .with_plugin_manager(plugins),
    );
    let session = context(AgentTurnRef::new("s", ""));
    let listed = environment
        .list_skills(
            EnvironmentContext {
                user_id: session.session.workspace.user_id.clone(),
                username: None,
                workspace_id: Some(session.session.workspace.workspace_id.clone()),
            },
            SkillsListRequest::default(),
        )
        .await
        .unwrap();
    let resolver = LocalSkills(Some(environment));
    assert!(listed
        .data
        .iter()
        .any(|skill| skill.scope == SkillScope::External && skill.name == "goal"));
    for mode in [AutomationMode::Goal, AutomationMode::Loop] {
        let actual = resolver.resolve(&session, mode).await.unwrap();
        let system = listed
            .data
            .iter()
            .find(|skill| {
                skill.scope == SkillScope::System
                    && skill.read_only
                    && skill.enabled
                    && skill.name == mode.skill_name()
            })
            .unwrap();
        assert_eq!(actual, SkillSelector::selection(&system.name, &system.path));
        assert!(actual.path.as_ref().unwrap().is_file());
    }
}
