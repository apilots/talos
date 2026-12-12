use std::path::Path;
use std::sync::Arc;

use agent_protocol::{Deployment, HeartbeatParams, NodeAuth, NodeHealth, RegisterParams};
use talos_auth::UserRole;
use talos_error::ErrorCode;
use talos_storage::SqliteStorage;
use talos_store::node::DatabaseAgentNodeStore;

use super::*;
use crate::Actor;

#[tokio::test]
async fn owner_registration_restart_and_credential_rotation() {
    let storage = SqliteStorage::new_with_max_connections(":memory:", 1)
        .await
        .unwrap();
    talos_store::migration::run_migrations(
        storage.pool(),
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite"),
    )
    .await
    .unwrap();
    let store = Arc::new(DatabaseAgentNodeStore::new(&storage));
    let service = AgentNodeService::new(store.clone(), std::num::NonZeroU32::new(45).unwrap());
    let owner = Actor::regular("user-1");
    let other = Actor::regular("user-2");
    let administrator = Actor::regular("admin").with_role(UserRole::Admin);

    let created = service
        .create_node(
            &owner,
            CreateNodeRequest {
                display_name: "Laptop".into(),
                endpoint: Some("https://node.example:18801".into()),
                owner_user_id: None,
                credential_expires_at: chrono::Utc::now().timestamp() + 3600,
            },
        )
        .await
        .unwrap();
    let node_id = created.node.node_id.clone();
    assert!(uuid::Uuid::parse_str(&node_id).is_ok());
    assert_eq!(created.node.owner_user_id.as_deref(), Some("user-1"));
    assert!(service
        .get_node(
            &other,
            GetNodeRequest {
                node_id: node_id.clone()
            }
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    assert!(service
        .list_nodes(
            &other,
            ListNodesRequest {
                cursor: None,
                limit: 50
            }
        )
        .await
        .unwrap()
        .data
        .is_empty());
    assert!(service
        .get_node(
            &administrator,
            GetNodeRequest {
                node_id: node_id.clone()
            }
        )
        .await
        .is_ok());

    let registration_auth = NodeAuth {
        node_id: node_id.clone(),
        token: created.credential.token,
    };
    let principal = service
        .authenticate_registration(&registration_auth)
        .await
        .unwrap();
    let registration = service
        .register(
            &principal,
            RegisterParams {
                node_type: talos_types::NodeType::Managed,
                system_info: None,
                deployments: vec![Deployment {
                    agent_id: "talos".into(),
                }],
            },
        )
        .await
        .unwrap();
    service
        .ensure_execution_node_type(&node_id, "user-1", talos_types::NodeType::Managed)
        .await
        .unwrap();
    assert!(service
        .ensure_execution_node_type(&node_id, "user-2", talos_types::NodeType::Managed)
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    assert!(service
        .ensure_execution_node_type(&node_id, "user-1", talos_types::NodeType::Personal)
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    assert_eq!(
        registration.validity.expires_at - registration.validity.server_at,
        45
    );
    let lease_auth = NodeAuth {
        node_id: node_id.clone(),
        token: registration.lease_token.clone(),
    };
    assert_eq!(
        service.authorize_lease_owner(&lease_auth).await.unwrap(),
        "user-1"
    );
    service
        .authorize_session_lease(&lease_auth, &session_record(&node_id, "user-1"))
        .await
        .unwrap();
    assert!(service
        .authorize_session_lease(&lease_auth, &session_record("embedded", "user-1"))
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    assert!(service
        .authorize_session_lease(&lease_auth, &session_record(&node_id, "user-2"))
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    service
        .mark_registration_published(
            &lease_auth,
            Arc::new(|| Box::pin(async {})),
            Arc::new(|_| Box::pin(async { Ok(()) })),
        )
        .await
        .unwrap();
    let lifetime = service.lease_cancellation(&lease_auth).await.unwrap();
    assert!(!lifetime.is_cancelled());
    service.revoke_publication(&lease_auth).await.unwrap();
    assert!(lifetime.is_cancelled());
    let old_hook: AgentNodeRevocationHook = Arc::new(|| Box::pin(async {}));
    service
        .mark_registration_published(
            &lease_auth,
            old_hook.clone(),
            Arc::new(|_| Box::pin(async { Ok(()) })),
        )
        .await
        .unwrap();
    let new_hook: AgentNodeRevocationHook = Arc::new(|| Box::pin(async {}));
    service
        .mark_registration_published(
            &lease_auth,
            new_hook,
            Arc::new(|_| Box::pin(async { Ok(()) })),
        )
        .await
        .unwrap();
    let replacement = service.lease_cancellation(&lease_auth).await.unwrap();
    service.withdraw_publication(&lease_auth, &old_hook).await;
    assert!(!replacement.is_cancelled());
    let lease_principal = service.authenticate_lease(&lease_auth).await.unwrap();
    service
        .heartbeat(
            &lease_principal,
            HeartbeatParams {
                health: NodeHealth::Healthy,
            },
        )
        .await
        .unwrap();
    assert!(
        service
            .get_node(
                &owner,
                GetNodeRequest {
                    node_id: node_id.clone()
                }
            )
            .await
            .unwrap()
            .available
    );
    let restarted = AgentNodeService::new(store, std::num::NonZeroU32::new(90).unwrap());
    let lease_principal = restarted.authenticate_lease(&lease_auth).await.unwrap();
    let heartbeat = restarted
        .heartbeat(
            &lease_principal,
            HeartbeatParams {
                health: NodeHealth::Healthy,
            },
        )
        .await
        .unwrap();
    assert!(heartbeat.registration_required);
    assert!(
        !restarted
            .get_node(
                &owner,
                GetNodeRequest {
                    node_id: node_id.clone()
                }
            )
            .await
            .unwrap()
            .available
    );

    restarted
        .rotate_credential(
            &owner,
            RotateCredentialRequest {
                node_id: node_id.clone(),
                expires_at: chrono::Utc::now().timestamp() + 3600,
            },
        )
        .await
        .unwrap();
    assert!(restarted
        .authenticate_lease(&lease_auth)
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::Unauthenticated));

    let embedded = restarted.register_embedded(true).await.unwrap();
    assert!(embedded.available);
    assert!(embedded.owner_user_id.is_none());
    assert!(
        restarted
            .get_node(
                &administrator,
                GetNodeRequest {
                    node_id: "embedded".into()
                }
            )
            .await
            .unwrap()
            .available
    );
    assert!(restarted
        .list_nodes(
            &owner,
            ListNodesRequest {
                cursor: None,
                limit: 50
            }
        )
        .await
        .unwrap()
        .data
        .iter()
        .all(|node| node.node_id != "embedded"));
    assert!(!restarted.register_embedded(false).await.unwrap().available);
    let embedded_rows = restarted
        .list_nodes(
            &administrator,
            ListNodesRequest {
                cursor: None,
                limit: 50,
            },
        )
        .await
        .unwrap()
        .data
        .into_iter()
        .filter(|node| node.node_id == "embedded")
        .count();
    assert_eq!(embedded_rows, 1);
}

fn session_record<'a>(execution_node_id: &'a str, user_id: &'a str) -> SessionLeaseBinding<'a> {
    SessionLeaseBinding {
        execution_node_id,
        user_id,
    }
}
