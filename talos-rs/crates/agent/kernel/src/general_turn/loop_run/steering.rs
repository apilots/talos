//! A pending input may be withdrawn during attachment I/O, trimming or
//! request construction. Restore all speculative state before retrying.
use super::super::attachments;
use super::*;

pub(super) struct SteeringCandidate {
    pending: Vec<(String, crate::UserInput)>,
    baseline: Option<GeneralTurnLoopState>,
    notices: Vec<crate::ContextCompactionStreamData>,
}

impl SteeringCandidate {
    pub(super) fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    pub(super) async fn prepare(
        prepared: &PreparedGeneralTurn,
        state: &mut GeneralTurnLoopState,
        config: &AgentKernelConfig,
        tools: &dyn ToolExecutorPort,
        provider: &dyn LlmProvider,
        instruction: Option<&ChatMessage>,
    ) -> TalosResult<(Self, bool)> {
        let mut messages = take_running_messages(prepared, InputBoundary::BeforeModel).await?;
        let mut received = false;
        loop {
            received |= !messages.is_empty();
            apply_running_messages(prepared, state, messages).await?;
            let pending = pending_messages(prepared).await?;
            let baseline = (!pending.is_empty()).then(|| state.clone());
            // A rolled-back trim must not leave durable notices in the timeline.
            let mut notices = Vec::new();
            let result: TalosResult<()> = async {
                if let Some(source) = &prepared.inputs {
                    for (_, input) in &pending {
                        append_running_message(state, source.prepare(input.clone()).await?);
                    }
                }
                // Count all user attachments before selecting and resolving tool images.
                attachments::limit_tool_images(prepared, &mut state.context.entries);
                enforce_working_context_budget(
                    prepared,
                    state,
                    config,
                    instruction,
                    baseline.is_some().then_some(&mut notices),
                )
                .await?;
                attachments::resolve_tool_images(
                    prepared,
                    &mut state.context.entries,
                    tools,
                    provider,
                )
                .await
            }
            .await;
            if let Err(error) = result {
                if let Some(original) = baseline {
                    *state = original;
                    if pending_messages(prepared).await? != pending {
                        messages =
                            take_running_messages(prepared, InputBoundary::BeforeModel).await?;
                        continue;
                    }
                }
                publish_notices(prepared, notices).await;
                return Err(error);
            }
            // New inbox deliveries during file I/O must precede the next request.
            messages = take_running_messages(prepared, InputBoundary::BeforeModel).await?;
            if messages.is_empty() {
                return Ok((
                    Self {
                        pending,
                        baseline,
                        notices,
                    },
                    received,
                ));
            }
            if let Some(original) = baseline {
                *state = original;
            }
        }
    }

    pub(super) async fn dispatch(
        self,
        prepared: &PreparedGeneralTurn,
        state: &mut GeneralTurnLoopState,
    ) -> TalosResult<bool> {
        let Some(source) = &prepared.inputs else {
            return Ok(true);
        };
        // An initially empty snapshot must also be validated against late arrivals.
        let ids = self
            .pending
            .iter()
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        if !source.dispatch(&ids, prepared.stream_tx.as_ref()).await? {
            if let Some(original) = self.baseline {
                *state = original;
            }
            return Ok(false);
        }
        publish_notices(prepared, self.notices).await;
        for (_, input) in self.pending {
            emit_live_input_boundary(prepared, &input).await;
        }
        Ok(true)
    }
}

async fn publish_notices(
    prepared: &PreparedGeneralTurn,
    notices: Vec<crate::ContextCompactionStreamData>,
) {
    for data in notices {
        emit_stream_event(
            prepared.stream_tx.as_ref(),
            AgentKernelEventPayload::ContextCompaction(data),
        )
        .await;
    }
}

pub(super) async fn take_final_messages(
    prepared: &PreparedGeneralTurn,
) -> TalosResult<(Vec<crate::UserInput>, bool)> {
    match &prepared.inputs {
        Some(inputs) => inputs.take_final().await,
        None => Ok((Vec::new(), false)),
    }
}

pub(super) async fn pending_messages(
    prepared: &PreparedGeneralTurn,
) -> TalosResult<Vec<(String, crate::UserInput)>> {
    match &prepared.inputs {
        Some(inputs) => inputs.pending().await,
        None => Ok(Vec::new()),
    }
}

pub(super) async fn take_running_messages(
    prepared: &PreparedGeneralTurn,
    boundary: InputBoundary,
) -> TalosResult<Vec<crate::UserInput>> {
    match &prepared.inputs {
        Some(inputs) => inputs.take(boundary).await,
        None => Ok(Vec::new()),
    }
}

pub(super) async fn apply_running_messages(
    prepared: &PreparedGeneralTurn,
    state: &mut GeneralTurnLoopState,
    messages: Vec<crate::UserInput>,
) -> TalosResult<()> {
    for input in messages {
        let source = prepared
            .inputs
            .as_ref()
            .ok_or_else(|| TalosError::internal("Missing Turn input provider"))?;
        let message = source.prepare(input).await?;
        emit_live_input_boundary(prepared, &message.input).await;
        append_running_message(state, message);
    }
    Ok(())
}

async fn emit_live_input_boundary(prepared: &PreparedGeneralTurn, input: &crate::UserInput) {
    emit_stream_event(
        prepared.stream_tx.as_ref(),
        AgentKernelEventPayload::UserInput(input.clone()),
    )
    .await;
}

fn append_running_message(state: &mut GeneralTurnLoopState, message: crate::ActiveTurnInput) {
    state.output_items.push(KernelRunItem::UserInput {
        text: message.input.text.clone(),
        file_ids: message.input.file_ids.clone(),
    });
    state.context.entries.push(Entry::live(message));
}
