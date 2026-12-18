use super::*;
use crate::test_support::{configure_model, run_params};
use agent_protocol::{AgentExecutionCommand, AgentExecutionSettlement, AgentRunCheckpoint};
use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentTurnFailed, AgentTurnRef, AgentTurnStarted,
};
pub(crate) struct NoCallbacks;
impl AgentControl for NoCallbacks {
    fn spawn(&self, _request: SpawnSubagentRequest) -> AgentControlFuture<'_, SubagentSpawnResult> {
        panic!("unexpected reverse RPC")
    }
    fn send_message(
        &self,
        _request: SendSubagentMessageRequest,
    ) -> AgentControlFuture<'_, SendMessageResult> {
        panic!("unexpected reverse RPC")
    }
    fn interrupt(
        &self,
        _request: InterruptSubagentRequest,
    ) -> AgentControlFuture<'_, SubagentSnapshot> {
        panic!("unexpected reverse RPC")
    }
    fn follow_up(
        &self,
        _request: FollowUpSubagentRequest,
    ) -> AgentControlFuture<'_, SubagentSnapshot> {
        panic!("unexpected reverse RPC")
    }
    fn list(&self, _request: ListSubagentsRequest) -> AgentControlFuture<'_, AgentTreeSnapshot> {
        panic!("unexpected reverse RPC")
    }
    fn wait(&self, _request: WaitSubagentRequest) -> AgentControlFuture<'_, SubagentSnapshot> {
        panic!("unexpected reverse RPC")
    }
}
fn event(id: &str, sequence: u64, payload: AgentEventPayload) -> AgentEvent {
    AgentEvent {
        identity: AgentTurnRef::new(id, "turn-1"),
        sequence,
        occurred_at: 1,
        payload,
    }
}
fn checkpoint(last_sequence: u64) -> AgentRunCheckpoint {
    AgentRunCheckpoint {
        last_sequence,
        messages: vec![],
        metrics: Default::default(),
    }
}
async fn admit(
    store: &WorkerExecutionStore,
    id: &str,
    tree: SessionTreeIdentity,
) -> AgentSessionContext {
    let mut config = talos_config::Config::default();
    configure_model(&mut config);
    let session = AgentSessionContext::from_saved_ids(
        "agent".into(),
        id.into(),
        "workspace".into(),
        "alice".into(),
    );
    let mut params = run_params(&config, session.clone(), "prompt");
    params.context.tree_identity = tree;
    store
        .admit(
            &session,
            &AgentExecutionCommand::Run {
                params: Box::new(params),
            },
            vec![event(
                id,
                1,
                AgentEventPayload::TurnStarted(AgentTurnStarted {}),
            )],
            &checkpoint(1),
        )
        .await
        .unwrap();
    session
}
fn child(parent: &str, path: &str) -> SessionTreeIdentity {
    SessionTreeIdentity::Subagent {
        tree_root_session_id: "root".into(),
        parent: talos_types::AgentTurnRef::new(parent, "turn-1"),
        path: path.parse().unwrap(),
    }
}
fn caller(session_id: &str) -> AgentCaller {
    AgentCaller {
        agent_id: "agent".into(),
        session_id: session_id.into(),
        turn_id: "turn-1".into(),
    }
}

