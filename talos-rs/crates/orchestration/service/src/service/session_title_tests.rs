//! Product title delivery consumes retained Worker facts, including optional failures.
use super::*;
use talos_storage::Storage;

#[tokio::test]
async fn worker_titles_settle_usage_once_and_keep_failures_or_user_titles_nonblocking() {
    for (outcome, paid, existing_title) in [
        (
            agent_protocol::AgentSessionTitleOutcome::Generated {
                title: "Worker title".into(),
            },
            false,
            false,
        ),
        (
            agent_protocol::AgentSessionTitleOutcome::Generated {
                title: "Worker title".into(),
            },
            true,
            false,
        ),
        (
            agent_protocol::AgentSessionTitleOutcome::Generated {
                title: "Worker title".into(),
            },
            true,
            true,
        ),
        (
            agent_protocol::AgentSessionTitleOutcome::Failed {
                error: TalosError::internal("The title model returned empty text.").to_api_error(),
            },
            true,
            false,
        ),
        (
            agent_protocol::AgentSessionTitleOutcome::Failed {
                error: TalosError::new(
                    talos_error::ErrorCode::ProviderUnavailable,
                    "Title model rejected the request.",
                )
                .to_api_error(),
            },
            false,
            false,
        ),
    ] {
        let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
        let (service, store, journal) = test_application_with_worker_storage(
            TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
            Arc::new(TestAgentCoordinator {}),
            configured_test_config(),
            None,
            storage.clone(),
            Some(Arc::new(Mutex::new(
                crate::test_worker::AdmissionFault::TitleDeliveryBusy(if existing_title {
                    talos_error::ErrorCode::Conflict
                } else {
                    talos_error::ErrorCode::ActiveTurnRunning
                }),
            ))),
        )
        .await;
        let actor = Actor::regular("member-user");
        let session_id = "title-session";
        service
            .create_http_session(&actor, session_id)
            .await
            .unwrap();
        let identity = AgentTurnRef::new(session_id, "turn");
        let message = crate::turn::completed_agent_user_input(
            &identity.turn_id,
            "input",
            crate::test_support::test_user_input("hello"),
            1,
        )
        .unwrap();
        let mut events =
            crate::test_support::canonical_user_admission(identity.clone(), message, 1, true);
        events.push(CanonicalAgentEvent {
            identity: identity.clone(),
            sequence: events.last().unwrap().sequence + 1,
            occurred_at: 2,
            payload: CanonicalAgentEventPayload::TurnCompleted(AgentTurnCompleted {
                stop_reason: talos_agent_api::AgentStopReason::EndTurn,
            }),
        });
        seed_worker_fixture(&service, &store, &journal, events, None).await;
        let scope = journal.session_scope(session_id).await.unwrap().unwrap();
        let usage = TokenUsage {
            input_tokens: 2,
            output_tokens: 1,
            total_tokens: 3,
            ..Default::default()
        };
        journal
            .save_session_title(
                &agent_protocol::AgentSessionTitleParams {
                    session: scope.clone(),
                    identity: identity.clone(),
                    mode: agent_protocol::AgentSessionTitleMode::Generate,
                },
                &agent_protocol::AgentSessionTitleResult {
                    outcome: outcome.clone(),
                    model_usage: paid.then(|| agent_protocol::AgentMemoryModelUsage {
                        request_id: "paid-worker-title".into(),
                        model_ref: talos_types::ModelRef {
                            provider: "target-worker".into(),
                            id: "worker-inner".into(),
                        },
                        usage: usage.clone(),
                        completed_at: 42,
                        timezone: "Asia/Shanghai".into(),
                    }),
                },
            )
            .await
            .unwrap();
        if existing_title {
            journal
                .session_display(
                    &scope.workspace.user_id,
                    agent_protocol::SessionDisplayRequest {
                        session_id: session_id.into(),
                        agent_id: scope.agent_id.clone(),
                        initial_title: "User title".into(),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
        }
        service
            .turns
            .recover_worker_settlements(session_id)
            .await
            .unwrap();
        assert_eq!(
            service
                .events
                .event_service()
                .pending_worker_settlements(session_id)
                .await
                .unwrap()
                .len(),
            1
        );
        if matches!(
            outcome,
            agent_protocol::AgentSessionTitleOutcome::Failed { .. }
        ) {
            let worker_storage = SqliteStorage::new(
                crate::test_worker::worker_database_path(&journal)
                    .to_str()
                    .unwrap(),
            )
            .await
            .unwrap();
            worker_storage
                .execute(
                    "CREATE TRIGGER reject_warning BEFORE INSERT ON timeline
                 WHEN json_extract(NEW.notice_json, '$.notice.content.type') = 'error'
                 BEGIN SELECT RAISE(FAIL,'warning unavailable'); END",
                    &[],
                )
                .await
                .unwrap();
            service
                .turns
                .recover_worker_settlements(session_id)
                .await
                .unwrap_err();
            assert_eq!(
                service
                    .events
                    .event_service()
                    .pending_worker_settlements(session_id)
                    .await
                    .unwrap()
                    .len(),
                1
            );
            worker_storage
                .execute("DROP TRIGGER reject_warning", &[])
                .await
                .unwrap();
        }
        service
            .turns
            .recover_worker_settlements(session_id)
            .await
            .unwrap();
        if let agent_protocol::AgentSessionTitleOutcome::Failed { error } = &outcome {
            let replay = service
                .recover_timeline(
                    &actor,
                    talos_types::RecoverTimelineRequest {
                        session_id: session_id.into(),
                        after_event_id: None,
                        replay_limit: Some(64),
                    },
                )
                .await
                .unwrap();
            let expected = talos_agent_api::SystemNoticeContent::Error(error.clone());
            let matching = replay.replay.events.iter().filter(|n| {
                matches!(
                    &n.event, talos_agent_api::TimelineEventPayload::SystemNotice(notice)
                        if notice.notice.content == expected
                )
            });
            assert_eq!(matching.count(), 1);
        }
        let record = store.get_session_record(session_id).await.unwrap().unwrap();
        let expected_title = if existing_title {
            "User title"
        } else if matches!(
            outcome,
            agent_protocol::AgentSessionTitleOutcome::Generated { .. }
        ) {
            "Worker title"
        } else {
            talos_types::DEFAULT_SESSION_TITLE
        };
        assert_eq!(
            service.get_session(&actor, &record.id).await.unwrap().title,
            expected_title
        );
        let profile = service.read_profile(&actor).await.unwrap();
        assert_eq!(
            profile.usage,
            if paid { usage } else { TokenUsage::default() }
        );
        assert!(service
            .events
            .event_service()
            .pending_worker_settlements(session_id)
            .await
            .unwrap()
            .is_empty());
    }
}
