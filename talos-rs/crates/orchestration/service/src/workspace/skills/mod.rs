mod service;
mod types;

pub use service::{SkillRootsProvider, SkillsService};

use agent_protocol::{AgentSessionContext, EnvironmentContext, NodeEnvironment};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{SkillScope, SkillSelector, SkillsListRequest};

/// Resolve the managed document on the executing node. Only the provider
/// loads its body, through the ordinary selected-Skill path.
pub(crate) async fn select_system_skill(
    environment: &dyn NodeEnvironment,
    session: &AgentSessionContext,
    name: &str,
) -> TalosResult<SkillSelector> {
    let context = EnvironmentContext {
        user_id: session.workspace.user_id.clone(),
        username: None,
        workspace_id: Some(session.workspace.workspace_id.clone()),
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
        skill.scope == SkillScope::System && skill.enabled && skill.read_only && skill.name == name
    });
    let skill = skills.next().ok_or_else(|| {
        TalosError::new(
            ErrorCode::ServiceUnavailable,
            "The execution node's built-in Skill is unavailable",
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
