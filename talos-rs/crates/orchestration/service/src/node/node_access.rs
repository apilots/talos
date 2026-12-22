//! Thin product capability adapter for personal Computers and single-node Server storage.
use super::ComputerManagement;
use crate::Actor;
use agent_protocol::{AgentDefinitionObservation, KeyedLocks};
use std::sync::{Arc, RwLock};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::{
    agent::AgentStore,
    node::{
        ListNodesParams, NodeListScope, NodeRecord, NodeStore, RenameNodeParams,
        SetNodeStatusParams,
    },
};
use talos_types::*;

#[derive(Clone)]
pub struct NodeAccess {
    kind: ProductNodes,
    admission: Arc<KeyedLocks>,
}

#[derive(Clone)]
enum ProductNodes {
    Computer {
        embedded: Arc<NodeInfo>,
        management: Arc<RwLock<Option<Arc<dyn ComputerManagement>>>>,
    },
    Local {
        store: Arc<dyn NodeStore>,
        agent_catalog: Option<Arc<dyn AgentStore>>,
        management: Arc<RwLock<Option<Arc<dyn ComputerManagement>>>>,
        #[cfg(any(test, feature = "test-support"))]
        test_available_nodes: Arc<RwLock<std::collections::HashSet<String>>>,
        #[cfg(any(test, feature = "test-support"))]
        test_node_types: Arc<RwLock<std::collections::HashMap<String, NodeType>>>,
    },
}

impl NodeAccess {
    /// Assemble local product access without allocating a registration or managed lifecycle owner.
    pub fn computer(embedded: NodeInfo, admission: Arc<KeyedLocks>) -> Self {
        Self {
            kind: ProductNodes::Computer {
                embedded: Arc::new(embedded),
                management: Default::default(),
            },
            admission,
        }
    }

    /// Assemble single-node Server access backed directly by the local node directory store.
    pub fn local(store: Arc<dyn NodeStore>, admission: Arc<KeyedLocks>) -> Self {
        Self {
            kind: ProductNodes::Local {
                store,
                agent_catalog: None,
                management: Default::default(),
                #[cfg(any(test, feature = "test-support"))]
                test_available_nodes: Default::default(),
                #[cfg(any(test, feature = "test-support"))]
                test_node_types: Default::default(),
            },
            admission,
        }
    }

    #[must_use]
    pub fn with_agent_catalog_store(mut self, catalog: Arc<dyn AgentStore>) -> Self {
        if let ProductNodes::Local { agent_catalog, .. } = &mut self.kind {
            *agent_catalog = Some(catalog);
        }
        self
    }

    pub fn is_local(&self) -> bool {
        matches!(self.kind, ProductNodes::Local { .. })
    }

    pub async fn local_node(&self) -> TalosResult<Option<NodeInfo>> {
        match &self.kind {
            ProductNodes::Computer { embedded, .. } => Ok(Some(embedded.as_ref().clone())),
            ProductNodes::Local { store, .. } => {
                Ok(store.get("embedded").await?.map(NodeRecord::into_info))
            }
        }
    }

    pub async fn observe_agent_inventory(
        &self,
        node_id: &str,
        observations: &[AgentDefinitionObservation],
    ) -> TalosResult<()> {
        match &self.kind {
            ProductNodes::Local {
                agent_catalog: Some(catalog),
                ..
            } => catalog.observe(node_id, observations).await,
            ProductNodes::Local {
                agent_catalog: None,
                ..
            }
            | ProductNodes::Computer { .. } => Err(unavailable()),
        }
    }

    pub(crate) async fn available_node_ids(&self) -> std::collections::HashSet<String> {
        match &self.kind {
            ProductNodes::Local {
                store,
                #[cfg(any(test, feature = "test-support"))]
                test_available_nodes,
                ..
            } => {
                let mut ids = std::collections::HashSet::new();
                if let Ok(Some(record)) = store.get("embedded").await {
                    if record.mode == NodeMode::Embedded && record.status == NodeStatus::Enabled {
                        ids.insert(record.node_id);
                    }
                }
                #[cfg(any(test, feature = "test-support"))]
                {
                    ids.extend(
                        test_available_nodes
                            .read()
                            .expect("test available nodes lock")
                            .iter()
                            .cloned(),
                    );
                }
                ids
            }
            ProductNodes::Computer { embedded, .. } => {
                if embedded.available {
                    [embedded.node_id.clone()].into_iter().collect()
                } else {
                    Default::default()
                }
            }
        }
    }

