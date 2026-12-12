use super::{Actor, CreateSessionRequest, ResourceAccessService};
use async_trait::async_trait;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use talos_error::TalosResult;
use talos_store::project::{ProjectRecord, ProjectStore};
use talos_store::session::{
    AccumulateSessionUsageParams, PatchSessionParams, SessionQuery, SessionRecord, SessionStore,
    SessionSummary,
};
use talos_types::talos::{SessionSource, SessionSourceProvider, SessionSourceType};
use talos_types::{
    AgentTurnRef, ModelRef, ModelSelection, ProjectPatch, SessionConf, SessionListRequest,
    TalosConfig, DEFAULT_SESSION_TITLE,
};

use crate::test_support::NoopAgentCoordinator;

#[derive(Default)]
struct RecordingSessionStore {
    legacy_sessions: Mutex<std::collections::BTreeSet<String>>,
    listed_queries: Mutex<Vec<SessionQuery>>,
    records: Mutex<Vec<SessionRecord>>,
    deleted_sessions: Mutex<Vec<String>>,
    projects: Mutex<Vec<ProjectRecord>>,
}

impl RecordingSessionStore {
    fn from_records(records: Vec<SessionRecord>) -> Self {
        Self {
            legacy_sessions: Default::default(),
            listed_queries: Mutex::new(Vec::new()),
            records: Mutex::new(records),
            deleted_sessions: Mutex::new(Vec::new()),
            projects: Mutex::new(Vec::new()),
        }
    }
}

async fn recording_session_service(
    store: Arc<RecordingSessionStore>,
) -> Arc<crate::session::SessionService> {
    let mut config = TalosConfig::default();
    config.llm.model = "default".to_string();
    config.llm.anthropic.models = vec![talos_config::ProviderModelConfig {
        reasoning_replay: Default::default(),
        reasoning_efforts: None,
        request_parameters: Default::default(),
        id: config.llm.model.clone(),
        name: "Default test model".to_string(),
        context_window: 32_768,
        reasoning: false,
        reasoning_effort: Default::default(),
        speed: Default::default(),
        input: Vec::new(),
        cost: Default::default(),
    }];
    Arc::new(crate::test_support::session_service(store.clone(), store, config).await)
}

async fn recording_access_service(
    coordinator: Arc<dyn talos_coordinator::AgentCoordinator>,
    store: Arc<RecordingSessionStore>,
) -> ResourceAccessService {
    let sessions = recording_session_service(store.clone()).await;
    let projects = Arc::new(crate::project::ProjectService::new(store));
    let mut config = TalosConfig::default();
    config.llm.model = "default".into();
    config.llm.anthropic.models = vec![talos_config::ProviderModelConfig {
        reasoning_replay: Default::default(),
        reasoning_efforts: None,
        request_parameters: Default::default(),
        id: "default".into(),
        name: "Default test model".into(),
        context_window: 32_768,
        reasoning: false,
        reasoning_effort: Default::default(),
        speed: Default::default(),
        input: Vec::new(),
        cost: Default::default(),
    }];
    ResourceAccessService::with_services(
        crate::test_support::with_environment(coordinator, config).await,
        sessions,
        projects,
        false,
        None,
    )
}

