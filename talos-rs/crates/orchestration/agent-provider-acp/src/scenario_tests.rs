use super::*;
use futures_util::FutureExt;
use talos_agent_api::*;
use talos_types::*;

#[tokio::test]
async fn snapshots_plans_notices_compaction_and_vendor_usage_survive_foreground_completion() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(WorkerExecutionStore::open(&dir.path().join("worker.sqlite")).await.unwrap());
        let worker = harness::<2>(dir.path(), store);
        let request = params(dir.path(), "presentation");
        let scope = request.context.session.clone();
        run(&worker, request).await;
        assert_eq!(persisted_texts(&worker, scope.clone()).await, ["replacement!"]);
        let event = worker.read_session_activity(scope).await.unwrap().unwrap();
        let presentation = event.activity.presentation;
        assert_eq!(presentation.plans.len(), 1);
        assert_eq!(presentation.plans[0].plan_id, "p");
        assert!(matches!(&presentation.plans[0].content, AgentSessionPlanContent::Items(entries) if entries[0].status == AgentSessionPlanStatus::Completed));
        let usage = presentation.usage.unwrap();
        assert_eq!((usage.used, usage.size), (Some(u64::MAX), Some(u64::MAX)));
        assert_eq!(usage.cost.unwrap().amount, 0.125);
        let tokens = usage.tokens.unwrap();
        assert_eq!(tokens.total_tokens, Some(u64::MAX));
        assert_eq!(tokens.thought_tokens, None);
        assert_eq!(presentation.notices[0].severity, AgentSessionNoticeSeverity::Warning);
        assert_eq!(presentation.compactions[0].status, AgentSessionCompactionStatus::Completed);
        assert_eq!(presentation.compactions[0].summary, [TalosContentItem::Text { text:"kept".into() }, TalosContentItem::Text { text:" summary".into() }]);
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    }).await.unwrap();
}

#[tokio::test]
async fn typed_concurrent_form_and_url_requests_preserve_values_and_completion() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
                .await
                .unwrap(),
        );
        let worker = harness::<2>(dir.path(), store);
        let request = params(dir.path(), "elicitation");
        let scope = request.context.session.clone();
        let mut execution = worker.start(request).await.unwrap();
        execution.admission.permit.consume().await.unwrap();
        let event = loop {
            if let Some(event) = worker.read_session_activity(scope.clone()).await.unwrap() {
                if event.activity.pending_actions.len() == 2 {
                    break event;
                }
            }
            tokio::task::yield_now().await;
        };
        let form = event
            .activity
            .pending_actions
            .iter()
            .find(|action| matches!(action.params, UserActionParams::ExternalForm(_)))
            .unwrap();
        let url = event
            .activity
            .pending_actions
            .iter()
            .find(|action| matches!(action.params, UserActionParams::ExternalUrl(_)))
            .unwrap();
        worker
            .respond_session_activity(
                scope.clone(),
                event.cursor.generation,
                url.action_id.clone(),
                UserActionResponse::ExternalUrl(ExternalUrlResponse::Accept),
            )
            .await
            .unwrap();
        loop {
            let current = worker
                .read_session_activity(scope.clone())
                .await
                .unwrap()
                .unwrap();
            if current.activity.pending_actions.iter().any(|action| {
                action.action_id == url.action_id && action.state == UserActionState::Resolved
            }) {
                break;
            }
            tokio::task::yield_now().await;
        }
        let values = std::collections::BTreeMap::from([
            ("count".into(), ExternalFormValue::Integer(i64::MAX)),
            ("enabled".into(), ExternalFormValue::Boolean(false)),
            (
                "choice".into(),
                ExternalFormValue::MultiSelect(vec!["b".into()]),
            ),
        ]);
        worker
            .respond_session_activity(
                scope.clone(),
                event.cursor.generation,
                form.action_id.clone(),
                UserActionResponse::ExternalForm(ExternalFormResponse::Accept { content: values }),
            )
            .await
            .unwrap();
        while execution.events.recv().await.is_some() {}
        assert!(matches!(
            execution.settlement.recv().await.unwrap(),
            AgentRunSettlement::Finished { result: Ok(()), .. }
        ));
        assert_eq!(
            persisted_texts(&worker, scope).await,
            ["hello form accepted"]
        );
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn remote_request_cancellation_dismisses_only_its_pending_action() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
                .await
                .unwrap(),
        );
        let worker = harness::<2>(dir.path(), store);
        let request = params(dir.path(), "request-cancel");
        let scope = request.context.session.clone();
        run(&worker, request).await;
        let event = worker.read_session_activity(scope).await.unwrap().unwrap();
        assert_eq!(
            event.activity.pending_actions[0].state,
            UserActionState::Cancelled
        );
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn native_child_messages_and_independent_entities_keep_their_session_namespace() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(WorkerExecutionStore::open(&dir.path().join("worker.sqlite")).await.unwrap());
        let worker = harness::<2>(dir.path(), store);
        let request = params(dir.path(), "native-child");
        let scope = request.context.session.clone();
        run(&worker, request).await;
        let event = worker.read_session_activity(scope.clone()).await.unwrap().unwrap();
        let child = &event.activity.children[0];
        assert!(!child.cancellable);
        assert!(matches!(&child.messages[0].blocks[0], AgentMessageBlockContent::AssistantText(text) if text.text == "child replacement!"));
        assert_eq!(event.activity.children[1].parent_session_id.as_deref(), Some("child-1"));
        assert!(event.activity.tools.is_empty());
        for target in [AgentActivityTarget::ToolCall {scope:AgentActivityScope::Child {session_id:"child-1".into()},tool_call_id:"same-id".into()}, AgentActivityTarget::Terminal {scope:AgentActivityScope::Child {session_id:"child-1".into()},terminal_id:"same-id".into()}] {
            worker.cancel_session_activity(scope.clone(), event.cursor.generation, target).await.unwrap();
        }
        loop {
            let current = worker.read_session_activity(scope.clone()).await.unwrap().unwrap();
            let child = &current.activity.children[0];
            if child.tools[0].status == AgentSessionToolStatus::Cancelled && child.terminals[0].exit_status.is_some() { break; }
            tokio::task::yield_now().await;
        }
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    }).await.unwrap();
}

