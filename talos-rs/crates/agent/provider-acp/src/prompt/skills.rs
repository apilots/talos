//! Project verified portable Skills for the current Talos Session.
use talos_agent::AgentResult;
use talos_agent_api::{AgentMessage, AgentMessageBlockContent};
use talos_skills::{LocalSkillProvider, SkillSelector};
use talos_types::AgentUserContent;

pub(super) fn project(
    message: &AgentMessage,
    provider: &crate::ProviderInner,
    context: &talos_agent::AgentContext,
) -> AgentResult<Option<String>> {
    // The portable delivery Skill belongs to Standard Sessions. Private Agent
    // contexts must not receive its instructions or a publication target.
    if context.session.session_kind != talos_types::SessionKind::Standard {
        return Ok(None);
    }
    let Some(host) = &provider.host else {
        return Ok(None);
    };
    let mut selected = Vec::new();
    let mut mentions = Vec::new();
    for block in &message.blocks {
        if let AgentMessageBlockContent::UserContent(content) = &block.content {
            match content {
                AgentUserContent::SkillSelection { name, path } => {
                    selected.push(SkillSelector::selection(name.trim(), path.trim()));
                }
                AgentUserContent::Text { text }
                    if talos_skills::catalog::mentions_portable_skill(text) =>
                {
                    mentions.push(text.as_str());
                }
                _ => {}
            }
        }
    }
    let eligible = matches!(
        context.tree_identity,
        talos_types::SessionTreeIdentity::Primary
    ) && provider.session_artifacts
        && host.gateway.available();
    let is_git_dir = LocalSkillProvider::git_directory(context.working_directory.as_deref());
    let worktree = eligible && is_git_dir;
    let git_preferences = if is_git_dir {
        host.git_config
            .as_ref()
            .map(|loader| loader())
            .transpose()?
    } else {
        None
    };
    if selected.is_empty() && mentions.is_empty() && !worktree && git_preferences.is_none() {
        return Ok(None);
    }

    let mut skills = LocalSkillProvider::new((host.skill_roots)()?);
    if eligible {
        skills = skills
            .with_publication_target(&context.session.session_id)
            .with_worktree(worktree);
    }
    if git_preferences.is_some() {
        skills = skills.with_git_preferences(git_preferences);
    }
    let injections = skills.portable_injections(mentions.join("\n"), selected)?;
    Ok(talos_prompt::build_skill_injection_payload(&injections))
}
