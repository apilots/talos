//! Committed Worker settlements survive Timeline reads and protect destruction.
use super::*;
use agent_protocol::{AgentExecutionCommand, AgentExecutionSettlement, AgentSessionEventsParams};
use talos_store::WorkerExecutionStore;

#[path = "foreign_worker_ownership_tests.rs"]
mod foreign_worker_ownership;

#[path = "destruction_retirement_tests.rs"]
mod retirement;

struct Fixture {
    service: TalosService,
    product: Arc<DatabaseSessionStore>,
    journal: Arc<WorkerExecutionStore>,
    storage: Arc<SqliteStorage>,
    actor: Actor,
}

struct Source {
    scope: AgentSessionContext,
    identity: AgentTurnRef,
    command: AgentExecutionCommand,
}

fn coordinator() -> Arc<TestAgentCoordinator> {
    Arc::new(TestAgentCoordinator {})
}

impl Fixture {
    async fn new(coordinator: Arc<dyn AgentCoordinator>) -> Self {
        let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
        Self::with_storage(coordinator, storage).await
    }

    async fn with_storage(
        coordinator: Arc<dyn AgentCoordinator>,
        storage: Arc<SqliteStorage>,
    ) -> Self {
        Self::with_storage_and_mode(coordinator, storage, TestAgentExecutionMode::Accepted).await
    }

    async fn with_storage_and_mode(
        coordinator: Arc<dyn AgentCoordinator>,
        storage: Arc<SqliteStorage>,
        mode: TestAgentExecutionMode,
    ) -> Self {
        let (service, product, journal) = test_application_with_worker_storage(
            Arc::new(TestAgentExecution { mode }),
            coordinator,
            configured_test_config(),
            None,
            storage.clone(),
            None,
        )
        .await;
        Self {
            service,
            product,
            journal,
            storage,
            actor: Actor::regular("member-user"),
        }
    }

    async fn finished_source(&self, session_id: &str) -> Source {
        self.finished_turn(
            session_id,
            &format!("{session_id}-turn"),
            &format!("{session_id}-input"),
        )
        .await
    }

    async fn finished_turn(&self, session_id: &str, turn_id: &str, input_id: &str) -> Source {
        self.finished_turn_with_tree(session_id, turn_id, input_id, None)
            .await
    }

