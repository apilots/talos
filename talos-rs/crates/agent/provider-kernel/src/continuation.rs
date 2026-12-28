use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use talos_agent::{AgentContext, AgentResult};
use talos_agent_api::AgentContinuationRef;
use talos_agent_kernel::{
    AgentKernelContinuation, AgentKernelPendingInput, AgentKernelUserActionContinuation,
    DeferredTurnInputs, TurnContext,
};
use talos_error::{ErrorCode, TalosError};
use talos_types::{
    AgentTurnRef, ModelSelection, SessionHistoryCursor, SessionTreeIdentity, UserActionResponse,
};

use crate::{
    execution::{prepare_live_input, resolve_attachments},
    KernelAgentProvider,
};

const CONTINUATION_VERSION: u8 = 2;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct KernelProviderContinuation {
    version: u8,
    turn: AgentTurnRef,
    history: Option<SessionHistoryCursor>,
    project: Option<String>,
    directory: Option<PathBuf>,
    tree: SessionTreeIdentity,
    model: ModelSelection,
    pub(crate) pending: Box<AgentKernelPendingInput>,
    pub(crate) context: Box<TurnContext>,
    pub(crate) message_id: String,
    pub(crate) block_id: String,
}

impl KernelProviderContinuation {
    pub(crate) fn new(
        execution: &AgentContext,
        context: Box<TurnContext>,
        pending: Box<AgentKernelPendingInput>,
        message_id: String,
        block_id: String,
    ) -> Self {
        Self {
            version: CONTINUATION_VERSION,
            turn: execution.identity(),
            history: execution.history_cursor.clone(),
            project: execution.project_id.clone(),
            directory: execution.working_directory.clone(),
            tree: execution.tree_identity.clone(),
            model: execution.model_selection.clone(),
            pending,
            context,
            message_id,
            block_id,
        }
    }

    fn validate(&self, execution: &AgentContext, action_id: &str) -> AgentResult<()> {
        if self.turn != execution.identity()
            || self.history != execution.history_cursor
            || self.project != execution.project_id
            || self.directory != execution.working_directory
            || self.tree != execution.tree_identity
            || self.model != execution.model_selection
            || self.pending.action_id != action_id
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Kernel continuation does not match the current Turn",
            ));
        }
        Ok(())
    }

    pub(crate) fn encode(&self) -> AgentResult<AgentContinuationRef> {
        let encode_error = |e| {
            TalosError::from_source(ErrorCode::InternalError, "serialize Kernel continuation", e)
        };
        let reference = AgentContinuationRef {
            opaque_id: serde_json::to_string(self).map_err(encode_error)?,
        };
        // The Store bounds the escaped outer JSON, including the opaque string.
        if serde_json::to_vec(&reference).map_err(encode_error)?.len()
            > agent_protocol::MAX_EXECUTION_EVENT_BYTES
        {
            return Err(TalosError::new(
                ErrorCode::SessionBudgetExceeded,
                "Kernel continuation exceeds the execution storage limit",
            ));
        }
        Ok(reference)
    }

    pub(crate) fn decode(reference: &AgentContinuationRef) -> AgentResult<Self> {
        let decoded: Self = serde_json::from_str(&reference.opaque_id).map_err(|error| {
            TalosError::from_source(
                talos_error::ErrorCode::InvalidRequest,
                "Kernel continuation reference is invalid",
                error,
            )
        })?;
        if decoded.version != CONTINUATION_VERSION {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Kernel continuation reference version is unsupported",
            ));
        }
        Ok(decoded)
    }
}

pub(crate) async fn build_kernel_continuation(
    provider: &KernelAgentProvider,
    context: &AgentContext,
    mut reference: KernelProviderContinuation,
    action_id: &str,
    response: UserActionResponse,
) -> AgentResult<AgentKernelContinuation> {
    reference.validate(context, action_id)?;
    reference
        .context
        .hydrate(
            |input| prepare_live_input(provider, context, input),
            |ids| async move { resolve_attachments(provider, context, &ids).await },
        )
        .await?;
    let provider = provider.clone();
    let context = context.clone();
    let deferred_inputs = DeferredTurnInputs::new(
        std::mem::take(&mut reference.pending.deferred_inputs),
        move |inputs| async move {
            let mut prepared = Vec::with_capacity(inputs.len());
            for input in inputs {
                prepared.push(prepare_live_input(&provider, &context, input).await?);
            }
            Ok(prepared)
        },
    );

    Ok(AgentKernelContinuation {
        context: reference.context,
        action: AgentKernelUserActionContinuation {
            pending: reference.pending,
            response,
            deferred_inputs,
        },
    })
}

#[cfg(test)]
#[path = "continuation_tests.rs"]
mod tests;