struct FileReader;
impl talos_agent::AttachmentReader for FileReader {
    fn read<'a>(
        &'a self,
        scope: &'a talos_agent::TurnFileScope,
        ids: &'a [String],
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = talos_agent::AgentResult<Vec<talos_agent::ResolvedAttachment>>,
                > + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            assert_eq!(scope.owner_user_id, "user");
            Ok(ids
                .iter()
                .map(|id| {
                    let (media, bytes) = match id.as_str() {
                        "text" => ("text/plain", b"complete file\n".to_vec()),
                        "blob" => ("application/octet-stream", vec![255, 0]),
                        "image" => ("image/png", vec![137, 80]),
                        _ => panic!("Unexpected file"),
                    };
                    talos_agent::ResolvedAttachment {
                        file_id: id.clone(),
                        filename: format!("{id}.dat"),
                        media_type: media.into(),
                        size_bytes: bytes.len() as u64,
                        bytes: bytes.into(),
                    }
                })
                .collect())
        })
    }
}

#[tokio::test]
async fn negotiated_rich_input_and_skill_reach_the_stdio_peer_without_loss() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace/skill/SKILL.md");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "Selected host skill").unwrap();
        let store = Arc::new(
            WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
                .await
                .unwrap(),
        );
        let worker = LocalExecutionHarness::new(
            create_agent_harness(
                "mock".into(),
                AcpProvider::<Mock<3>>::new(dir.path().join("acp"))
                    .with_attachment_reader(Arc::new(FileReader)),
                store.clone(),
            ),
            store,
        );
        let mut request = params(dir.path(), "rich");
        let contents = [
            AgentUserContent::SkillSelection {
                name: "Talos label".into(),
                path: path.to_string_lossy().into_owned(),
            },
            AgentUserContent::Text {
                text: "rich".into(),
            },
            AgentUserContent::File {
                file_id: "text".into(),
            },
            AgentUserContent::File {
                file_id: "blob".into(),
            },
            AgentUserContent::File {
                file_id: "image".into(),
            },
            AgentUserContent::Audio {
                source: AgentMediaSource::InlineBase64 {
                    data: "AQI=".into(),
                },
                mime_type: Some("audio/wav".into()),
            },
        ];
        let template = request.input.blocks[0].clone();
        request.input.blocks = contents
            .into_iter()
            .enumerate()
            .map(|(index, content)| AgentMessageBlock {
                block_id: format!("input-{index}"),
                content: AgentMessageBlockContent::UserContent(content),
                ..template.clone()
            })
            .collect();
        let scope = request.context.session.clone();
        run(&worker, request).await;
        assert_eq!(
            persisted_texts(&worker, scope).await,
            ["hello rich accepted"]
        );
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn startup_operation_interaction_is_reachable_before_the_session_handshake_finishes() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(WorkerExecutionStore::open(&dir.path().join("worker.sqlite")).await.unwrap());
        let worker = harness::<4>(dir.path(), store);
        let request = params(dir.path(),"startup");
        let scope = request.context.session.clone();
        let mut execution = worker.start(request).await.unwrap();
        execution.admission.permit.consume().await.unwrap();
        let event = loop {
            if let Some(event) = worker.read_session_activity(scope.clone()).await.unwrap() {
                if !event.activity.pending_actions.is_empty() { break event; }
            }
            tokio::task::yield_now().await;
        };
        let action = &event.activity.pending_actions[0];
        assert!(matches!(&action.params, UserActionParams::ExternalUrl(params) if matches!(params.scope,ExternalInteractionScope::Operation{..})));
        worker.respond_session_activity(scope.clone(),event.cursor.generation,action.action_id.clone(),UserActionResponse::ExternalUrl(ExternalUrlResponse::Accept)).await.unwrap();
        while execution.events.recv().await.is_some() {}
        assert!(matches!(execution.settlement.recv().await.unwrap(),AgentRunSettlement::Finished {result:Ok(()),..}));
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    }).await.unwrap();
}

