//! Build native ACP prompts without changing the Agent or replaying conversation history.
mod input;
mod skills;
mod workspace;

use agent_client_protocol::v2::schema;
use agent_protocol::TurnFileScope;
use talos_agent::{AgentContext, AgentResult, SessionTurnParams};
use talos_agent_api::AgentMessage;

pub(crate) use input::AttachmentReaderResolver;
pub(crate) use workspace::{
    append_context, instructions_fingerprint, native_title, session_instructions, strip_workspace,
    workspace_instructions, ContextRevision,
};

pub(crate) async fn build_turn(
    turn: &SessionTurnParams,
    provider: &crate::ProviderInner,
    previous: &ContextRevision,
    delivered_instructions: Option<&str>,
    capabilities: &schema::PromptCapabilities,
) -> AgentResult<(Vec<schema::ContentBlock>, ContextRevision)> {
    let (mut blocks, skills) =
        user_input(&turn.initial_input, &turn.context, provider, capabilities).await?;
    let context = workspace::append_updates(
        &mut blocks,
        &turn.context.session,
        provider.memory_reader.as_ref(),
        previous,
        delivered_instructions,
        capabilities,
        skills,
    )
    .await?;
    Ok((blocks, context))
}

/// Mid-Turn deliveries use the same authorized content mapping without Workspace injection.
pub(crate) async fn user_input(
    message: &AgentMessage,
    context: &AgentContext,
    provider: &crate::ProviderInner,
    capabilities: &schema::PromptCapabilities,
) -> AgentResult<(Vec<schema::ContentBlock>, Option<String>)> {
    let scope = TurnFileScope {
        owner_user_id: context.session.workspace.user_id.clone(),
        project_id: context.project_id.clone(),
    };
    let skills = skills::project(message, provider, context)?;
    let blocks = input::prompt(
        message,
        || (provider.attachment_reader)(&context.session),
        &scope,
        capabilities,
        skills.is_some(),
    )
    .await?;
    Ok((blocks, skills))
}