#[async_trait]
impl SessionStore for RecordingSessionStore {
    async fn ensure_worker_execution_session(&self, session_id: &str) -> TalosResult<()> {
        if self.legacy_sessions.lock().unwrap().contains(session_id) {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "This Session is read-only history.",
            ));
        }
        Ok(())
    }

    async fn set_generated_title(
        &self,
        _identity: &talos_agent_api::AgentTurnRef,
        _title: &str,
    ) -> TalosResult<bool> {
        Ok(false)
    }

    async fn insert_session_record(&self, record: &SessionRecord) -> TalosResult<()> {
        self.records.lock().unwrap().push(record.clone());
        Ok(())
    }

    async fn get_session_record(&self, session_id: &str) -> TalosResult<Option<SessionRecord>> {
        Ok(self
            .records
            .lock()
            .unwrap()
            .iter()
            .find(|record| record.id == session_id)
            .cloned())
    }

    async fn get_subagent_record(
        &self,
        tree_root_session_id: &str,
        agent_path: &talos_types::AgentPath,
    ) -> TalosResult<Option<SessionRecord>> {
        Ok(self
            .records
            .lock()
            .unwrap()
            .iter()
            .find(|record| match &record.tree_identity {
                talos_store::session::SessionTreeIdentity::Subagent {
                    tree_root_session_id: root,
                    path,
                    ..
                } => root == tree_root_session_id && path == agent_path,
                talos_store::session::SessionTreeIdentity::Primary => false,
            })
            .cloned())
    }

    async fn list_session_records(&self, query: &SessionQuery) -> TalosResult<Vec<SessionRecord>> {
        self.listed_queries.lock().unwrap().push(query.clone());
        let offset = query.offset.unwrap_or_default();
        let limit = query.limit.unwrap_or(usize::MAX);
        Ok(self
            .records
            .lock()
            .unwrap()
            .iter()
            .filter(|record| {
                query
                    .user_id
                    .as_ref()
                    .is_none_or(|user_id| &record.user_id == user_id)
            })
            .filter(|record| {
                query
                    .project_id
                    .as_ref()
                    .is_none_or(|project_id| record.project_id.as_ref() == Some(project_id))
            })
            .skip(offset)
            .take(limit)
            .cloned()
            .collect())
    }

    async fn active_session_ids(
        &self,
        _session_ids: &[String],
    ) -> TalosResult<std::collections::BTreeSet<String>> {
        Ok(std::collections::BTreeSet::new())
    }

    async fn count_session_records(&self, query: &SessionQuery) -> TalosResult<usize> {
        Ok(self
            .records
            .lock()
            .unwrap()
            .iter()
            .filter(|record| {
                query
                    .user_id
                    .as_ref()
                    .is_none_or(|user_id| &record.user_id == user_id)
            })
            .count())
    }

    async fn summarize_sessions(&self, user_id: &str) -> TalosResult<SessionSummary> {
        let records = self.records.lock().unwrap();
        let (session_count, message_count) = records
            .iter()
            .filter(|record| record.user_id == user_id)
            .fold((0_u64, 0_u64), |(count, messages), record| {
                (count + 1, messages + record.message_count)
            });
        Ok(SessionSummary {
            session_count,
            message_count,
        })
    }

    async fn has_active_subagent_turn(&self, _tree_root_session_id: &str) -> TalosResult<bool> {
        Ok(false)
    }

    async fn has_nonterminal_turns(&self, _node_id: Option<&str>) -> TalosResult<bool> {
        Ok(false)
    }

    async fn patch_session(
        &self,
        params: PatchSessionParams,
    ) -> TalosResult<Option<SessionRecord>> {
        let mut records = self.records.lock().unwrap();
        let Some(stored) = records
            .iter_mut()
            .find(|stored| stored.id == params.session_id)
        else {
            return Ok(None);
        };
        use talos_store::session::SessionRecordPatch;
        match params.change {
            SessionRecordPatch::Settings {
                conf,
                current_directory,
                pinned,
            } => {
                stored.conf = conf;
                stored.current_directory = current_directory;
                if let Some(pinned) = pinned {
                    stored.pinned = pinned;
                }
                stored.last_activity = params.last_activity;
            }
            SessionRecordPatch::Pinned(pinned) => {
                stored.pinned = pinned;
            }
        }
        Ok(Some(stored.clone()))
    }

    async fn accumulate_session_usage(
        &self,
        params: AccumulateSessionUsageParams,
    ) -> TalosResult<Option<SessionRecord>> {
        let mut records = self.records.lock().unwrap();
        let Some(stored) = records
            .iter_mut()
            .find(|stored| stored.id == params.session_id)
        else {
            return Ok(None);
        };
        stored.usage.tokens.accumulate(&params.tokens);
        stored.last_activity = params.last_activity;
        Ok(Some(stored.clone()))
    }

    async fn clear_session_history(&self, session_id: &str, cleared_at: u64) -> TalosResult<bool> {
        let mut records = self.records.lock().unwrap();
        let Some(record) = records.iter_mut().find(|record| record.id == session_id) else {
            return Ok(false);
        };
        record.title = DEFAULT_SESSION_TITLE.to_string();
        record.last_activity = cleared_at;
        record.message_count = 0;
        record.latest_turn_seq = 0;
        record.memory_processed_until_event_seq = 0;
        record.usage = talos_types::SessionUsage::default();
        Ok(true)
    }

    async fn update_context_usage(
        &self,
        session_id: &str,
        context_usage: &talos_types::ContextUsage,
    ) -> TalosResult<bool> {
        let mut records = self.records.lock().unwrap();
        let Some(stored) = records.iter_mut().find(|stored| stored.id == session_id) else {
            return Ok(false);
        };
        stored.usage.context = Some(context_usage.clone());
        Ok(true)
    }

    async fn advance_memory_processed_until_event_seq(
        &self,
        session_id: &str,
        _expected_until_seq: u64,
        next_until_seq: u64,
    ) -> TalosResult<()> {
        if let Some(record) = self
            .records
            .lock()
            .unwrap()
            .iter_mut()
            .find(|record| record.id == session_id)
        {
            record.memory_processed_until_event_seq = next_until_seq;
        }
        Ok(())
    }

    async fn delete_session_record(&self, session_id: &str) -> TalosResult<bool> {
        self.deleted_sessions
            .lock()
            .unwrap()
            .push(session_id.to_string());
        let mut records = self.records.lock().unwrap();
        let len_before = records.len();
        records.retain(|record| record.id != session_id);
        Ok(records.len() != len_before)
    }

    async fn discard_unstarted_session(&self, _session_id: &str) -> TalosResult<bool> {
        unreachable!("This fixture does not discard Sessions.")
    }

    async fn delete_session_tree(&self, tree_root_session_id: &str) -> TalosResult<bool> {
        self.delete_session_record(tree_root_session_id).await
    }
}