#[tokio::test]
async fn official_mcp_bridge_runs_host_question_and_revokes_tools_after_foreground_idle() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(WorkerExecutionStore::open(&dir.path().join("worker.sqlite")).await.unwrap());
        let registry = Arc::new(talos_tools::ToolRegistry::new());
        registry.register(Arc::new(talos_tools::AskUserQuestionTool));
        let resolver:crate::AcpResourceResolver=Arc::new(move |context| {
            let tool_context=registry.build_context(context.session.session_id.clone(),context.session.workspace.user_id.clone(),None).with_turn_id(context.turn_id.clone());
            let registry = registry.clone();
            Box::pin(async move { Ok(crate::AcpToolResources::new(registry,tool_context,Arc::new(||Ok(())))) })
        });
        let worker=LocalExecutionHarness::new(create_agent_harness("mock".into(),AcpProvider::<Mock<5>>::new(dir.path().join("acp")).with_resource_resolver(resolver),store.clone()),store);
        let request=params(dir.path(),"mcp");
        let scope=request.context.session.clone();
        let mut execution=worker.start(request).await.unwrap();
        execution.admission.permit.consume().await.unwrap();
        let mut settlement=Box::pin(execution.settlement.recv());
        let event=loop {
            if let Some(event)=worker.read_session_activity(scope.clone()).await.unwrap() {
                if !event.activity.pending_actions.is_empty() {break event;}
            }
            if let Some(settlement)=settlement.as_mut().now_or_never() {panic!("MCP settled before requesting a host answer: {settlement:?}");}
            tokio::task::yield_now().await;
        };
        let action=&event.activity.pending_actions[0];
        assert_ne!(action.call_id,"native-host-call");
        assert!(matches!(action.external_scope.as_deref(),Some(ExternalInteractionScope::Session {session_id,tool_call_id:Some(call_id)}) if session_id=="mock-session" && call_id=="native-host-call"));
        assert!(matches!(action.params,UserActionParams::Question(_)));
        worker.respond_session_activity(scope.clone(),event.cursor.generation,action.action_id.clone(),UserActionResponse::Question(QuestionAnswer::SelectedOption {option_id:"b".into()})).await.unwrap();
        while execution.events.recv().await.is_some() {}
        assert!(matches!(settlement.await.unwrap(),AgentRunSettlement::Finished {result:Ok(()),..}));
        loop {
            let current=worker.read_session_activity(scope.clone()).await.unwrap().unwrap();
            if current.activity.presentation.notices.iter().any(|notice|notice.title=="Host tools unavailable after foreground idle") {break;}
            tokio::task::yield_now().await;
        }
        assert_eq!(persisted_texts(&worker,scope).await,["hello host question answered"]);
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    }).await.unwrap();
}

#[tokio::test]
async fn cancelling_foreground_keeps_reported_background_alive_and_individually_controllable() {
    tokio::time::timeout(Duration::from_secs(15),async {
        let dir=tempfile::tempdir().unwrap();
        let store=Arc::new(WorkerExecutionStore::open(&dir.path().join("worker.sqlite")).await.unwrap());
        let worker=harness::<2>(dir.path(),store);
        let request=params(dir.path(),"cancel-background");
        let scope=request.context.session.clone();
        let turn_id=request.context.turn_id.clone();
        let mut execution=worker.start(request).await.unwrap();
        execution.admission.permit.consume().await.unwrap();
        loop {
            if worker.read_session_activity(scope.clone()).await.unwrap().is_some_and(|event|event.activity.background.as_ref().is_some_and(|work|work.len()==3)) {break;}
            tokio::task::yield_now().await;
        }
        worker.interrupt(AgentInterruptParams {agent_id:"mock".into(),identity:talos_agent_api::AgentTurnRef::new(&scope.session_id,&turn_id)}).await.unwrap();
        while execution.events.recv().await.is_some() {}
        assert!(matches!(execution.settlement.recv().await.unwrap(),AgentRunSettlement::Finished {result:Err(ref error),..} if error.is_code(talos_error::ErrorCode::Cancelled)));
        let event=loop {
            let event=worker.read_session_activity(scope.clone()).await.unwrap().unwrap();
            if event.activity.terminals[0].output.ends_with(b"!") {break event;}
            tokio::task::yield_now().await;
        };
        assert_eq!(event.activity.background.as_ref().unwrap().len(),3);
        assert!(event.activity.terminals[0].exit_status.is_none());
        worker.cancel_session_activity(scope.clone(),event.cursor.generation,AgentActivityTarget::Terminal {scope:AgentActivityScope::Root,terminal_id:"terminal-1".into()}).await.unwrap();
        loop {
            let event=worker.read_session_activity(scope.clone()).await.unwrap().unwrap();
            if event.activity.terminals[0].exit_status.is_some() && event.activity.background.as_ref().is_some_and(|work|work.len()==2) {break;}
            tokio::task::yield_now().await;
        }
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    }).await.unwrap();
}

