use super::*;
use talos_store::test_fixtures::{start, start_for_provider};
use talos_types::swarm::{BoardPageRequest, BoardPostRequest};

fn coordinator() -> RoleScope {
    RoleScope {
        account_id: "alice".into(),
        computer_id: "computer".into(),
        session_id: "source".into(),
        generation: 0,
        turn_id: "turn".into(),
        task_id: "task".into(),
        revision: Revision {
            objective_revision: 1,
            plan_revision: 1,
        },
        role: Role::Coordinator,
    }
}

fn post() -> BoardRequest {
    BoardRequest::Post(BoardPostRequest {
        client_request_id: "request".into(),
        expected_revision: coordinator().revision,
        body: "Ready".into(),
    })
}

#[tokio::test]
async fn authorization_precedes_replay_and_provider_selection() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("execution.sqlite");
    let store = Arc::new(SqliteExecutionStore::open(&path).await.unwrap());
    start(&store, "source", None, 1).await;
    start_for_provider(&store, "member", None, 1, AgentProviderKind::Pi).await;
    let service = SwarmService::new(store);
    let source = coordinator();
    service.create(&source, "Verify").await.unwrap();
    let member = RoleScope {
        session_id: "member".into(),
        role: Role::Member {
            member_id: "alice".into(),
            assignment_id: "assignment".into(),
        },
        ..source.clone()
    };
    assert!(service.admit(member.clone()).await.is_err());
    service.bind(&source, &member).await.unwrap();
    let mut execution = service.admit(member.clone()).await.unwrap();
    execution
        .verify_provider(AgentProviderKind::Pi)
        .await
        .unwrap();
    assert!(execution
        .verify_provider(AgentProviderKind::Kernel)
        .await
        .is_err());
    let BoardReply::Success(receipt) = execution.handle(post()).await else {
        panic!()
    };
    assert_eq!(receipt.posts[0].sender, "member/alice");
    execution.revoke();
    assert!(execution
        .verify_provider(AgentProviderKind::Pi)
        .await
        .is_err());
    assert!(matches!(
        execution.handle(post()).await,
        BoardReply::Error(_)
    ));
    let other = service.admit(member.clone()).await.unwrap();
    let BoardReply::Success(retry) = other.handle(post()).await else {
        panic!()
    };
    assert_eq!(receipt, retry);
    service.revoke_member(&source, &member).await.unwrap();
    assert!(other.verify_provider(AgentProviderKind::Pi).await.is_err());
    assert!(matches!(other.handle(post()).await, BoardReply::Error(_)));
    assert!(service.admit(member).await.is_err());
    let old = service.admit(source.clone()).await.unwrap();
    let revision = service.advance_plan(&source).await.unwrap();
    assert!(matches!(
        old.handle(BoardRequest::Read(Default::default())).await,
        BoardReply::Error(_)
    ));
    let current = service
        .admit(RoleScope { revision, ..source })
        .await
        .unwrap();
    let BoardReply::Success(page) = current
        .handle(BoardRequest::Read(BoardPageRequest::default()))
        .await
    else {
        panic!()
    };
    assert_eq!(page, receipt);
}
