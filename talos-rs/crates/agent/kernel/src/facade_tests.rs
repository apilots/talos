use std::collections::HashSet;

use talos_prompt::{PromptDiagnostics, PromptMode, PromptWindowUsage};
use talos_types::{TokenUsage, ToolArguments, TurnExecutionMetrics};

use super::*;

#[test]
fn missing_tool_events_only_fill_unstreamed_result_items() {
    let result = GeneralTurnResult {
        last_model_usage: TokenUsage::default(),
        prompt_diagnostics: PromptDiagnostics {
            mode: PromptMode::Full,
            included_sections: Vec::new(),
            dropped_sections: Vec::new(),
            bootstrap_files: Vec::new(),
            total_estimated_tokens: 0,
            static_estimated_tokens: 0,
            dynamic_estimated_tokens: 0,
            window_usage: PromptWindowUsage::default(),
            session_history_compaction: None,
        },
        outcome: GeneralTurnOutcome::Completed {
            output_items: vec![
                KernelRunItem::ToolCall {
                    call_id: "call-1".to_owned(),
                    name: "search".to_owned(),
                    arguments: ToolArguments::from(serde_json::json!({"query": "Talos"})),
                },
                KernelRunItem::ToolResult {
                    metrics: Some(talos_types::ToolExecutionMetrics {
                        execution_duration_ms: Some(2.0),
                        ..Default::default()
                    }),
                    call_id: "call-1".to_owned(),
                    tool_name: "search".to_owned(),
                    content: Vec::new(),
                    is_error: false,
                },
            ],
            stop_reason: StopReason::EndTurn,
            usage: TokenUsage::default(),
            metrics: TurnExecutionMetrics::default(),
        },
    };

    let events = missing_tool_events(&result, &HashSet::new(), &HashSet::new());

    assert_eq!(events.len(), 2);
    assert!(matches!(
        events[0].payload,
        AgentKernelEventPayload::ToolCallStart(_)
    ));
    assert!(matches!(
        events[1].payload,
        AgentKernelEventPayload::ToolResult(ref output) if output.metrics.as_ref().unwrap().execution_duration_ms == Some(2.0)
    ));
}

#[tokio::test]
async fn cancellation_interrupts_a_blocked_event_forwarder() {
    let control = Arc::new(talos_run_control::ActiveRunControl::new(
        talos_types::AgentTurnRef::new("session", "turn"),
    ));
    let (tx, events) = mpsc::channel(1);
    let (output, _unread) = mpsc::channel(1);
    let event = || AgentKernelEvent::new(AgentKernelEventPayload::UserInput(UserInput::default()));
    output.try_send(event()).unwrap();
    tx.try_send(event()).unwrap();
    let execution = drive_execution(
        std::future::pending(),
        events,
        output,
        control.cancellation(),
    );
    let stop = async {
        // The slot opens only once forwarding has taken the event.
        tx.send(event()).await.unwrap();
        control
            .settle(talos_run_control::RunTermination::Cancelled {
                policy: talos_run_control::CancellationPolicy {
                    grace: std::time::Duration::from_secs(1),
                },
            })
            .await;
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        tokio::join!(execution, stop)
    })
    .await
    .unwrap();
    assert!(matches!(result, Err(e) if e.is_code(ErrorCode::Cancelled)));
}