#[tokio::test]
async fn idle_root_text_and_thought_replacements_survive_worker_journal_reopen() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("worker.sqlite");
        let store = Arc::new(WorkerExecutionStore::open(&database).await.unwrap());
        let worker = harness::<2>(dir.path(), store);
        let request = params(dir.path(), "idle-root");
        let scope = request.context.session.clone();
        run(&worker, request).await;
        loop {
            let event = worker
                .read_session_activity(scope.clone())
                .await
                .unwrap()
                .unwrap();
            if event
                .activity
                .presentation
                .notices
                .iter()
                .any(|notice| notice.title == "Idle root updates committed")
            {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(
            persisted_texts(&worker, scope.clone()).await,
            ["foreground"]
        );
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
        let reopened = WorkerExecutionStore::open(&database).await.unwrap();
        let retained = reopened.activity_snapshot(&scope).await.unwrap().unwrap();
        assert_eq!(retained.activity.foreground, AgentForegroundState::Idle);
        for (kind, expected) in [
            (AgentSessionMessageKind::Assistant, "complete result"),
            (AgentSessionMessageKind::Reasoning, "retained reasoning"),
        ] {
            let message = retained
                .activity
                .messages
                .iter()
                .find(|message| message.message_id == "background-answer" && message.kind == kind)
                .unwrap();
            let text = match &message.blocks[0] {
                AgentMessageBlockContent::AssistantText(text) => &text.text,
                AgentMessageBlockContent::Reasoning(text) => &text.text,
                _ => panic!("Expected retained session text"),
            };
            assert_eq!(text, expected);
        }
        assert!(retained
            .activity
            .messages
            .iter()
            .find(|message| message.message_id == "cleared-thought")
            .unwrap()
            .blocks
            .is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn old_background_entities_cannot_borrow_the_next_turns_official_mcp_resources() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
                .await
                .unwrap(),
        );
        let registry = Arc::new(talos_tools::ToolRegistry::new());
        registry.register(Arc::new(talos_tools::AskUserQuestionTool));
        let resolver: crate::AcpResourceResolver = Arc::new(move |context| {
            let tool_context = registry
                .build_context(
                    context.session.session_id.clone(),
                    context.session.workspace.user_id.clone(),
                    None,
                )
                .with_turn_id(context.turn_id.clone());
            let registry = registry.clone();
            Box::pin(async move {
                Ok(crate::AcpToolResources::new(
                    registry,
                    tool_context,
                    Arc::new(|| Ok(())),
                ))
            })
        });
        let worker = LocalExecutionHarness::new(
            create_agent_harness(
                "mock".into(),
                AcpProvider::<Mock<5>>::new(dir.path().join("acp"))
                    .with_resource_resolver(resolver),
                store.clone(),
            ),
            store,
        );
        let first = params(dir.path(), "ownership-a");
        let scope = first.context.session.clone();
        run(&worker, first).await;
        let mut execution = worker
            .start(params(dir.path(), "ownership-b"))
            .await
            .unwrap();
        execution.admission.permit.consume().await.unwrap();
        let event = loop {
            let event = worker
                .read_session_activity(scope.clone())
                .await
                .unwrap()
                .unwrap();
            if !event.activity.pending_actions.is_empty() {
                break event;
            }
            tokio::task::yield_now().await;
        };
        let action = &event.activity.pending_actions[0];
        assert!(matches!(
            action.external_scope.as_deref(),
            Some(ExternalInteractionScope::Session {
                session_id,
                tool_call_id: Some(tool_call_id),
            }) if session_id == "mock-session" && tool_call_id == "new-root"
        ));
        worker
            .respond_session_activity(
                scope.clone(),
                event.cursor.generation,
                action.action_id.clone(),
                UserActionResponse::Question(QuestionAnswer::SelectedOption {
                    option_id: "b".into(),
                }),
            )
            .await
            .unwrap();
        while execution.events.recv().await.is_some() {}
        assert!(matches!(
            execution.settlement.recv().await.unwrap(),
            AgentRunSettlement::Finished { result: Ok(()), .. }
        ));
        assert_eq!(
            persisted_texts(&worker, scope.clone()).await,
            ["turn A", "new invocation accepted"]
        );
        let retained = worker.read_session_activity(scope).await.unwrap().unwrap();
        let old = retained
            .activity
            .tools
            .iter()
            .find(|tool| tool.tool_call_id == "old-root")
            .unwrap();
        assert_eq!(old.status, AgentSessionToolStatus::Completed);
        assert!(matches!(
            &old.result.as_ref().unwrap().content[0],
            TalosContentItem::Text { text } if text == "late old tool result"
        ));
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    })
    .await
    .unwrap();
}