#[tokio::test]
async fn list_from_a_subagent_exposes_only_its_descendants_after_restart() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("execution.sqlite");
    let store = WorkerExecutionStore::open(&path).await.unwrap();
    admit(&store, "root", SessionTreeIdentity::Primary).await;
    let session = admit(&store, "review", child("root", "/root/review")).await;
    admit(&store, "analysis", child("review", "/root/review/analysis")).await;
    admit(&store, "sibling", child("root", "/root/sibling")).await;
    drop(store);
    let service = SubagentService {
        session,
        store: Arc::new(WorkerExecutionStore::open_current(&path).await.unwrap()),
        execution: None,
        legacy: Arc::new(NoCallbacks),
    };
    let tree = AgentControl::list(
        &service,
        ListSubagentsRequest {
            caller: caller("review"),
        },
    )
    .await
    .unwrap();
    assert_eq!(tree.children.len(), 1);
    assert_eq!(tree.children[0].snapshot.subagent.session_id, "analysis");
    let mut request = WaitSubagentRequest {
        caller: caller("review"),
        target: AgentTarget::canonical("/root/sibling".parse().unwrap()),
        timeout_ms: 0,
    };
    assert!(service.wait(request.clone()).await.is_err());
    let denied = AgentControl::send_message(
        &service,
        SendSubagentMessageRequest {
            caller: request.caller.clone(),
            target: request.target.clone(),
            message: "steer".into(),
        },
    )
    .await
    .unwrap_err();
    assert!(denied.is_code(talos_error::ErrorCode::ResourceNotFound));
    let denied = AgentControl::interrupt(
        &service,
        InterruptSubagentRequest {
            caller: request.caller.clone(),
            target: request.target.clone(),
        },
    )
    .await
    .unwrap_err();
    assert!(denied.is_code(talos_error::ErrorCode::ResourceNotFound));
    request.target = AgentTarget::canonical("/root/review/analysis".parse().unwrap());
    assert!(matches!(
        service.wait(request.clone()).await.unwrap().outcome,
        SubagentOutcome::Running { .. }
    ));
    request.caller.turn_id = "stale".into();
    assert!(service.wait(request).await.is_err());
}

#[tokio::test]
async fn concurrent_waiters_observe_live_completion() {
    let home = tempfile::tempdir().unwrap();
    let store = Arc::new(
        WorkerExecutionStore::open(&home.path().join("execution.sqlite"))
            .await
            .unwrap(),
    );
    let session = admit(&store, "root", SessionTreeIdentity::Primary).await;
    let review = admit(&store, "review", child("root", "/root/review")).await;
    let service = SubagentService {
        session,
        store: store.clone(),
        execution: None,
        legacy: Arc::new(NoCallbacks),
    };
    let request = WaitSubagentRequest {
        caller: caller("root"),
        target: AgentTarget::canonical("/root/review".parse().unwrap()),
        timeout_ms: 60000,
    };
    let child = registered("review", "root", "/root/review", 1);
    let (tx, rx) = broadcast::channel(1);
    let other = rx.resubscribe();
    for _ in 0..2 {
        tx.send(AgentTurnRef::new("unrelated", "turn-1")).unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    assert!(service
        .wait_for_turn(&child, "turn-1", deadline, rx)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));
    let timed_out = service
        .wait_for_turn(&child, "turn-1", Instant::now(), tx.subscribe())
        .await
        .unwrap();
    assert!(matches!(timed_out.outcome, SubagentOutcome::Running { .. }));
    let complete = async {
        store
            .append(
                &review,
                vec![event(
                    "review",
                    2,
                    AgentEventPayload::TurnFailed(AgentTurnFailed {
                        error: TalosError::new(talos_error::ErrorCode::Cancelled, "Cancelled.")
                            .to_api_error(),
                        retryable: false,
                    }),
                )],
                &checkpoint(2),
                Some(AgentExecutionSettlement::Finished {
                    memory_usage: vec![],
                    metrics: Default::default(),
                }),
            )
            .await
            .unwrap();
    };
    let (first, second, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            AgentControl::wait(&service, request.clone()),
            service.wait(request),
            complete
        )
    })
    .await
    .unwrap();
    // The lagged waiter must return the original terminal result even after replacement.
    crate::execution_history::tests::admit_turn(&store, &review, 2, 16, false).await;
    let lagged = service
        .wait_for_turn(&child, "turn-1", deadline, other)
        .await;
    for result in [first, second, lagged] {
        assert_eq!(
            result.unwrap().outcome,
            SubagentOutcome::Interrupted {
                turn_id: "turn-1".into()
            }
        );
    }
}