    async fn finished_turn_with_tree(
        &self,
        session_id: &str,
        turn_id: &str,
        input_id: &str,
        child: Option<(&str, talos_types::SubagentRef)>,
    ) -> Source {
        if self
            .product
            .get_session_record(session_id)
            .await
            .unwrap()
            .is_none()
        {
            self.service
                .create_http_session(&self.actor, session_id)
                .await
                .unwrap();
        }
        let record = self
            .service
            .sessions
            .load_record(session_id)
            .await
            .unwrap()
            .unwrap();
        let identity = AgentTurnRef::new(session_id, turn_id);
        let context = if let Some((root_id, child)) = child {
            let root = self
                .service
                .sessions
                .load_record(root_id)
                .await
                .unwrap()
                .unwrap();
            let mut context = self
                .service
                .sessions
                .build_agent_context(&root, AgentTurnRef::new(root_id, turn_id))
                .await
                .unwrap();
            context.session = AgentSessionContext::from_saved_ids(
                record.agent_id.clone(),
                record.id.clone(),
                record.workspace_id.clone(),
                record.user_id.clone(),
            );
            context.tree_identity = talos_types::SessionTreeIdentity::Subagent {
                tree_root_session_id: root_id.into(),
                parent: child.parent,
                path: child.path,
            };
            context.history_cursor = None;
            context
        } else {
            self.service
                .sessions
                .build_agent_context(&record, identity.clone())
                .await
                .unwrap()
        };
        let scope = context.session.clone();
        let input = crate::turn::completed_agent_user_input(
            &identity.turn_id,
            input_id,
            crate::test_support::test_user_input("committed work"),
            1_700_000_000,
        )
        .unwrap();
        let events =
            crate::test_support::canonical_user_admission(identity.clone(), input.clone(), 1, true);
        let command = AgentExecutionCommand::Run {
            params: Box::new(AgentRunParams {
                session_input: None,
                context,
                input,
                subagent_limit: None,
                command: None,
                automation_origin: None,
                intent: agent_protocol::AgentRunIntent::Start,
            }),
        };
        let mut reducer = agent_protocol::AgentEventReducer::new(identity.clone());
        for event in &events {
            reducer.apply(event.clone()).unwrap();
        }
        self.journal
            .admit(&scope, &command, events, &reducer.checkpoint())
            .await
            .unwrap();
        let metrics = AgentRunMetrics {
            usage: TokenUsage {
                input_tokens: 3,
                output_tokens: 2,
                total_tokens: 5,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut terminal = Vec::new();
        for payload in [
            CanonicalAgentEventPayload::MetricsUpdated(metrics.clone()),
            CanonicalAgentEventPayload::TurnCompleted(AgentTurnCompleted {
                stop_reason: talos_agent_api::AgentStopReason::EndTurn,
            }),
        ] {
            let event = CanonicalAgentEvent {
                identity: identity.clone(),
                sequence: reducer.next_sequence(),
                occurred_at: 1_700_000_001,
                payload,
            };
            reducer.apply(event.clone()).unwrap();
            terminal.push(event);
        }
        self.journal
            .append(
                &scope,
                terminal,
                &reducer.checkpoint(),
                Some(AgentExecutionSettlement::Finished {
                    missing_registration: None,
                    metrics,
                    memory_usage: vec![],
                }),
            )
            .await
            .unwrap();
        Source {
            scope,
            identity,
            command,
        }
    }

    async fn project(&self, source: &Source) {
        let page = self
            .journal
            .read_events(AgentSessionEventsParams {
                session: source.scope.clone(),
                after_cursor: None,
                limit: 256,
            })
            .await
            .unwrap();
        talos_store::test_fixtures::acknowledge(&self.journal, &page)
            .await
            .unwrap();
        assert_eq!(
            self.service
                .events
                .event_service()
                .pending_worker_settlements(&source.identity.session_id)
                .await
                .unwrap()
                .len(),
            1
        );
    }

    async fn usage(&self, session_id: &str) -> (i64, i64) {
        sqlx::query_as(
            "SELECT COUNT(*), COALESCE(SUM(total_tokens),0) FROM turn_usage WHERE session_id=?",
        )
        .bind(session_id)
        .fetch_one(talos_store::test_fixtures::pool(&self.journal))
        .await
        .unwrap()
    }

    async fn destroy(&self, session_id: &str, delete: bool) -> TalosResult<()> {
        if delete {
            self.service
                .delete_session(&self.actor, session_id)
                .await
                .map(|_| ())
        } else {
            self.service
                .clear_session(&self.actor, session_id)
                .await
                .map(|_| ())
        }
    }

    async fn assert_source_removed(&self, source: &Source, retired: bool) {
        assert_eq!(
            self.journal
                .is_retired(&source.identity.session_id)
                .await
                .unwrap(),
            retired
        );
        assert!(self
            .journal
            .checkpoint(&source.identity)
            .await
            .unwrap()
            .is_none());
        assert!(self
            .journal
            .admission(&source.scope, &source.identity, &source.command)
            .await
            .unwrap()
            .is_none());
        let events = self
            .journal
            .read_events(AgentSessionEventsParams {
                session: source.scope.clone(),
                after_cursor: None,
                limit: 256,
            })
            .await
            .unwrap();
        assert!(events.events.is_empty());
        assert_eq!(events.next_cursor.generation, 1);
    }
}

#[tokio::test]
async fn owned_destruction_refreshes_a_stale_active_projection_before_rejecting() {
    for delete in [false, true] {
        let fixture = Fixture::new(coordinator()).await;
        let id = "stale-active";
        let source = fixture.finished_source(id).await;
        let page = fixture
            .journal
            .read_events(AgentSessionEventsParams {
                session: source.scope.clone(),
                after_cursor: None,
                limit: 1,
            })
            .await
            .unwrap();
        assert!(page.has_more);
        let cursor = page.next_cursor.clone();
        talos_store::test_fixtures::acknowledge(&fixture.journal, &page)
            .await
            .unwrap();
        assert_eq!(
            fixture
                .service
                .events
                .event_service()
                .delivery_cursor(id)
                .await
                .unwrap(),
            Some(cursor)
        );
        assert!(fixture
            .journal
            .active_turn_state(id)
            .await
            .unwrap()
            .is_none());
        let locks = tempfile::tempdir().unwrap();
        fixture
            .service
            .set_session_owner(talos_run_control::SessionOwner::new(
                locks.path(),
                talos_error::SessionOwnerKind::Server,
            ));
        fixture.destroy(id, delete).await.unwrap();
        fixture.assert_source_removed(&source, delete).await;
        assert_eq!(fixture.usage(id).await, (1, 5));
    }
}

#[tokio::test]
async fn timeline_reads_do_not_wait_for_pending_settlement_writes() {
    for with_active_turn in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("product.db");
        let storage = Arc::new(SqliteStorage::new(path.to_str().unwrap()).await.unwrap());
        let fixture = Fixture::with_storage(coordinator(), storage.clone()).await;
        let source = fixture.finished_source("pending-timeline-settlement").await;
        fixture.project(&source).await;
        if with_active_turn {
            let AgentExecutionCommand::Run { mut params } = source.command.clone() else {
                unreachable!("the fixture only admits ordinary Turns");
            };
            params.context.turn_id = "active-follow-up".into();
            let identity = params.context.identity();
            params.input = crate::turn::completed_agent_user_input(
                &identity.turn_id,
                "active-input",
                crate::test_support::test_user_input("follow-up work"),
                1_700_000_002,
            )
            .unwrap();
            let events = crate::test_support::canonical_user_admission(
                identity.clone(),
                params.input.clone(),
                1,
                true,
            );
            let mut reducer = agent_protocol::AgentEventReducer::new(identity);
            for event in &events {
                reducer.apply(event.clone()).unwrap();
            }
            fixture
                .journal
                .admit(
                    &source.scope,
                    &AgentExecutionCommand::Run { params },
                    events,
                    &reducer.checkpoint(),
                )
                .await
                .unwrap();
            fixture.project(&source).await;
        }
        let mut writer = storage.pool().acquire().await.unwrap();
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *writer)
            .await
            .unwrap();

        let reads = tokio::time::timeout(Duration::from_secs(2), async {
            let subscription = fixture
                .service
                .open_timeline_subscription(
                    &fixture.actor,
                    talos_types::SubscribeTimelineRequest {
                        session_id: source.identity.session_id.clone(),
                        turn_id: None,
                        since_event_id: None,
                        replay_limit: Some(20),
                        close_when_idle: None,
                        close_on_terminal: None,
                    },
                )
                .await
                .unwrap();
            let history = fixture
                .service
                .recover_timeline(
                    &fixture.actor,
                    talos_types::RecoverTimelineRequest {
                        session_id: source.identity.session_id.clone(),
                        after_event_id: None,
                        replay_limit: Some(20),
                    },
                )
                .await
                .unwrap();
            (subscription.replay, history)
        })
        .await;
        sqlx::query("ROLLBACK").execute(&mut *writer).await.unwrap();
        drop(writer);
        let (replay, history) = reads.expect("Timeline reads waited for settlement writes");
        assert_eq!(replay, history.replay);
        assert!(history.replay.events.iter().any(|event| matches!(
            &event.event,
            talos_agent_api::TimelineEventPayload::Agent(event)
                if matches!(event.payload, CanonicalAgentEventPayload::TurnCompleted(_))
        )));
        assert_eq!(fixture.usage(&source.identity.session_id).await, (1, 5));

        fixture
            .service
            .turns
            .reconcile_worker_events(&source.identity.session_id)
            .await
            .unwrap();
        assert!(fixture
            .service
            .events
            .event_service()
            .pending_worker_settlements(&source.identity.session_id)
            .await
            .unwrap()
            .is_empty());
        assert_eq!(fixture.usage(&source.identity.session_id).await, (1, 5));
        fixture
            .service
            .turns
            .reconcile_worker_events(&source.identity.session_id)
            .await
            .unwrap();
        assert_eq!(fixture.usage(&source.identity.session_id).await, (1, 5));
    }
}