#[derive(Default)]
struct BlockedLiveReader {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

impl talos_agent::AttachmentReader for BlockedLiveReader {
    fn read<'a>(
        &'a self,
        scope: &'a talos_agent::TurnFileScope,
        ids: &'a [String],
    ) -> talos_agent::AgentFuture<'a, talos_agent::AgentResult<Vec<talos_agent::ResolvedAttachment>>>
    {
        Box::pin(async move {
            assert_eq!(scope.owner_user_id, "user");
            assert_eq!(ids, &["delayed-attachment"]);
            self.entered.notify_one();
            self.release.notified().await;
            Ok(vec![talos_agent::ResolvedAttachment {
                file_id: "delayed-attachment".into(),
                filename: "delayed.txt".into(),
                media_type: "text/plain".into(),
                size_bytes: 7,
                bytes: b"delayed".to_vec().into(),
            }])
        })
    }
}

#[tokio::test]
async fn cancelled_live_attachment_input_never_reaches_the_peer_after_materialization() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
                .await
                .unwrap(),
        );
        let reader = Arc::new(BlockedLiveReader::default());
        let worker = create_agent_harness(
            "mock".into(),
            AcpProvider::<Mock<3>>::new(dir.path().join("acp"))
                .with_attachment_reader(reader.clone()),
            store.clone(),
        );
        let request = params(dir.path(), "blocked-live");
        let scope = request.context.session.clone();
        store.clear(&scope).await.unwrap();
        let mut execution = worker.start(request.clone()).await.unwrap();
        execution.admission.permit.consume().await.unwrap();
        let mut started = false;
        while let Some(event) = execution.events.recv().await {
            if matches!(event.payload, AgentEventPayload::MessageBlockStarted(event)
                if matches!(event.block.content, AgentMessageBlockContent::AssistantText(_)))
            {
                started = true;
                break;
            }
        }
        assert!(started, "Provider must start before submitting live input");
        let mut input = params(dir.path(), "blocked-live-input").input;
        input.turn_id = request.context.turn_id.clone();
        input.blocks.push(AgentMessageBlock {
            block_id: "delayed-file".into(),
            content: AgentMessageBlockContent::UserContent(AgentUserContent::File {
                file_id: "delayed-attachment".into(),
            }),
            ..input.blocks[0].clone()
        });
        let admitted = worker
            .submit_input(agent_protocol::AgentInputParams {
                command: None,
                agent_id: "mock".into(),
                identity: request.context.identity(),
                input,
            })
            .await
            .unwrap();
        let delivery = tokio::spawn(async move { admitted.permit.consume().await });
        reader.entered.notified().await;
        worker
            .interrupt(AgentInterruptParams {
                agent_id: "mock".into(),
                identity: request.context.identity(),
            })
            .await
            .unwrap();
        loop {
            let current = store.activity_snapshot(&scope).await.unwrap().unwrap();
            if current
                .activity
                .presentation
                .notices
                .iter()
                .any(|notice| notice.title == "Blocked live cancellation received")
            {
                break;
            }
            tokio::task::yield_now().await;
        }
        reader.release.notify_one();
        assert!(delivery
            .await
            .unwrap()
            .unwrap_err()
            .is_code(talos_error::ErrorCode::Cancelled));
        while execution.events.recv().await.is_some() {}
        let settled = execution.settlement.recv().await.unwrap();
        assert!(
            matches!(
                &settled,
                AgentRunSettlement::Finished { result: Err(error), .. }
                    if error.is_code(talos_error::ErrorCode::Cancelled)
            ),
            "{settled:?}"
        );
        let mut next = worker
            .start(params(dir.path(), "blocked-live-check"))
            .await
            .unwrap();
        next.admission.permit.consume().await.unwrap();
        let mut answers = Vec::new();
        while let Some(event) = next.events.recv().await {
            if let AgentEventPayload::MessageBlockCompleted(event) = event.payload {
                if let AgentMessageBlockContent::AssistantText(text) = event.block.content {
                    answers.push(text.text);
                }
            }
        }
        assert!(matches!(
            next.settlement.recv().await.unwrap(),
            AgentRunSettlement::Finished { result: Ok(()), .. }
        ));
        assert_eq!(answers, ["No cancelled input reached peer"]);
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_cancelled_prompts_late_ack_cannot_fail_or_acknowledge_the_next_prompt() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
                .await
                .unwrap(),
        );
        let worker = harness::<2>(dir.path(), store);
        let request = params(dir.path(), "late-ack-a");
        let scope = request.context.session.clone();
        let mut first = worker.start(request.clone()).await.unwrap();
        first.admission.permit.consume().await.unwrap();
        while let Some(event) = first.events.recv().await {
            if matches!(event.payload, AgentEventPayload::MessageBlockStarted(_)) {
                break;
            }
        }
        worker
            .interrupt(AgentInterruptParams {
                agent_id: "mock".into(),
                identity: request.context.identity(),
            })
            .await
            .unwrap();
        while first.events.recv().await.is_some() {}
        assert!(matches!(
            first.settlement.recv().await.unwrap(),
            AgentRunSettlement::Finished { result: Err(error), .. }
                if error.is_code(talos_error::ErrorCode::Cancelled)
        ));
        let mut second = worker
            .start(params(dir.path(), "late-ack-b"))
            .await
            .unwrap();
        second.admission.permit.consume().await.unwrap();
        let mut settlement = Box::pin(second.settlement.recv());
        let event = loop {
            assert!(
                settlement.as_mut().now_or_never().is_none(),
                "A late acknowledgement settled B before its own acknowledgement"
            );
            let event = worker
                .read_session_activity(scope.clone())
                .await
                .unwrap()
                .unwrap();
            if event.activity.pending_actions.iter().any(|action| {
                matches!(&action.params, UserActionParams::ExternalPermission(params)
                    if params.title == "Release B acknowledgement")
            }) {
                break event;
            }
            tokio::task::yield_now().await;
        };
        let action = event
            .activity
            .pending_actions
            .iter()
            .find(|action| action.state == UserActionState::Pending)
            .unwrap();
        assert!(settlement.as_mut().now_or_never().is_none());
        worker
            .respond_session_activity(
                scope.clone(),
                event.cursor.generation,
                action.action_id.clone(),
                UserActionResponse::ExternalPermission(
                    ExternalPermissionResponse::SelectedOption {
                        option_id: "allow".into(),
                    },
                ),
            )
            .await
            .unwrap();
        while second.events.recv().await.is_some() {}
        assert!(matches!(
            settlement.await.unwrap(),
            AgentRunSettlement::Finished { result: Ok(()), .. }
        ));
        assert_eq!(
            persisted_texts(&worker, scope).await,
            [
                "A awaiting acknowledgement",
                "B awaiting its own acknowledgement"
            ]
        );
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_v1_cancellation_timeout_reloads_the_saved_session_before_the_next_prompt() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
                .await
                .unwrap(),
        );
        let worker = harness::<1>(dir.path(), store);
        let request = params(dir.path(), "v1-cancel-timeout");
        let scope = request.context.session.clone();
        let mut first = worker.start(request.clone()).await.unwrap();
        first.admission.permit.consume().await.unwrap();
        while let Some(event) = first.events.recv().await {
            if matches!(event.payload, AgentEventPayload::MessageBlockStarted(_)) {
                break;
            }
        }
        worker
            .interrupt(AgentInterruptParams {
                agent_id: "mock".into(),
                identity: request.context.identity(),
            })
            .await
            .unwrap();
        while first.events.recv().await.is_some() {}
        assert!(matches!(
            first.settlement.recv().await.unwrap(),
            AgentRunSettlement::Finished { result: Err(error), .. }
                if error.is_code(talos_error::ErrorCode::Cancelled)
        ));
        run(&worker, params(dir.path(), "v1-after-timeout")).await;
        assert_eq!(
            persisted_texts(&worker, scope).await,
            [
                "V1 waiting for cancellation",
                "Reloaded after cancellation timeout"
            ]
        );
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn idle_transport_eof_reconnects_from_the_saved_binding_without_resubmitting_the_old_prompt()
{
    tokio::time::timeout(Duration::from_secs(20), async {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
                .await
                .unwrap(),
        );
        let worker = harness::<2>(dir.path(), store);
        let request = params(dir.path(), "idle-eof");
        let scope = request.context.session.clone();
        run(&worker, request).await;
        loop {
            if worker
                .read_session_activity(scope.clone())
                .await
                .unwrap()
                .is_some_and(|event| {
                    event.activity.connection == AgentSessionConnectionState::Disconnected
                })
            {
                break;
            }
            tokio::task::yield_now().await;
        }
        run(&worker, params(dir.path(), "after-eof")).await;
        assert_eq!(
            persisted_texts(&worker, scope).await,
            ["hello world", "hello again"]
        );
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn recovered_foreground_can_be_cancelled_without_a_live_talos_turn_or_stopping_background() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(WorkerExecutionStore::open(&dir.path().join("worker.sqlite")).await.unwrap());
        let worker = harness::<2>(dir.path(), store);
        let scope = params(dir.path(), "lose-foreground-transport").context.session;
        for (text, code) in [
            ("lose-foreground-transport", talos_error::ErrorCode::ProviderUnavailable),
            ("attempt-during-recovery", talos_error::ErrorCode::Conflict),
        ] {
            let mut execution = worker.start(params(dir.path(), text)).await.unwrap();
            execution.admission.permit.consume().await.unwrap();
            while execution.events.recv().await.is_some() {}
            let result = execution.settlement.recv().await.unwrap();
            assert!(matches!(&result, AgentRunSettlement::Finished { result: Err(error), .. } if error.is_code(code)), "{result:?}");
        }
        let snapshot = worker.read_session_activity(scope.clone()).await.unwrap().unwrap();
        assert_eq!(snapshot.activity.foreground, AgentForegroundState::Running);
        assert_eq!(snapshot.activity.connection, AgentSessionConnectionState::Connected);
        let before = worker.read_session_events(AgentSessionEventsParams { session: scope.clone(), after_cursor: None, limit: 256 }).await.unwrap();
        worker.cancel_session_activity(scope.clone(), snapshot.cursor.generation, AgentActivityTarget::Foreground).await.unwrap();
        let stopped = loop {
            let current = worker.read_session_activity(scope.clone()).await.unwrap().unwrap();
            if current.activity.foreground == AgentForegroundState::Idle {
                break current;
            }
            tokio::task::yield_now().await;
        };
        assert_eq!(stopped.activity.background, Some(vec![AgentBackgroundWork::Terminal { terminal_id: "survivor".into() }]));
        assert_eq!(stopped.activity.terminals[0].output, b"alive");
        assert_eq!(stopped.activity.terminals[0].exit_status, None);
        let after = worker.read_session_events(AgentSessionEventsParams { session: scope.clone(), after_cursor: None, limit: 256 }).await.unwrap();
        assert_eq!(before.events, after.events);
        run(&worker, params(dir.path(), "after-recovered-cancel")).await;
        assert_eq!(persisted_texts(&worker, scope).await, ["Agent foreground continues remotely", "Recovered foreground cancelled"]);
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    }).await.unwrap();
}

