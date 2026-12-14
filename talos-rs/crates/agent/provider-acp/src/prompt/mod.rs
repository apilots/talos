//! Build native ACP prompts without changing the Agent or replaying conversation history.
mod input;
mod workspace;

use agent_client_protocol::v2::schema;
use agent_protocol::TurnFileScope;
use talos_agent::{AgentContext, AgentResult, SessionTurnParams};
use talos_agent_api::AgentMessage;

pub(crate) use input::AttachmentReaderResolver;
pub(crate) use workspace::{
    instructions_changed, instructions_fingerprint, native_title, session_instructions,
    strip_workspace, ContextRevision,
};

pub(crate) async fn build_turn(
    turn: &SessionTurnParams,
    reader: &AttachmentReaderResolver,
    memory: &dyn talos_memory::UserWorkspaceMemoryReader,
    previous: &ContextRevision,
    supports_system_prompt: bool,
    capabilities: &schema::PromptCapabilities,
) -> AgentResult<(Vec<schema::ContentBlock>, ContextRevision)> {
    let mut blocks = user_input(&turn.initial_input, &turn.context, reader, capabilities).await?;
    let context = workspace::append_updates(
        &mut blocks,
        &turn.context.session,
        memory,
        previous,
        supports_system_prompt,
        capabilities,
    )
    .await?;
    Ok((blocks, context))
}

/// Mid-Turn deliveries use the same authorized content mapping without Workspace injection.
pub(crate) async fn user_input(
    message: &AgentMessage,
    context: &AgentContext,
    reader: &AttachmentReaderResolver,
    capabilities: &schema::PromptCapabilities,
) -> AgentResult<Vec<schema::ContentBlock>> {
    let scope = TurnFileScope {
        owner_user_id: context.session.workspace.user_id.clone(),
        project_id: context.project_id.clone(),
    };
    input::prompt(message, || reader(&context.session), &scope, capabilities).await
}