async fn profile_failure_blocks_destruction(delete: bool) {
    let fixture = Fixture::new(coordinator()).await;
    let source = fixture.finished_source("pending-billing").await;
    fixture.project(&source).await;
    let cursor = fixture
        .service
        .events
        .event_service()
        .delivery_cursor(&source.identity.session_id)
        .await
        .unwrap();
    assert!(cursor.is_some());
    let checkpoint = fixture.journal.checkpoint(&source.identity).await.unwrap();
    let source_events = fixture.journal.turn_events(&source.identity).await.unwrap();
    sqlx::query("DELETE FROM turn_usage WHERE session_id='pending-billing'")
        .execute(talos_store::test_fixtures::pool(&fixture.journal))
        .await
        .unwrap();
    sqlx::query("UPDATE execution_events SET usage_pending=1 WHERE session_id='pending-billing' AND settlement_json IS NOT NULL")
        .execute(talos_store::test_fixtures::pool(&fixture.journal)).await.unwrap();
    sqlx::query("CREATE TRIGGER reject_destruction_profile BEFORE INSERT ON turn_usage BEGIN SELECT RAISE(FAIL,'profile-unavailable'); END")
        .execute(talos_store::test_fixtures::pool(&fixture.journal)).await.unwrap();

    fixture
        .destroy(&source.identity.session_id, delete)
        .await
        .expect_err("unsettled billing must protect history");
    assert_eq!(fixture.usage(&source.identity.session_id).await, (0, 0));
    assert_eq!(
        fixture.journal.checkpoint(&source.identity).await.unwrap(),
        checkpoint
    );
    assert_eq!(
        fixture.journal.turn_events(&source.identity).await.unwrap(),
        source_events
    );
    assert!(!fixture
        .journal
        .is_retired(&source.identity.session_id)
        .await
        .unwrap());
    assert_eq!(
        fixture
            .service
            .events
            .event_service()
            .delivery_cursor(&source.identity.session_id)
            .await
            .unwrap(),
        cursor
    );
    assert_eq!(
        fixture
            .service
            .events
            .event_service()
            .pending_worker_settlements(&source.identity.session_id)
            .await
            .unwrap()
            .len(),
        1
    );
    sqlx::query("DROP TRIGGER reject_destruction_profile")
        .execute(talos_store::test_fixtures::pool(&fixture.journal))
        .await
        .unwrap();

    fixture
        .destroy(&source.identity.session_id, delete)
        .await
        .unwrap();
    assert_eq!(fixture.usage(&source.identity.session_id).await, (1, 5));
    fixture.assert_source_removed(&source, delete).await;
    if delete {
        assert!(fixture
            .product
            .get_session_record(&source.identity.session_id)
            .await
            .unwrap()
            .is_none());
    } else {
        assert_eq!(
            fixture
                .service
                .events
                .event_service()
                .history_generation(&source.identity.session_id)
                .await
                .unwrap()
                .unwrap(),
            1
        );
        assert!(fixture
            .service
            .events
            .event_service()
            .delivery_cursor(&source.identity.session_id)
            .await
            .unwrap()
            .is_none());
    }
    fixture
        .service
        .turns
        .reconcile_worker_events(&source.identity.session_id)
        .await
        .unwrap();
    assert_eq!(fixture.usage(&source.identity.session_id).await, (1, 5));
}