async fn media_output<const VERSION: u8>() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
            .await
            .unwrap(),
    );
    let files = Arc::new(crate::output::tests::Store::default());
    let worker = LocalExecutionHarness::new(
        create_agent_harness(
            "mock".into(),
            AcpProvider::<Mock<VERSION>>::new(dir.path().join("acp"))
                .with_output_store(files.clone()),
            store.clone(),
        ),
        store,
    );
    let request = params(dir.path(), "media-output");
    let scope = request.context.session.clone();
    run(&worker, request).await;
    let page = worker
        .read_session_events(AgentSessionEventsParams {
            session: scope.clone(),
            after_cursor: None,
            limit: 256,
        })
        .await
        .unwrap();
    assert!(page.events.iter().any(|event|matches!(&event.event.payload,AgentEventPayload::MessageBlockCompleted(event) if matches!(&event.block.content,AgentMessageBlockContent::ToolResult(result) if result.content.iter().any(|item|matches!(item,TalosContentItem::Image {..})) && result.content.iter().any(|item|matches!(item,TalosContentItem::File {..})) && result.content.iter().any(|item|matches!(item,TalosContentItem::Json { value } if serde_json::to_value(value).unwrap()==serde_json::json!({"kept":true})))))));
    assert!(page.events.iter().any(|event| matches!(&event.event.payload,
        AgentEventPayload::MessageBlockCompleted(event) if matches!(&event.block.content,
            AgentMessageBlockContent::ToolCall(call) if matches!(&call.arguments,
                AgentToolCallArguments::Complete { value } if serde_json::to_value(value).unwrap()==serde_json::json!({"late":"input"}))))));
    if VERSION == 1 {
        assert!(page.events.iter().any(|event|matches!(&event.event.payload,AgentEventPayload::MessageBlockCompleted(event) if matches!(&event.block.content,AgentMessageBlockContent::Attachment(file) if file.mime_type=="image/png"))));
    } else {
        let snapshot = worker.read_session_activity(scope).await.unwrap().unwrap();
        let media = snapshot
            .activity
            .messages
            .iter()
            .find(|message| message.message_id == "media")
            .unwrap();
        assert!(
            matches!(&media.blocks[0],AgentMessageBlockContent::Attachment(file) if file.file_id=="file-1")
        );
        assert!(!serde_json::to_string(&snapshot).unwrap().contains("AQI="));
    }
    {
        let stored = files.0.lock().unwrap();
        assert!(stored.iter().all(
            |(user, file)| user == "user" && file.purpose == ToolOutputFilePurpose::AgentOutput
        ));
        assert!(stored.iter().any(|(_, file)| file.mime_type.as_deref()
            == Some("application/octet-stream")
            && file.bytes.as_ref() == [255, 0]));
    }
    worker.shutdown(Duration::from_secs(5)).await.unwrap();
}
#[tokio::test]
async fn v1_tool_and_agent_media_are_managed_files_instead_of_discarded_content() {
    tokio::time::timeout(Duration::from_secs(20), media_output::<1>())
        .await
        .unwrap();
}
#[tokio::test]
async fn v2_tool_media_and_authoritative_agent_replacements_preserve_managed_file_identity() {
    tokio::time::timeout(Duration::from_secs(20), media_output::<2>())
        .await
        .unwrap();
}

