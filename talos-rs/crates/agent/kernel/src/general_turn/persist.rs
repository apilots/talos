use super::*;
use crate::{EventAuthor, ExecutionBranch, KernelTranscriptEvent, KernelTranscriptPayload};

pub(crate) async fn stage_session_state_update(
    ctx: &mut InvocationContext,
    session_id: &str,
    invocation_id: &str,
    branch: ExecutionBranch,
    update: crate::SessionStateUpdate,
) -> TalosResult<()> {
    let event = KernelTranscriptEvent::new(
        session_id.to_string(),
        invocation_id.to_string(),
        branch,
        EventAuthor::System,
        KernelTranscriptPayload::SessionState { update },
    );
    ctx.transcript_service
        .clone()
        .append_event(&mut ctx.session, event)
        .await?;
    Ok(())
}
