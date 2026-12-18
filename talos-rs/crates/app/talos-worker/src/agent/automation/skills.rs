use super::*;
use agent_protocol::{WorkerEnvironment, WorkerEnvironmentContext};
pub(super) struct LocalSkills(pub Option<Arc<dyn WorkerEnvironment>>);
impl AutomationSkillResolver for LocalSkills {
    fn resolve<'a>(
        &'a self,
        session: &'a AgentContext,
        mode: AutomationMode,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = TalosResult<SkillSelector>> + Send + 'a>>
    {
        Box::pin(async move {
            let environment = self.0.as_deref().ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Worker Skills are unavailable.",
                )
            })?;
            resolve_system_skill(
                environment,
                WorkerEnvironmentContext {
                    user_id: session.session.workspace.user_id.clone(),
                    username: None,
                    workspace_id: Some(session.session.workspace.workspace_id.clone()),
                },
                mode,
            )
            .await
        })
    }
}
pub async fn resolve_system_skill(
    environment: &dyn WorkerEnvironment,
    context: WorkerEnvironmentContext,
    mode: AutomationMode,
) -> TalosResult<SkillSelector> {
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
}