#[async_trait]
impl ProjectStore for RecordingSessionStore {
    async fn list_projects(&self) -> TalosResult<Vec<ProjectRecord>> {
        Ok(self.projects.lock().unwrap().clone())
    }

    async fn get_project(&self, project_id: &str) -> TalosResult<Option<ProjectRecord>> {
        Ok(self
            .projects
            .lock()
            .unwrap()
            .iter()
            .find(|project| project.project_id == project_id)
            .cloned())
    }

    async fn count_projects_for_owner(&self, user_id: &str) -> TalosResult<u64> {
        Ok(self
            .projects
            .lock()
            .unwrap()
            .iter()
            .filter(|project| project.user_id == user_id)
            .count() as u64)
    }

    async fn create_project(&self, _name: &str, _directory: &Path) -> TalosResult<ProjectRecord> {
        unreachable!("not used in this test")
    }

    async fn create_project_for_owner(
        &self,
        _name: &str,
        _directory: &Path,
        _user_id: &str,
    ) -> TalosResult<ProjectRecord> {
        unreachable!("not used in this test")
    }

    async fn create_project_on_node(
        &self,
        name: &str,
        directory: &Path,
        user_id: &str,
        node_id: &str,
    ) -> TalosResult<ProjectRecord> {
        let mut project = self
            .create_project_for_owner(name, directory, user_id)
            .await?;
        project.execution_node_id = node_id.to_owned();
        Ok(project)
    }

    async fn patch_project(
        &self,
        _project_id: &str,
        _patch: &ProjectPatch,
    ) -> TalosResult<Option<ProjectRecord>> {
        unreachable!("not used in this test")
    }

    async fn delete_project(&self, _project_id: &str) -> TalosResult<()> {
        unreachable!("not used in this test")
    }
}

fn record_for(
    user_id: &str,
    session_id: &str,
    project_id: Option<String>,
    current_directory: Option<PathBuf>,
) -> SessionRecord {
    let conf = SessionConf {
        model_selection: Some(ModelSelection::without_reasoning(ModelRef {
            provider: "anthropic".to_string(),
            id: "default".to_string(),
        })),
        ..SessionConf::default()
    };
    SessionRecord {
        session_kind: talos_types::SessionKind::Standard,
        id: session_id.to_string(),
        agent_id: "default".to_string(),
        execution_node_id: "embedded".to_string(),
        tree_identity: talos_store::session::SessionTreeIdentity::Primary,
        title: DEFAULT_SESSION_TITLE.to_string(),
        user_id: user_id.to_string(),
        source_type: SessionSourceType::Http,
        source_provider: SessionSourceProvider::Http,
        channel_id: Some("web".to_string()),
        thread_id: None,
        environment: None,
        created_at: 0,
        last_activity: 0,
        message_count: 0,
        latest_turn_seq: 0,
        memory_processed_until_event_seq: 0,
        usage: talos_types::SessionUsage::default(),
        conf,
        workspace_id: "default".to_string(),
        project_id,
        current_directory,
        pinned: false,
    }
}

#[tokio::test]
async fn list_sessions_scopes_query_to_actor() {
    let store = Arc::new(RecordingSessionStore::from_records(vec![
        record_for("member-user", "session-1", None, None),
        record_for("other-user", "session-2", None, None),
    ]));
    let access = recording_access_service(Arc::new(NoopAgentCoordinator), store.clone()).await;

    let sessions = access
        .list_sessions(
            &Actor::regular("member-user"),
            SessionListRequest::default(),
        )
        .await
        .expect("list_sessions should succeed");

    assert_eq!(sessions.len(), 1);
    assert_eq!(
        store.listed_queries.lock().unwrap()[0].user_id.as_deref(),
        Some("member-user")
    );
}

