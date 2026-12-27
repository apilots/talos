//! Opt-in installed adapter test. No authenticated model or operator state.
use super::*;
use std::sync::Arc;
use talos_store::{test_fixtures::start_for_provider, SqliteExecutionStore};
use talos_types::{
    swarm::{BoardReply, BoardRequest},
    AgentProviderKind,
};

#[path = "pi_model.rs"]
mod pi_model;

#[tokio::test]
#[ignore = "requires the installed Homebrew pi-acp and Pi executables on macOS"]
async fn installed_pi_posts_reads_and_recovers_after_reopen() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("talos.db");
    let scope = coordinator_scope();
    let store = Arc::new(SqliteExecutionStore::open(&path).await.unwrap());
    start_for_provider(&store, &scope.session_id, None, 1, AgentProviderKind::Pi).await;
    let service = SwarmService::new(store);
    service.create(&scope, "Review findings").await.unwrap();
    let turn = service.admit(scope.clone()).await.unwrap();
    let (port, model) = pi_model::start().await;
    let answer = timeout(
        Duration::from_secs(45),
        talos_base::swarm_pi::run(
            turn,
            &executable(),
            port.try_into().unwrap(),
            "mock",
            "Post the evidence and read the board.".to_owned(),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(answer.contains("done"));
    timeout(Duration::from_secs(3), model)
        .await
        .unwrap()
        .unwrap();
    drop(service);

    let store = Arc::new(SqliteExecutionStore::open_current(&path).await.unwrap());
    let reopened = SwarmService::new(store).admit(scope).await.unwrap();
    let BoardReply::Success(page) = reopened
        .handle(BoardRequest::Read(Default::default()))
        .await
    else {
        panic!()
    };
    assert_eq!(
        page.posts,
        vec![BoardPost {
            seq: 1,
            sender: "coordinator".into(),
            body: "ACP evidence".into()
        }]
    );
    assert_eq!(page.latest_seq, 1);
}

#[tokio::test]
#[ignore = "requires the installed Homebrew pi-acp and Pi executables on macOS"]
async fn revision_change_during_pi_prompt_rejects_even_a_tool_free_answer() {
    let home = tempfile::tempdir().unwrap();
    let scope = coordinator_scope();
    let store = Arc::new(
        SqliteExecutionStore::open(&home.path().join("talos.db"))
            .await
            .unwrap(),
    );
    start_for_provider(&store, &scope.session_id, None, 1, AgentProviderKind::Pi).await;
    let service = SwarmService::new(store);
    service.create(&scope, "Review findings").await.unwrap();
    let turn = service.admit(scope.clone()).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port().try_into().unwrap();
    let cli = executable();
    let run = talos_base::swarm_pi::run(turn, &cli, port, "mock", "Review".into());
    let model = pi_model::complete_after(listener, async {
        service
            .admit(scope)
            .await
            .unwrap()
            .propose("update", talos_store::test_fixtures::swarm_plan())
            .await
            .unwrap();
    });
    let (result, ()) = timeout(Duration::from_secs(45), async { tokio::join!(run, model) })
        .await
        .unwrap();
    assert!(result
        .unwrap_err()
        .is_code(talos_error::ErrorCode::PermissionDenied));
}

#[tokio::test]
async fn revoked_pi_turn_cannot_reach_process_launch() {
    let home = tempfile::tempdir().unwrap();
    let scope = coordinator_scope();
    let store = Arc::new(
        SqliteExecutionStore::open(&home.path().join("talos.db"))
            .await
            .unwrap(),
    );
    start_for_provider(&store, &scope.session_id, None, 1, AgentProviderKind::Pi).await;
    let service = SwarmService::new(store);
    service.create(&scope, "Review findings").await.unwrap();
    let mut turn = service.admit(scope).await.unwrap();
    turn.revoke();
    let result = talos_base::swarm_pi::run(
        turn,
        &home.path().join("missing"),
        1.try_into().unwrap(),
        "mock",
        "Review".into(),
    )
    .await;
    assert!(result
        .unwrap_err()
        .is_code(talos_error::ErrorCode::PermissionDenied));
}