    pub fn admission_gates(&self) -> Arc<KeyedLocks> {
        self.admission.clone()
    }

    pub fn set_remote_management(&self, remote: Arc<dyn ComputerManagement>) {
        match &self.kind {
            ProductNodes::Computer { management, .. } | ProductNodes::Local { management, .. } => {
                *management.write().expect("Computer management lock") = Some(remote);
            }
        }
    }

    fn optional_management(&self) -> Option<Arc<dyn ComputerManagement>> {
        match &self.kind {
            ProductNodes::Computer { management, .. } | ProductNodes::Local { management, .. } => {
                management.read().expect("Computer management lock").clone()
            }
        }
    }

    fn management(&self) -> TalosResult<Arc<dyn ComputerManagement>> {
        self.optional_management().ok_or_else(unavailable)
    }

    pub async fn list_computers_excluding(
        &self,
        actor: &Actor,
        request: ComputerListRequest,
        excluded: Option<String>,
    ) -> TalosResult<ComputerListResponse> {
        match &self.kind {
            ProductNodes::Local { store, .. } => {
                if !actor.auth_disabled {
                    ensure_management_actor(actor)?;
                    if let Some(mgmt) = self.optional_management() {
                        let mut page = mgmt.list(actor, request.clone()).await?;
                        if let Some(local_id) = excluded.as_deref() {
                            let in_directory = local_id != "embedded"
                                && mgmt
                                    .read(
                                        actor,
                                        GetNodeRequest {
                                            node_id: local_id.to_owned(),
                                        },
                                    )
                                    .await
                                    .is_ok();
                            if !in_directory {
                                let local_record = if local_id != "embedded" {
                                    match store.get(local_id).await? {
                                        Some(record) => Some(record),
                                        None => store.get("embedded").await?,
                                    }
                                } else {
                                    store.get("embedded").await?
                                };
                                if let Some(record) = local_record {
                                    append_local_computer_page(
                                        &mut page,
                                        record.into_info(),
                                        local_id,
                                        &request,
                                    );
                                }
                            }
                        }
                        return Ok(page);
                    }
                }
                let scope = if actor.auth_disabled {
                    NodeListScope::Embedded
                } else {
                    NodeListScope::Owner {
                        user_id: actor.user_id.clone(),
                        include_embedded: excluded.is_some(),
                    }
                };
                let query = request
                    .query
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty());
                let page = store
                    .list(ListNodesParams {
                        exclude_node_id: excluded.filter(|id| id != "embedded"),
                        scope,
                        query,
                        cursor: request.cursor,
                        limit: request.limit.unwrap_or(50).clamp(1, 200),
                    })
                    .await?;
                Ok(ComputerListResponse {
                    data: page.data.into_iter().map(NodeRecord::into_info).collect(),
                    next_cursor: page.next_cursor,
                    total: page.total,
                })
            }
            ProductNodes::Computer { embedded, .. } => {
                let _ = &excluded;
                if !actor.auth_disabled {
                    return self.management()?.list(actor, request).await;
                }
                let matches = request.query.as_deref().is_none_or(|q| {
                    embedded
                        .display_name
                        .to_lowercase()
                        .contains(&q.trim().to_lowercase())
                });
                let data = if request
                    .cursor
                    .as_deref()
                    .is_none_or(|cursor| cursor < embedded.node_id.as_str())
                    && matches
                {
                    vec![embedded.as_ref().clone()]
                } else {
                    vec![]
                };
                Ok(ComputerListResponse {
                    total: u64::from(matches),
                    data,
                    next_cursor: None,
                })
            }
        }
    }

    pub async fn list_computers(
        &self,
        actor: &Actor,
        request: ComputerListRequest,
    ) -> TalosResult<ComputerListResponse> {
        self.list_computers_excluding(actor, request, None).await
    }

    pub async fn read_computer(
        &self,
        actor: &Actor,
        request: GetNodeRequest,
    ) -> TalosResult<NodeInfo> {
        match &self.kind {
            ProductNodes::Local { store, .. } => {
                if !actor.auth_disabled {
                    ensure_management_actor(actor)?;
                    if request.node_id != "embedded" {
                        if let Some(mgmt) = self.optional_management() {
                            return mgmt.read(actor, request).await;
                        }
                    }
                }
                let record = store.get(&request.node_id).await?.ok_or_else(not_found)?;
                if record.mode != NodeMode::Embedded
                    && (actor.auth_disabled
                        || record.owner_user_id.as_deref() != Some(actor.user_id.as_str()))
                {
                    return Err(not_found());
                }
                Ok(record.into_info())
            }
            ProductNodes::Computer { embedded, .. } => {
                if request.node_id == "embedded" {
                    if !actor.auth_disabled && actor.user_id.trim().is_empty() {
                        return Err(TalosError::new(
                            ErrorCode::Unauthenticated,
                            "Computer access requires an authenticated actor.",
                        ));
                    }
                    return Ok(embedded.as_ref().clone());
                }
                if actor.auth_disabled {
                    return Err(denied());
                }
                self.management()?.read(actor, request).await
            }
        }
    }

    pub async fn get_node(&self, actor: &Actor, request: GetNodeRequest) -> TalosResult<NodeInfo> {
        match &self.kind {
            ProductNodes::Local { store, .. } => {
                if !actor.auth_disabled
                    && store.deletion_owner(&request.node_id).await?.as_deref()
                        == Some(&actor.user_id)
                {
                    return Err(TalosError::localized(
                        talos_error::ErrorLocalization::ComputerRegistrationRemoved,
                    ));
                }
                let record = owned_node(store.as_ref(), actor, &request.node_id).await?;
                Ok(record.into_info())
            }
            ProductNodes::Computer { .. } => self.read_computer(actor, request).await,
        }
    }

    pub async fn create_node(
        &self,
        actor: &Actor,
        request: CreateNodeRequest,
    ) -> TalosResult<CreatedNode> {
        self.management()?.create(actor, request).await
    }

    pub async fn update_node(
        &self,
        actor: &Actor,
        request: UpdateNodeRequest,
    ) -> TalosResult<NodeInfo> {
        self.management()?.update(actor, request).await
    }

    pub async fn rename_computer(
        &self,
        actor: &Actor,
        request: RenameComputerRequest,
    ) -> TalosResult<NodeInfo> {
        if let Some(mgmt) = self.optional_management() {
            return mgmt.rename(actor, request).await;
        }
        match &self.kind {
            ProductNodes::Local { store, .. } => {
                validate_display_name(&request.display_name)?;
                owned_node(store.as_ref(), actor, &request.node_id).await?;
                let record = store
                    .rename(RenameNodeParams {
                        node_id: request.node_id,
                        display_name: request.display_name,
                        now_at: now(),
                    })
                    .await?;
                Ok(record.into_info())
            }
            ProductNodes::Computer { .. } => Err(unavailable()),
        }
    }

    pub async fn set_computer_status(
        &self,
        actor: &Actor,
        request: SetComputerStatusRequest,
    ) -> TalosResult<NodeInfo> {
        if let Some(mgmt) = self.optional_management() {
            return mgmt.set_status(actor, request).await;
        }
        match &self.kind {
            ProductNodes::Local { store, .. } => {
                owned_node(store.as_ref(), actor, &request.node_id).await?;
                let record = store
                    .set_status(SetNodeStatusParams {
                        node_id: request.node_id,
                        status: request.status,
                        now_at: now(),
                    })
                    .await?;
                Ok(record.into_info())
            }
            ProductNodes::Computer { .. } => Err(unavailable()),
        }
    }

    pub async fn rotate_credential(
        &self,
        actor: &Actor,
        request: RotateCredentialRequest,
    ) -> TalosResult<NodeCredential> {
        self.management()?.rotate_credential(actor, request).await
    }

    pub async fn delete_computer(
        &self,
        actor: &Actor,
        request: DeleteComputerRequest,
    ) -> TalosResult<DeleteComputerResponse> {
        self.management()?.delete(actor, request).await
    }

    pub async fn node_type(&self, actor: &Actor, node_id: &str) -> TalosResult<Option<NodeType>> {
        match &self.kind {
            ProductNodes::Local {
                store,
                #[cfg(any(test, feature = "test-support"))]
                test_node_types,
                ..
            } => {
                let record = owned_node(store.as_ref(), actor, node_id).await?;
                #[cfg(any(test, feature = "test-support"))]
                if record.node_type.is_none() {
                    return Ok(test_node_types
                        .read()
                        .expect("test node types lock")
                        .get(node_id)
                        .copied());
                }
                Ok(record.node_type)
            }
            ProductNodes::Computer { .. } => {
                let _ = (actor, node_id);
                Err(denied())
            }
        }
    }

    pub async fn ensure_execution_node_type(
        &self,
        node_id: &str,
        user_id: &str,
        expected: NodeType,
    ) -> TalosResult<()> {
        match &self.kind {
            ProductNodes::Local {
                store,
                #[cfg(any(test, feature = "test-support"))]
                test_node_types,
                ..
            } => {
                let record = store.get(node_id).await?.ok_or_else(not_found)?;
                #[cfg(any(test, feature = "test-support"))]
                let node_type = record.node_type.or_else(|| {
                    test_node_types
                        .read()
                        .expect("test node types lock")
                        .get(node_id)
                        .copied()
                });
                #[cfg(not(any(test, feature = "test-support")))]
                let node_type = record.node_type;
                if record.mode != NodeMode::Remote
                    || record.owner_user_id.as_deref() != Some(user_id)
                    || node_type != Some(expected)
                {
                    return Err(TalosError::new(
                        ErrorCode::PermissionDenied,
                        "Worker execution belongs to another product authority.",
                    ));
                }
                Ok(())
            }
            ProductNodes::Computer { .. } => {
                let _ = (user_id, expected);
                local_only(node_id)
            }
        }
    }

    pub async fn execution_node_permanently_removed(
        &self,
        node_id: &str,
        user_id: &str,
    ) -> TalosResult<bool> {
        match &self.kind {
            ProductNodes::Local { store, .. } => {
                Ok(store.deletion_owner(node_id).await?.as_deref() == Some(user_id))
            }
            ProductNodes::Computer { .. } => {
                let _ = (node_id, user_id);
                Ok(false)
            }
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn store(&self) -> TalosResult<&Arc<dyn NodeStore>> {
        match &self.kind {
            ProductNodes::Local { store, .. } => Ok(store),
            ProductNodes::Computer { .. } => Err(unavailable()),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn set_test_node_available(&self, node_id: &str, available: bool) {
        if let ProductNodes::Local {
            test_available_nodes,
            ..
        } = &self.kind
        {
            let mut guard = test_available_nodes
                .write()
                .expect("test available nodes lock");
            if available {
                guard.insert(node_id.to_owned());
            } else {
                guard.remove(node_id);
            }
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn seed_remote_node_for_test(
        &self,
        actor: &Actor,
        display_name: &str,
        node_type: Option<NodeType>,
        available: bool,
    ) -> TalosResult<String> {
        let store = self.store()?;
        let node_id = uuid::Uuid::new_v4().to_string();
        let now_at = now();
        store
            .cache_remote_computer(&NodeInfo {
                node_id: node_id.clone(),
                display_name: display_name.to_owned(),
                mode: NodeMode::Remote,
                endpoint: None,
                status: NodeStatus::Enabled,
                health: NodeHealth::Unknown,
                lease_expires_at: None,
                last_heartbeat_at: None,
                created_at: now_at,
                updated_at: now_at,
                owner_user_id: Some(actor.user_id.clone()),
                available,
                credential_expires_at: None,
                system_info: None,
            })
            .await?;
        if let Some(node_type) = node_type {
            if let ProductNodes::Local {
                test_node_types, ..
            } = &self.kind
            {
                test_node_types
                    .write()
                    .expect("test node types lock")
                    .insert(node_id.clone(), node_type);
            }
        }
        if available {
            self.set_test_node_available(&node_id, true);
        }
        Ok(node_id)
    }

    #[cfg(test)]
    pub(crate) async fn delete_remote_node_for_test(
        &self,
        actor: &Actor,
        node_id: &str,
    ) -> TalosResult<()> {
        let store = self.store()?;
        store.delete_owned(node_id, &actor.user_id).await?;
        if let ProductNodes::Local {
            test_node_types, ..
        } = &self.kind
        {
            test_node_types
                .write()
                .expect("test node types lock")
                .remove(node_id);
        }
        self.set_test_node_available(node_id, false);
        Ok(())
    }
}

fn append_local_computer_page(
    page: &mut ComputerListResponse,
    info: NodeInfo,
    local_id: &str,
    request: &ComputerListRequest,
) {
    let query = request.query.as_deref().unwrap_or("").trim().to_lowercase();
    if !query.is_empty() && !info.display_name.to_lowercase().contains(&query) {
        return;
    }
    page.total += 1;
    let sort_id = if info.node_id == "embedded" {
        local_id
    } else {
        info.node_id.as_str()
    };
    if request
        .cursor
        .as_deref()
        .is_some_and(|cursor| sort_id <= cursor)
    {
        return;
    }
    let limit = request.limit.unwrap_or(50).clamp(1, 200) as usize;
    page.data.push(info);
    page.data.sort_by(|a, b| a.node_id.cmp(&b.node_id));
    if page.data.len() > limit {
        page.data.truncate(limit);
        page.next_cursor = page.data.last().map(|node| node.node_id.clone());
    }
}

async fn owned_node(
    store: &dyn NodeStore,
    actor: &Actor,
    node_id: &str,
) -> TalosResult<NodeRecord> {
    ensure_management_actor(actor)?;
    let record = store.get(node_id).await?.ok_or_else(not_found)?;
    if record.mode == NodeMode::Embedded {
        if record
            .owner_user_id
            .as_deref()
            .is_some_and(|owner| owner != actor.user_id.as_str())
        {
            return Err(not_found());
        }
        return Ok(record);
    }
    if record.mode != NodeMode::Remote
        || record.owner_user_id.as_deref() != Some(actor.user_id.as_str())
    {
        return Err(not_found());
    }
    Ok(record)
}

fn ensure_management_actor(actor: &Actor) -> TalosResult<()> {
    if actor.auth_disabled || actor.user_id.trim().is_empty() {
        return Err(unauthenticated());
    }
    Ok(())
}

fn validate_display_name(name: &str) -> TalosResult<()> {
    if name.trim().is_empty() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Agent node display name is required",
        ));
    }
    Ok(())
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn unauthenticated() -> TalosError {
    TalosError::new(
        ErrorCode::Unauthenticated,
        "Agent node authentication failed",
    )
}

fn not_found() -> TalosError {
    TalosError::new(ErrorCode::ResourceNotFound, "Agent node not found")
}

fn unavailable() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "This operation requires Talos Connections.",
    )
}

fn denied() -> TalosError {
    TalosError::new(
        ErrorCode::PermissionDenied,
        "Personal products operate only their embedded Worker.",
    )
}

fn local_only(node_id: &str) -> TalosResult<()> {
    if node_id == "embedded" {
        Ok(())
    } else {
        Err(denied())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use talos_auth::UserRole;
    use talos_store::node::SqliteNodeStore;

    #[tokio::test]
    async fn admin_cannot_read_or_mutate_another_users_computer() {
        let storage = talos_store::in_memory_storage().await.unwrap();
        let store = Arc::new(SqliteNodeStore::new(&storage));
        let nodes = NodeAccess::local(store, Default::default());
        let alice = Actor::new("alice");
        let node_id = nodes
            .seed_remote_node_for_test(&alice, "Alice Computer", Some(NodeType::Managed), true)
            .await
            .unwrap();
        let admin = Actor::new("admin").with_role(UserRole::Admin);

        assert!(nodes
            .get_node(
                &admin,
                GetNodeRequest {
                    node_id: node_id.clone()
                }
            )
            .await
            .unwrap_err()
            .is_code(ErrorCode::ResourceNotFound));
        assert!(nodes
            .read_computer(
                &admin,
                GetNodeRequest {
                    node_id: node_id.clone()
                }
            )
            .await
            .unwrap_err()
            .is_code(ErrorCode::ResourceNotFound));
        assert!(nodes
            .rename_computer(
                &admin,
                RenameComputerRequest {
                    node_id: node_id.clone(),
                    display_name: "Renamed by admin".into(),
                },
            )
            .await
            .unwrap_err()
            .is_code(ErrorCode::ResourceNotFound));
        assert!(nodes
            .set_computer_status(
                &admin,
                SetComputerStatusRequest {
                    node_id: node_id.clone(),
                    status: NodeStatus::Disabled,
                },
            )
            .await
            .unwrap_err()
            .is_code(ErrorCode::ResourceNotFound));
        assert!(nodes
            .node_type(&admin, &node_id)
            .await
            .unwrap_err()
            .is_code(ErrorCode::ResourceNotFound));
    }

    #[tokio::test]
    async fn owned_node_accepts_embedded_local_computer_for_authenticated_actor() {
        let storage = talos_store::in_memory_storage().await.unwrap();
        let store = Arc::new(SqliteNodeStore::new(&storage));
        store.upsert_embedded(NodeStatus::Enabled, 1).await.unwrap();
        let nodes = NodeAccess::local(store, Default::default());
        let alice = Actor::new("alice");

        let info = nodes
            .get_node(
                &alice,
                GetNodeRequest {
                    node_id: "embedded".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(info.node_id, "embedded");
        assert_eq!(info.mode, NodeMode::Embedded);
    }
}
