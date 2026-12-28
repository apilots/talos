use super::*;
use crate::{AgentKernelEvent, AgentKernelEventPayload, UserActionRequestStreamData};
use tokio::sync::{Notify, RwLock};

pub(crate) fn new_action_id() -> String {
    format!("ua_{}", uuid::Uuid::now_v7().simple())
}

/// Only the head of the FIFO may ask for input. Parallel handlers release
/// that position after policy admission and keep a read lease until done.
pub(super) struct DispatchSlot {
    pub ready: Arc<Notify>,
    pub active: Arc<RwLock<()>>,
    pub stream: Option<mpsc::Sender<AgentKernelEvent>>,
}

impl DispatchSlot {
    pub(super) fn gate(
        &self,
        context: talos_tools::ToolContext,
        class: ToolSchedulingClass,
    ) -> talos_tools::ToolContext {
        let active = self.active.clone();
        let ready = self.ready.clone();
        context.with_dispatch_gate(async move {
            match class {
                ToolSchedulingClass::ParallelSafe => ready.notify_one(),
                ToolSchedulingClass::SerialOnly => drop(active.write().await),
            }
        })
    }

    pub(super) async fn run(
        self,
        scheduled: ScheduledStreamingToolCall,
        mut context: ToolExecutionContext,
        registry: Arc<dyn ToolExecutorPort>,
        progress: Option<ToolProgressEmitter>,
    ) -> ToolExecutionOutput {
        let call = scheduled.input;
        emit_stream_event(
            self.stream.as_ref(),
            AgentKernelEventPayload::ToolExecuting(crate::ToolExecutingStreamData {
                stream_key: scheduled.stream_key,
                call_id: call.call_id.clone(),
                tool_name: call.tool_name.clone(),
            }),
        )
        .await;
        let execute = async |context: &ToolExecutionContext| {
            execute_single_tool_call(
                registry.clone(),
                context,
                call.clone(),
                progress.clone(),
                scheduled.queued_at,
                scheduled.scheduling_class,
                &self,
            )
            .await
        };
        let mut output = execute(&context).await;
        let Some(pending) = output.outcome.pending() else {
            return output;
        };
        let Some(stream) = self.stream.as_ref() else {
            return output;
        };
        if self.active.try_write().is_ok()
            || matches!(pending, talos_tools::ToolPending::Dynamic { .. })
        {
            return output;
        }
        let (params, fingerprint) = crate::general_turn::action_params(&output, pending);
        let action_id = new_action_id();
        let request = |reply| {
            AgentKernelEvent::new(AgentKernelEventPayload::UserActionRequest(
                UserActionRequestStreamData {
                    action_id: action_id.clone(),
                    call_id: call.call_id.clone(),
                    tool_name: call.tool_name.clone(),
                    arguments: call.arguments.clone(),
                    params: params.clone(),
                    sandbox_request_fingerprint: fingerprint.clone(),
                    reply,
                },
            ))
        };
        let (tx, mut rx) = mpsc::channel(1);
        if stream.send(request(Some(tx))).await.is_err() {
            return output;
        }
        let response = tokio::select! {
            response = rx.recv() => response,
            _ = self.active.write() => {
                // The pipeline orders this handoff against any reserved answer.
                if stream.send(request(None)).await.is_err() { return output; }
                rx.recv().await
            }
        };
        let Some(response) = response else {
            output.action_id = Some(action_id);
            return output;
        };
        context
            .user_action_responses
            .insert(call.call_id.clone(), response);
        if let Some(scope) = fingerprint {
            context
                .sandbox_approval_fingerprints
                .insert(call.call_id.clone(), scope);
        }
        execute(&context).await
    }
}