#[tokio::test]
async fn clear_preserves_source_and_projection_until_profile_settlement_recovers() {
    profile_failure_blocks_destruction(false).await;
}

#[tokio::test]
async fn delete_preserves_source_and_projection_until_profile_settlement_recovers() {
    profile_failure_blocks_destruction(true).await;
}

#[tokio::test]
async fn destruction_ingests_unseen_worker_terminal_before_clearing_or_deleting() {
    for delete in [false, true] {
        let fixture = Fixture::new(coordinator()).await;
        let source = fixture.finished_source("unseen-terminal").await;
        assert!(fixture
            .service
            .events
            .event_service()
            .delivery_cursor(&source.identity.session_id)
            .await
            .unwrap()
            .is_none());
        fixture
            .destroy(&source.identity.session_id, delete)
            .await
            .unwrap();
        assert_eq!(fixture.usage(&source.identity.session_id).await, (1, 5));
        fixture.assert_source_removed(&source, delete).await;
        fixture
            .service
            .turns
            .reconcile_worker_events(&source.identity.session_id)
            .await
            .unwrap();
        assert_eq!(fixture.usage(&source.identity.session_id).await, (1, 5));
    }
}

#[tokio::test]
async fn policy_changes_do_not_write_server_settings() {
    let fixture = Fixture::new(coordinator()).await;
    let id = "binding-update";
    let source = fixture.finished_source(id).await;
    fixture.project(&source).await;
    let columns: i64 = sqlx::query_scalar("SELECT count(*) FROM pragma_table_info('sessions') WHERE name IN ('conf_json','usage_json','current_directory','message_count','last_activity')")
        .fetch_one(fixture.storage.pool()).await.unwrap();
    assert_eq!(columns, 0);
    let before = fixture
        .product
        .get_session_record(id)
        .await
        .unwrap()
        .unwrap();
    let mode = talos_types::UserPermissionMode::AskForApproval;
    fixture
        .service
        .patch_session(
            &fixture.actor,
            id,
            SessionPatch {
                conf: Some(talos_types::SessionConf {
                    user_permission_mode: Some(mode),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let automation = talos_store::WorkerAutomationStore::new(fixture.journal);
    let (_, committed, _, _) = automation.binding(id).await.unwrap().unwrap();
    assert_eq!(committed.permission_mode, Some(mode));
    let projected = fixture
        .product
        .get_session_record(id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(projected, before);
}

#[tokio::test]
async fn history_pages_replay_worker_messages_at_the_original_product_cursor() {
    let f = Fixture::new(coordinator()).await;
    let id = "history-source";
    f.finished_turn(id, "first", "one").await;
    f.finished_turn(id, "second", "two").await;
    f.service.turns.reconcile_worker_events(id).await.unwrap();
    let indexes:i64=sqlx::query_scalar("SELECT count(*) FROM sqlite_master WHERE name IN ('agent_active_turns','worker_event_projection','worker_projection_cursors')").fetch_one(f.storage.pool()).await.unwrap();
    assert_eq!(indexes, 0);
    let copied_events: i64 = sqlx::query_scalar("SELECT count(*) FROM execution_events")
        .fetch_one(f.storage.pool())
        .await
        .unwrap();
    assert_eq!(copied_events, 0);
    let replay = f
        .service
        .recover_timeline(
            &f.actor,
            talos_types::RecoverTimelineRequest {
                session_id: id.into(),
                after_event_id: None,
                replay_limit: Some(2),
            },
        )
        .await
        .unwrap();
    let next = f
        .service
        .recover_timeline(
            &f.actor,
            talos_types::RecoverTimelineRequest {
                session_id: id.into(),
                after_event_id: Some(replay.replay.next_cursor.unwrap()),
                replay_limit: Some(64),
            },
        )
        .await
        .unwrap();
    let body = serde_json::to_string(&next.replay.events).unwrap();
    assert!(body.contains("committed work") && !body.contains("stale copy"));
    use talos_types::SessionHistorySort::{Asc, Desc};
    let page = |cursor, sort| {
        f.service.get_session_history(
            &f.actor,
            talos_types::SessionHistoryRequest {
                passive: false,
                session_id: id.into(),
                sort: Some(sort),
                cursor,
                limit: Some(1),
            },
        )
    };
    for (sort, expected) in [(Asc, ["first", "second"]), (Desc, ["second", "first"])] {
        let mut cursor = None;
        for turn_id in expected {
            let result = page(cursor, sort).await.unwrap();
            assert_eq!(result.data[0].identity.turn_id, turn_id);
            let body = serde_json::to_string(&result.data).unwrap();
            assert!(body.contains("committed work") && !body.contains("stale copy"));
            cursor = result.next_cursor;
        }
        assert!(cursor.is_none());
    }
}

#[tokio::test]
async fn first_history_page_observes_worker_clear_before_server_acknowledgement() {
    let f = Fixture::new(coordinator()).await;
    let id = "clear-before-ack";
    f.finished_turn(id, "first", "one").await;
    let source = f.finished_turn(id, "second", "two").await;
    let page = |cursor| {
        f.service.get_session_history(
            &f.actor,
            talos_types::SessionHistoryRequest {
                passive: false,
                session_id: id.into(),
                sort: None,
                cursor,
                limit: Some(1),
            },
        )
    };
    let cursor = page(None).await.unwrap().next_cursor.unwrap();
    f.journal.clear(&source.scope, 0).await.unwrap();
    let fresh = page(None).await.unwrap();
    assert!(fresh.data.is_empty());
    assert!(fresh.next_cursor.is_none());
    assert!(fresh.last_stable_event_id.is_none());
    assert!(page(Some(cursor))
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::EventCursorExpired));
}
