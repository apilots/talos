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
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: None,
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
            provider_kind: talos_types::AgentProviderKind::Kernel,
            bound_agent_id: None,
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
            source_node_id: talos_types::LOCAL_COMPUTER_ID.into(),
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
pub async fn reject_automation_receipts(store: &super::SqliteExecutionStore, reject: bool) {
    let sql = if reject {
        "CREATE TRIGGER reject_automation_receipt BEFORE UPDATE OF automation_pending ON execution_events
         WHEN OLD.automation_pending = 1 AND NEW.automation_pending = 0
         BEGIN SELECT RAISE(FAIL,'automation-receipt-unavailable'); END"
    } else {
        "DROP TRIGGER reject_automation_receipt"
    };
    sqlx::query(sql).execute(&store.pool).await.unwrap();
}

use super::{database_error, encode, SqliteExecutionStore};
use agent_protocol::{AgentCommittedEvent, AgentContext, AgentRunIntent, AgentRunParams};
use talos_error::TalosResult;

/// Seed partial event streams without requiring a live provider or contiguous reducer inputs.
/// Bodies, public positions and replay indexes use the same journal as live admissions.
pub async fn seed_events(
    store: &SqliteExecutionStore,
    session_id: &str,
    generation: u64,
    events: &[AgentCommittedEvent],
) -> TalosResult<()> {
    let binding = AgentSessionContext {
        session_id: session_id.into(),
        ..session()
    };
    let lease = std::sync::Arc::new(store.session_gate(session_id)?.write_owned().await);
    sqlx::query("INSERT INTO sessions(session_key,user_id,provider_kind,workspace_id,binding_json,generation) VALUES(?,?,?,?,?,?)
        ON CONFLICT(session_key) DO UPDATE SET
            binding_json=excluded.binding_json,
            workspace_id=CASE WHEN sessions.settings IS NULL THEN excluded.workspace_id ELSE sessions.workspace_id END,
            generation=excluded.generation,
            active_turn_id=NULL,
            log_end=0
        WHERE sessions.binding_json IS NULL OR sessions.generation<excluded.generation")
        .bind(session_id)
        .bind(&binding.workspace.user_id)
        .bind(binding.provider_kind.as_str())
        .bind(&binding.workspace.workspace_id)
        .bind(encode(&binding)?)
        .bind(generation as i64)
        .execute(&store.pool).await.map_err(database_error)?;
    let Some(last) = events.last() else {
        return Ok(());
    };
    let bodies: Vec<_> = events.iter().map(|fact| fact.event.clone()).collect();
    let (current, ranges) = store
        .stage_events(&binding, &bodies, false, lease.clone())
        .await?;
    if generation != current {
        return Err(super::conflict());
    }
    let mut tx = store.pool.begin().await.map_err(database_error)?;
    let mut start = 0;
    for turn in events.chunk_by(|a, b| a.event.identity == b.event.identity) {
        let first = &turn[0];
        let identity = &first.event.identity;
        let mut first_offset = None;
        for (fact, range) in turn.iter().zip(&ranges[start..]) {
            let offset = super::write::index_event(&mut tx, generation, fact, range, false).await?;
            first_offset.get_or_insert(offset);
        }
        start += turn.len();
        let offset = first_offset.unwrap();
        let cmd = admission(&binding, turn);
        sqlx::query("INSERT OR IGNORE INTO turn_admissions(session_id,generation,turn_id,input_id,request_json,first_offset,last_offset)
            VALUES (?,?,?,?,?,?,?)").bind(session_id).bind(generation as i64).bind(&identity.turn_id)
            .bind(&identity.turn_id).bind(encode(&cmd)?).bind(offset).bind(offset)
            .execute(&mut *tx).await.map_err(database_error)?;
        super::write::write_checkpoint(
            &mut tx,
            generation,
            identity,
            &checkpoint(turn.last().unwrap().event.sequence),
        )
        .await?;
    }
    let active = (!last.event.payload.is_terminal()).then_some(&last.event.identity.turn_id);
    sqlx::query("UPDATE sessions SET active_turn_id=?,log_end=? WHERE session_key=?")
        .bind(active)
        .bind(ranges.last().unwrap().end())
        .bind(session_id)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
    store.commit_index(tx, lease).await
}

fn admission(
    binding: &AgentSessionContext,
    events: &[AgentCommittedEvent],
) -> AgentExecutionCommand {
    let first = &events[0];
    let turn_id = &first.event.identity.turn_id;
    let input = events.iter().find_map(|fact| match &fact.event.payload {
        AgentEventPayload::MessageCompleted(message) if message.role == AgentMessageRole::User => {
            Some(message.clone())
        }
        _ => None,
    });
    let Some(input) = input else {
        return command();
    };
    AgentExecutionCommand::Run {
        params: Box::new(AgentRunParams {
            session_input: None,
            subagent_limit: None,
            command: first.command.clone(),
            automation_origin: events
                .iter()
                .find_map(|f| f.automation_input.as_ref().map(|i| i.origin.clone())),
            context: AgentContext {
                tree_identity: talos_types::SessionTreeIdentity::Primary,
                history_cursor: None,
                session: binding.clone(),
                turn_id: turn_id.clone(),
                project_id: None,
                working_directory: None,
                environment: None,
                model: None,
                model_selection: talos_types::ModelSelection::without_reasoning(
                    first
                        .execution_model
                        .clone()
                        .unwrap_or_else(|| talos_types::ModelRef {
                            provider: "test".into(),
                            id: "test".into(),
                        }),
                ),
                permission_mode: None,
            },
            input,
            intent: AgentRunIntent::Start,
        }),
    }
}

/// Lose the final committed record without invalidating the timeline cursor.
pub async fn truncate_event_log(store: &SqliteExecutionStore, id: &str) {
    let (generation, offset): (i64, i64) = sqlx::query_as(
        "SELECT generation,body_offset FROM execution_events WHERE session_id=? ORDER BY event_offset DESC LIMIT 1",
    )
    .bind(id)
    .fetch_one(&store.pool)
    .await
    .unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(store.turn_log.path(id, generation as u64))
        .unwrap()
        .set_len(offset as u64)
        .unwrap();
}

pub async fn start(
    store: &super::SqliteExecutionStore,
    name: &str,
    project: Option<&str>,
    at: i64,
) -> AgentSessionContext {
    start_for_provider(
        store,
        name,
        project,
        at,
        talos_types::AgentProviderKind::Kernel,
    )
    .await
}

pub async fn start_for_provider(
    store: &super::SqliteExecutionStore,
    name: &str,
    project: Option<&str>,
    at: i64,
    provider_kind: talos_types::AgentProviderKind,
) -> AgentSessionContext {
    let binding = AgentSessionContext {
        session_id: name.into(),
        provider_kind,
        ..session()
    };
    start_with_binding(store, binding, project, at).await
}

pub async fn start_with_binding(
    store: &super::SqliteExecutionStore,
    binding: AgentSessionContext,
    project: Option<&str>,
    at: i64,
) -> AgentSessionContext {
    admit_named_turn(store, &binding, project, at, "turn")
        .await
        .unwrap();
    binding
}

pub async fn admit_named_turn(
    store: &super::SqliteExecutionStore,
    binding: &AgentSessionContext,
    project: Option<&str>,
    at: i64,
    turn: &str,
) -> TalosResult<()> {
    let name = &binding.session_id;
    use agent_protocol::{AgentContext, AgentRunIntent, AgentRunParams};
    use talos_agent_api::AgentTurnStarted;
    use talos_types::{ModelSelection, SessionTreeIdentity};
    let AgentExecutionCommand::Input { mut params } = command() else {
        unreachable!()
    };
    params.input.created_at = at;
    params.input.turn_id = turn.into();
    let run = AgentExecutionCommand::Run {
        params: Box::new(AgentRunParams {
            session_input: None,
            subagent_limit: None,
            command: None,
            automation_origin: None,
            context: AgentContext {
                tree_identity: SessionTreeIdentity::Primary,
                history_cursor: None,
                session: binding.clone(),
                turn_id: turn.into(),
                project_id: project.map(str::to_owned),
                working_directory: None,
                environment: None,
                model: None,
                model_selection: ModelSelection::without_reasoning(talos_types::ModelRef {
                    provider: "test".into(),
                    id: "test".into(),
                }),
                permission_mode: None,
            },
            input: params.input,
            intent: AgentRunIntent::Start,
        }),
    };
    let mut started = event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    started.identity = AgentTurnRef::new(name, turn);
    started.occurred_at = at;
    store
        .admit(binding, &run, vec![started], &checkpoint(1))
        .await
}

pub async fn delivery_cursor(
    store: &SqliteExecutionStore,
    id: &str,
) -> TalosResult<Option<agent_protocol::AgentSessionEventCursor>> {
    let row:Option<(i64,i64)>=sqlx::query_as("SELECT generation,delivered_offset FROM sessions WHERE session_key=? AND delivered_offset>0").bind(id).fetch_optional(&store.pool).await.map_err(database_error)?;
    Ok(row.map(
        |(generation, offset)| agent_protocol::AgentSessionEventCursor {
            session_id: id.into(),
            generation: generation as u64,
            offset,
        },
    ))
}

pub async fn acknowledge(
    store: &SqliteExecutionStore,
    page: &agent_protocol::AgentSessionEventsResult,
) -> TalosResult<()> {
    let cursor = &page.next_cursor;
    let scope = store
        .session_scope(&cursor.session_id)
        .await?
        .ok_or_else(super::conflict)?;
    store
        .update_delivery(
            &scope,
            cursor.generation,
            crate::timeline::DeliveryWrite::Acknowledge {
                after: 0,
                through: cursor.offset,
            },
        )
        .await?;
    Ok(())
}

/// Hold the same exclusive gate as a journal writer until the test drops the guard.
pub async fn hold_session_writer(
    store: &SqliteExecutionStore,
    id: &str,
) -> tokio::sync::OwnedRwLockWriteGuard<()> {
    store.session_gate(id).unwrap().write_owned().await
}

/// Access the fixture journal for deterministic persistence-failure injection.
pub fn pool(store: &super::SqliteExecutionStore) -> &sqlx::SqlitePool {
    &store.pool
}

/// Bind an execution view onto an already-migrated unified SQLite pool.
pub fn store_from_pool(path: &std::path::Path, pool: sqlx::SqlitePool) -> SqliteExecutionStore {
    SqliteExecutionStore::from_pool(path, pool, super::OpenMode::ExclusiveInitializer)
}

pub fn swarm_plan() -> talos_types::swarm::SwarmPlan {
    use talos_types::swarm::{MemberRole, PlanMember, SwarmPlan};
    SwarmPlan {
        members: [
            ("research", MemberRole::Worker),
            ("integration", MemberRole::Integrator),
            ("review", MemberRole::Verifier),
        ]
        .into_iter()
        .map(|(id, role)| PlanMember {
            member_id: id.into(),
            name: id.into(),
            responsibility: id.into(),
            role,
            depends_on: vec![],
        })
        .collect(),
        success_criteria: vec!["Verify the result".into()],
        cost_warning: "Each member consumes tokens".into(),
    }
}

/// Exercise the real plan, confirmation and allocation before admitting a role.
pub async fn confirmed_member(
    store: &super::SqliteExecutionStore,
    mut source: talos_types::swarm::RoleScope,
    member_id: &str,
    provider: talos_types::AgentProviderKind,
) -> (talos_types::swarm::RoleScope, talos_types::swarm::RoleScope) {
    use talos_types::swarm::{OwnerAction, PlanDecision, Role, RoleScope, SwarmOwner};
    let owner = SwarmOwner {
        account_id: source.account_id.clone(),
        computer_id: source.computer_id.clone(),
        session_id: source.session_id.clone(),
    };
    let pending = store
        .propose_swarm_plan(&source, "proposal", swarm_plan())
        .await
        .unwrap();
    source.revision = pending.revision;
    let confirmed = store
        .decide_swarm_plan(
            &owner,
            &PlanDecision {
                task_id: source.task_id.clone(),
                expected_revision: source.revision.clone(),
                client_request_id: "confirm".into(),
                action: OwnerAction::Confirm,
            },
        )
        .await
        .unwrap();
    let reservation = confirmed
        .reservations
        .into_iter()
        .find(|r| r.member_id == member_id)
        .unwrap();
    let session_id = store
        .provision_swarm_member(
            &owner,
            &source.task_id,
            &source.revision,
            &reservation,
            provider,
        )
        .await
        .unwrap();
    start_for_provider(store, &session_id, None, 1, provider).await;
    let member = RoleScope {
        session_id,
        role: Role::Member {
            member_id: reservation.member_id,
            assignment_id: reservation.assignment_id,
        },
        ..source.clone()
    };
    (source, member)
}