const SHARED_CONTEXT: &str =
    "Shared AGENTS guidance\nShared memory context\nInstalled skill catalog";

fn trusted_source() -> crate::AcpTrustedContextSource {
    Arc::new(|context| {
        Box::pin(async move {
            let workspace = context.session.workspace.root;
            let cwd = context
                .working_directory
                .expect("Trusted context fixture uses project cwd");
            let skills = workspace.parent().unwrap().join("plugin-skills");
            Ok(crate::AcpTrustedContext {
                system_prompt_append: Some(SHARED_CONTEXT.into()),
                additional_directories: vec![workspace.clone(), cwd, skills, workspace],
            })
        })
    })
}
fn trusted_harness<const VERSION: u8>(
    dir: &Path,
    store: Arc<WorkerExecutionStore>,
    source: crate::AcpTrustedContextSource,
) -> LocalExecutionHarness {
    LocalExecutionHarness::new(
        create_agent_harness(
            "mock".into(),
            AcpProvider::<Mock<VERSION>>::new(dir.join("acp")).with_trusted_context_source(source),
            store.clone(),
        ),
        store,
    )
}
fn trusted_request(dir: &Path, text: &str) -> AgentRunParams {
    let mut request = params(dir, text);
    let cwd = request.context.session.workspace.root.join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(dir.join("plugin-skills")).unwrap();
    request.context.working_directory = Some(cwd);
    request
}
#[tokio::test]
async fn trusted_context_reaches_mock_stdio_new_and_resumed_sessions_without_losing_fields() {
    assert_trusted_context_setup::<6>("session/resume").await;
}

