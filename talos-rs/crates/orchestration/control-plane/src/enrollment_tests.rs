use super::*;
use talos_store::node::DatabaseAgentNodeStore;

async fn service() -> AgentNodeService {
    let storage = talos_store::in_memory_storage().await.unwrap();
    AgentNodeService::new(Arc::new(DatabaseAgentNodeStore::new(&storage)))
}

#[tokio::test]
async fn worker_enrollment_is_single_use_and_bound_to_the_issuing_account() {
    let nodes = service().await;
    let owner = Actor::regular("owner").with_role(UserRole::Admin);
    let other = Actor::regular("other");
    let code = nodes.issue_worker_enrollment(&owner).await.unwrap().code;
    let other_code = nodes.issue_worker_enrollment(&other).await.unwrap().code;
    let (first, second) = tokio::join!(
        nodes.redeem_worker_enrollment(&code, "Laptop".into()),
        nodes.redeem_worker_enrollment(&code, "Desktop".into()),
    );
    assert_ne!(first.is_ok(), second.is_ok());
    let created = first.or(second).unwrap();
    assert_eq!(created.node.owner_user_id.as_deref(), Some("owner"));
    assert_eq!(created.node.endpoint, None);
    assert_ne!(created.credential.token, code);
    assert!(nodes
        .get_node(
            &other,
            GetNodeRequest {
                node_id: created.node.node_id
            }
        )
        .await
        .is_err());
    assert!(nodes
        .redeem_worker_enrollment(&code, "Replay".into())
        .await
        .is_err());
    let second = nodes
        .redeem_worker_enrollment(&other_code, "Other".into())
        .await
        .unwrap();
    assert_eq!(second.node.owner_user_id.as_deref(), Some("other"));
}

#[tokio::test]
async fn anonymous_issuance_replaced_invalid_and_expired_codes_are_rejected() {
    let nodes = service().await;
    let owner = Actor::regular("owner");
    let mut anonymous = owner.clone();
    anonymous.auth_disabled = true;
    assert!(nodes.issue_worker_enrollment(&anonymous).await.is_err());
    let previous = nodes.issue_worker_enrollment(&owner).await.unwrap();
    let start = now();
    let current = nodes.issue_worker_enrollment(&owner).await.unwrap();
    assert!((start + 600..=now() + 600).contains(&current.expires_at));
    nodes
        .enrollments
        .lock()
        .await
        .codes
        .get_mut(&hash_token(&current.code))
        .unwrap()
        .1 = now();
    for code in [previous.code, current.code, "x".repeat(43), String::new()] {
        let result = nodes.redeem_worker_enrollment(&code, "Laptop".into()).await;
        assert!(result.is_err_and(|err| err.is_code(ErrorCode::Unauthenticated)));
    }
}