fn registered(id: &str, parent: &str, path: &str, at: u64) -> ChildSession {
    ChildSession {
        agent_id: "agent".into(),
        subagent: talos_types::SubagentRef {
            session_id: id.into(),
            path: path.parse().unwrap(),
            parent: AgentTurnRef::new(parent, "turn-1"),
        },
        model_selection: None,
        last_activity: at,
    }
}

#[tokio::test]
async fn migration_is_atomic_and_preserves_children_without_turns() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("execution.sqlite");
    let store = WorkerExecutionStore::open(&path).await.unwrap();
    let root = admit(&store, "root", SessionTreeIdentity::Primary).await;
    let first = registered("a", "root", "/root/a", 3);
    let duplicate = registered("b", "root", "/root/a", 2);
    assert!(store
        .import_subagents(
            &root,
            Some("account-a"),
            vec![first.clone(), duplicate],
            false
        )
        .await
        .is_err());
    assert!(store
        .child_sessions(&root, "root", None, None)
        .await
        .unwrap()
        .is_empty());
    let second = registered("b", "root", "/root/b", 2);
    for _ in 0..2 {
        store
            .import_subagents(
                &root,
                Some("account-a"),
                vec![second.clone(), first.clone()],
                false,
            )
            .await
            .unwrap();
    }
    drop(store);
    let store = WorkerExecutionStore::open_current(&path).await.unwrap();
    assert!(store
        .import_subagents(&root, Some("account-b"), vec![first.clone()], false)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::PermissionDenied));
    assert!(store
        .check_tree_owner(&root, Some("account-b"))
        .await
        .is_err());
    store
        .check_tree_owner(&root, Some("account-a"))
        .await
        .unwrap();
    let page = session_page::session_page(
        &store,
        &root,
        talos_types::SessionSubagentsRequest {
            session_id: "root".into(),
            cursor: None,
            limit: Some(1),
        },
    )
    .await
    .unwrap();
    assert!(page.data.is_empty());
    assert_eq!(page.next_cursor.as_deref(), Some("a"));
    let mut wrong = root.clone();
    wrong.workspace.user_id = "mallory".into();
    assert!(store
        .child_sessions(&wrong, "root", None, None)
        .await
        .is_err());
    assert!(store
        .import_subagents(&wrong, Some("account-a"), vec![first.clone()], false)
        .await
        .is_err());
    store
        .discard_subagent(&root, &first.subagent)
        .await
        .unwrap();
    store
        .import_subagents(
            &root,
            Some("account-a"),
            vec![first.clone(), second.clone()],
            false,
        )
        .await
        .unwrap();
    assert_eq!(
        store.tree_identity("a").await.unwrap(),
        SessionTreeIdentity::Primary
    );
    store
        .import_subagents(
            &root,
            Some("account-a"),
            vec![registered("c", "root", "/root/c", 1)],
            true,
        )
        .await
        .unwrap();
    admit(&store, "b", child("root", "/root/b")).await;
    assert!(store
        .discard_subagent(&root, &second.subagent)
        .await
        .is_err());
    assert_eq!(
        store
            .child_sessions(&root, "root", None, None)
            .await
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn caller_authorization_rejects_live_cancellation_before_terminal_commit() {
    use talos_run_control::{ActiveRunControl, CancellationPolicy, RunTermination};
    let home = tempfile::tempdir().unwrap();
    let store = Arc::new(
        WorkerExecutionStore::open(&home.path().join("execution.sqlite"))
            .await
            .unwrap(),
    );
    let session = admit(&store, "root", SessionTreeIdentity::Primary).await;
    let identity = caller("root").turn_ref();
    let control = Arc::new(ActiveRunControl::new(identity.clone()));
    store.observe_cancellation(identity, control.cancellation());
    let service = SubagentService {
        session,
        store,
        execution: None,
        legacy: Arc::new(NoCallbacks),
    };
    service.authorize_caller(&caller("root")).await.unwrap();
    control
        .settle(RunTermination::Cancelled {
            policy: CancellationPolicy {
                grace: Duration::ZERO,
            },
        })
        .await;
    assert!(service
        .list(ListSubagentsRequest {
            caller: caller("root")
        })
        .await
        .is_err());
}
