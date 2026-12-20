use agent_protocol::{
    AgentExecutionCommand, AgentInputParams, AgentRunCheckpoint, AgentSessionContext,
};
use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentMessage, AgentMessageRole, AgentMessageStatus,
    AgentRunMetrics, AgentTurnRef,
};

pub fn session() -> AgentSessionContext {
    AgentSessionContext {
        definition: None,
        agent_id: "agent".into(),
        session_id: "session".into(),
        workspace: talos_config::EffectiveWorkspace {
            workspace_id: "workspace".into(),
            user_id: "alice".into(),
            root: "/tmp/workspace/alice".into(),
        },
    }
}

pub fn event(sequence: u64, payload: AgentEventPayload) -> AgentEvent {
    AgentEvent {
        identity: AgentTurnRef::new("session", "turn"),
        sequence,
        occurred_at: 1,
        payload,
    }
}

pub fn command() -> AgentExecutionCommand {
    AgentExecutionCommand::Input {
        params: Box::new(AgentInputParams {
            session_input: None,
            command: None,
            agent_id: "agent".into(),
            identity: AgentTurnRef::new("session", "turn"),
            input: AgentMessage {
                message_id: "message".into(),
                turn_id: "turn".into(),
                role: AgentMessageRole::User,
                status: AgentMessageStatus::Completed,
                blocks: vec![],
                created_at: 1,
                completed_at: Some(1),
            },
        }),
    }
}

pub fn checkpoint(sequence: u64) -> AgentRunCheckpoint {
    AgentRunCheckpoint {
        last_sequence: sequence,
        messages: vec![],
        metrics: AgentRunMetrics::default(),
    }
}

pub fn history_supplement() -> (
    talos_agent_api::trajectory::SessionHistorySupplement,
    talos_agent_api::trajectory::TrajectoryPayload,
) {
    use talos_agent_api::trajectory::{
        ClockRelation, ClockSegment, SessionHistorySupplement, TrajectoryPayload,
    };
    let mut supplement = SessionHistorySupplement {
        session_inputs: vec![],
        identity: AgentTurnRef::new("session", "turn"),
        clock_segments: vec![ClockSegment {
            segment_id: "clock".into(),
            source_node_id: "embedded".into(),
            started_at: 1,
            relation: ClockRelation::TurnStart,
            observed_through_offset_ms: 1.0,
        }],
        requests: vec![],
        tools: vec![],
        payloads: Default::default(),
    };
    let payload = TrajectoryPayload::Prompt {
        messages: vec![talos_agent_api::trajectory::SnapshotMessage {
            index: 0,
            role: talos_agent_api::trajectory::SnapshotRole::User,
            content: "unicode sample \u{4e2d}\u{6587}🙂".repeat(1024),
            reasoning: None,
            name: None,
            tool_call_id: None,
            tool_calls: None,
            attachments: None,
            cache_control: None,
            input_origin: None,
        }],
    };
    supplement.requests.push(
        talos_agent_api::trajectory::TrajectoryReadModelRequestResponse {
            identity: supplement.identity.clone(),
            request: talos_agent_api::trajectory::ModelRequestTrace {
                model_request_id: "request".into(),
                ordinal: 1,
                purpose: talos_agent_api::trajectory::ModelRequestPurpose::Working,
                connection_id: "main".into(),
                model_id: "model".into(),
                call_records: vec![],
            },
            prompt: Some(talos_agent_api::trajectory::PayloadRef {
                payload_id: "payload".into(),
                complete: Some(true),
            }),
            tools: None,
            parameters: None,
            outputs: vec![],
        },
    );
    supplement
        .payloads
        .insert("payload".into(), payload.clone());
    (supplement, payload)
}

/// Exercise retry after an interrupted automation receipt transaction.
pub async fn reject_automation_receipts(store: &super::WorkerExecutionStore, reject: bool) {
    let sql = if reject {
        "CREATE TRIGGER reject_automation_receipt BEFORE UPDATE OF automation_pending ON agent_events
         WHEN OLD.automation_pending = 1 AND NEW.automation_pending = 0
         BEGIN SELECT RAISE(FAIL,'automation-receipt-unavailable'); END"
    } else {
        "DROP TRIGGER reject_automation_receipt"
    };
    sqlx::query(sql).execute(&store.pool).await.unwrap();
}