#[tokio::test]
async fn regular_actor_cannot_load_another_users_session() {
    let store = Arc::new(RecordingSessionStore::from_records(vec![record_for(
        "other-user",
        "session-1",
        None,
        None,
    )]));
    let access = recording_access_service(Arc::new(NoopAgentCoordinator), store.clone()).await;

    let error = access
        .load_session(&Actor::regular("member-user"), "session-1")
        .await
        .expect_err("other user session should be hidden");
    assert!(error.is_code(talos_error::ErrorCode::ResourceNotFound));
}

#[tokio::test]
async fn retired_talo_history_uses_the_owners_current_cloud_access() {
    let mut session = record_for("owner", "archive", None, None);
    session.session_kind = talos_types::SessionKind::Talo;
    session.execution_node_id = "retired-worker".into();
    let store = Arc::new(RecordingSessionStore::from_records(vec![session]));
    let access = recording_access_service(Arc::new(NoopAgentCoordinator), store).await;
    let actor = Actor::regular("owner");
    assert!(access
        .load_session(&actor, "archive")
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::PermissionDenied));
    let actor = actor.with_user_type(talos_auth::UserType::Max);
    assert_eq!(
        access.load_session(&actor, "archive").await.unwrap().id,
        "archive"
    );
}

#[tokio::test]
async fn child_session_rejects_ordinary_external_access() {
    let mut child = record_for("member-user", "child-1", None, None);
    child.tree_identity = talos_store::session::SessionTreeIdentity::Subagent {
        parent: AgentTurnRef {
            session_id: "parent-1".to_string(),
            turn_id: "turn-parent".to_string(),
        },
        tree_root_session_id: "parent-1".to_string(),
        path: "/root/child_1".parse().unwrap(),
    };
    let root = record_for("member-user", "parent-1", None, None);
    let store = Arc::new(RecordingSessionStore::from_records(vec![child, root]));
    let access = recording_access_service(Arc::new(NoopAgentCoordinator), store).await;
    let actor = Actor::regular("member-user");

    assert_eq!(
        access
            .load_history_session(&actor, "child-1")
            .await
            .unwrap()
            .id,
        "child-1"
    );
    assert!(access
        .load_history_session(&Actor::regular("stranger"), "child-1")
        .await
        .is_err());
    assert!(access
        .load_session(&actor, "child-1")
        .await
        .is_err_and(|error| error.is_code(talos_error::ErrorCode::InvalidRequest)));
}

#[tokio::test]
async fn open_mode_actor_only_sees_anonymous_sessions() {
    let store = Arc::new(RecordingSessionStore::from_records(vec![
        record_for("anonymous", "session-anonymous", None, None),
        record_for("member-user", "session-member", None, None),
    ]));
    let access = recording_access_service(Arc::new(NoopAgentCoordinator), store.clone()).await;

    let sessions = access
        .list_sessions(&Actor::regular("anonymous"), SessionListRequest::default())
        .await
        .expect("list should succeed");

    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, "session-anonymous");
}

#[tokio::test]
async fn creating_session_uses_actor_user_id() {
    let store = Arc::new(RecordingSessionStore::default());
    let access = recording_access_service(Arc::new(NoopAgentCoordinator), store.clone()).await;
    let source = SessionSource::http();

    let session = access
        .create_session(
            &Actor::regular("member-user"),
            CreateSessionRequest {
                agent_id: None,
                node_id: None,
                session_id: "session-created".to_string(),
                source,
                model_selection: None,
                user_permission_mode: None,
                project_id: None,
                current_directory: None,
            },
        )
        .await
        .expect("session should be created");

    assert_eq!(session.user_id, "member-user");
    assert_eq!(session.execution_node_id, "embedded");
    assert_eq!(store.records.lock().unwrap()[0].user_id, "member-user");
}

#[tokio::test]
async fn legacy_history_is_local_only_even_for_the_same_authenticated_owner() {
    let store = Arc::new(RecordingSessionStore::from_records(vec![record_for(
        "owner", "old", None, None,
    )]));
    store.legacy_sessions.lock().unwrap().insert("old".into());
    let access = recording_access_service(Arc::new(NoopAgentCoordinator), store).await;
    let local = Actor::regular("owner");
    assert_eq!(access.load_session(&local, "old").await.unwrap().id, "old");
    let remote = local.with_request_origin(talos_auth::ProductRequestOrigin::RemoteProduct);
    assert!(access
        .load_session(&remote, "old")
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));
}