#[tokio::test]
async fn trusted_context_reaches_v1_advertised_new_and_loaded_sessions_without_losing_fields() {
    assert_trusted_context_setup::<9>("session/load").await;
}

async fn assert_trusted_context_setup<const VERSION: u8>(resumed_method: &str) {
    tokio::time::timeout(Duration::from_secs(20), async {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
                .await
                .unwrap(),
        );
        let worker = trusted_harness::<VERSION>(dir.path(), store.clone(), trusted_source());
        let first = trusted_request(dir.path(), "trusted-new");
        let scope = first.context.session.clone();
        run(&worker, first).await;
        assert_eq!(
            persisted_texts(&worker, scope.clone()).await,
            ["Trusted setup accepted: session/new"]
        );
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
        let resumed = trusted_harness::<VERSION>(dir.path(), store, trusted_source());
        run(&resumed, trusted_request(dir.path(), "trusted-resume")).await;
        assert_eq!(
            persisted_texts(&resumed, scope).await,
            [
                "Trusted setup accepted: session/new",
                &format!("Trusted setup accepted: {resumed_method}")
            ]
        );
        resumed.shutdown(Duration::from_secs(5)).await.unwrap();
    })
    .await
    .unwrap();
}

async fn assert_trusted_context_unsupported<const VERSION: u8>(
    source: crate::AcpTrustedContextSource,
    capability: &str,
) {
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
                .await
                .unwrap(),
        );
        let worker = trusted_harness::<VERSION>(dir.path(), store, source);
        let mut execution = worker
            .start(trusted_request(dir.path(), "trusted-unsupported"))
            .await
            .unwrap();
        execution.admission.permit.consume().await.unwrap();
        while execution.events.recv().await.is_some() {}
        let settlement = execution.settlement.recv().await.unwrap();
        let AgentRunSettlement::Finished {
            result: Err(error), ..
        } = settlement
        else {
            panic!("Unsupported shared context must fail the admitted invocation");
        };
        assert!(error.is_code(talos_error::ErrorCode::ProviderUnavailable));
        let protocol = std::error::Error::source(&error)
            .unwrap()
            .downcast_ref::<agent_client_protocol::Error>()
            .unwrap();
        assert_eq!(
            protocol.code,
            agent_client_protocol::ErrorCode::METHOD_NOT_FOUND
        );
        // SDK with_spawned retains application data inside its diagnostic envelope.
        let startup_data = protocol.data.as_ref().unwrap().get("data").unwrap();
        assert_eq!(startup_data["capability"], capability);
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn trusted_context_requires_advertised_v2_system_prompt_support() {
    assert_trusted_context_unsupported::<7>(trusted_source(), "session.systemPrompt").await;
}
#[tokio::test]
async fn trusted_context_rejects_unadvertised_v1_system_prompt_instead_of_silently_dropping_it() {
    assert_trusted_context_unsupported::<1>(trusted_source(), "session.systemPrompt").await;
}
#[tokio::test]
async fn trusted_context_rejects_unadvertised_v1_additional_directories_instead_of_silently_dropping_them(
) {
    let source: crate::AcpTrustedContextSource = Arc::new(|context| {
        Box::pin(async move {
            Ok(crate::AcpTrustedContext {
                system_prompt_append: None,
                additional_directories: vec![context.session.workspace.root],
            })
        })
    });
    assert_trusted_context_unsupported::<1>(source, "session.additionalDirectories").await;
}

#[tokio::test]
async fn trusted_context_requires_advertised_v2_additional_directories_support() {
    assert_trusted_context_unsupported::<8>(trusted_source(), "session.additionalDirectories")
        .await;
}
