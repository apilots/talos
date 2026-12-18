//! Core `SwarmService` lifecycle and user-facing Swarm operations.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::Duration;

use talos_agent_store::swarm::{BoardListQuery, CreateSwarmParams, ReopenSwarmParams, SwarmStore};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_guard_task::{GuardTaskHandle, GuardTaskSpec, GuardTasks};
use talos_types::{
    SwarmBoardListRequest, SwarmBoardListResponse, SwarmConfirmRequest, SwarmConfirmResponse,
    SwarmGetRequest, SwarmGetResponse, SwarmListRequest, SwarmListResponse,
    SwarmMemberActivityState, SwarmResumeRequest, SwarmResumeResponse, SwarmStartRequest,
    SwarmStartResponse, SwarmStatus, SwarmToolRole, DEFAULT_SWARM_MAX_CONCURRENCY,
};
use tokio::sync::Mutex;
use uuid::Uuid;

use super::member_ops::now_ts;
use super::reconciler::SwarmReconciler;
use super::templates::normalize_recipient_filter;
use super::turn_port::SwarmTurnPort;
use crate::ports::{SwarmRuntimePorts, SwarmSession, SwarmSessionPort, SwarmTimelinePort};
use talos_auth::Actor;

pub(super) const DEFAULT_STALL_TIMEOUT_SECS: i64 = 30;
const RECONCILER_INTERVAL_SECS: u64 = 15;

pub struct SwarmService {
    pub(super) store: Arc<SwarmStore>,
    execution_node_id: String,
    pub(super) sessions: Arc<dyn SwarmSessionPort>,
    pub(super) turns: Arc<dyn SwarmTurnPort>,
    pub(super) timeline: Arc<dyn SwarmTimelinePort>,
    pub(super) max_active_subagent_turns: std::num::NonZeroU32,
    guard_tasks: GuardTasks,
    reconciler_handle: OnceLock<GuardTaskHandle>,
    pub(super) reconcile_lock: Mutex<()>,
    pub(super) settlement_lock: Mutex<()>,
    pub(super) resume_pending: StdMutex<BTreeSet<(String, String)>>,
    pub(super) stall_timeout_secs: AtomicI64,
}

impl SwarmService {
    pub fn new_executing(
        store: Arc<SwarmStore>,
        execution_node_id: String,
        ports: SwarmRuntimePorts,
    ) -> TalosResult<Arc<Self>> {
        let service = Self::build(store, execution_node_id, ports);
        let handle = service.guard_tasks.register(
            GuardTaskSpec {
                name: "swarm-reconciler",
                interval: Duration::from_secs(RECONCILER_INTERVAL_SECS),
                run_on_start: true,
            },
            SwarmReconciler::new(Arc::downgrade(&service)),
        )?;
        let _ = service.reconciler_handle.set(handle);
        Ok(service)
    }

    fn build(
        store: Arc<SwarmStore>,
        execution_node_id: String,
        ports: SwarmRuntimePorts,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            execution_node_id,
            sessions: ports.sessions,
            turns: ports.turns,
            timeline: ports.timeline,
            max_active_subagent_turns: ports.max_active_subagent_turns,
            guard_tasks: GuardTasks::default(),
            reconciler_handle: OnceLock::new(),
            reconcile_lock: Mutex::new(()),
            settlement_lock: Mutex::new(()),
            resume_pending: StdMutex::new(BTreeSet::new()),
            stall_timeout_secs: AtomicI64::new(DEFAULT_STALL_TIMEOUT_SECS),
        })
    }

    pub fn execution_node_id(&self) -> &str {
        &self.execution_node_id
    }

    /// Verify a control-plane route without granting access to adjacent Sessions.
    pub async fn ensure_routed_session(
        &self,
        actor: &Actor,
        coordinator_session_id: &str,
        workspace_id: &str,
    ) -> TalosResult<()> {
        let session = self
            .sessions
            .load_session(actor, coordinator_session_id)
            .await?;
        self.ensure_local_worker(&session)?;
        if session.workspace_id != workspace_id || session.user_id != actor.user_id {
            return Err(TalosError::authorization_denied());
        }
        Ok(())
    }

    /// Validate the membership of a previously authorized Session before the
    /// ordinary Turn owner accepts a user's approval reply. No board/state leak.
    pub async fn ensure_member_binding(
        &self,
        session_id: &str,
        node_id: &str,
        root_session_id: &str,
        user_id: &str,
    ) -> TalosResult<()> {
        if node_id != self.execution_node_id {
            return Err(TalosError::authorization_denied());
        }
        let member = self
            .store
            .get_member_by_session(session_id)
            .await?
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::InvalidRequest,
                    format!("session '{session_id}' is controlled by its parent agent"),
                )
            })?;
        self.store
            .get_swarm_for_coordinator(&member.swarm_id, root_session_id, user_id)
            .await?
            .map(|_| ())
            .ok_or_else(TalosError::authorization_denied)
    }

    pub async fn shutdown(&self) {
        if let Err(err) = self.guard_tasks.shutdown().await {
            talos_logging::report_error(&err);
        }
    }

    pub fn wake(&self) {
        if let Some(handle) = self.reconciler_handle.get() {
            handle.wake();
        }
    }

    #[cfg(feature = "test-support")]
    pub fn set_stall_timeout_secs(&self, secs: i64) {
        self.stall_timeout_secs
            .store(secs.max(0), Ordering::Relaxed);
    }

    pub(super) fn stall_timeout_secs(&self) -> i64 {
        self.stall_timeout_secs.load(Ordering::Relaxed)
    }

    pub(super) fn ensure_local_worker(&self, session: &SwarmSession) -> TalosResult<()> {
        if session.execution_node_id == self.execution_node_id {
            return Ok(());
        }
        Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Swarm execution requires the local Worker that owns this session.",
        ))
    }

    pub async fn tool_role(&self, session_id: &str) -> TalosResult<SwarmToolRole> {
        if let Some(member) = self.store.get_member_by_session(session_id).await? {
            if member.activity_state != SwarmMemberActivityState::Removed
                && self
                    .store
                    .get_swarm(&member.swarm_id)
                    .await?
                    .is_some_and(|s| s.status.is_active_or_pending())
            {
                return Ok(SwarmToolRole::Member);
            }
            return Ok(SwarmToolRole::Hidden);
        }
        if self
            .store
            .get_active_or_pending_for_session(session_id)
            .await?
            .is_some()
        {
            return Ok(SwarmToolRole::Coordinator);
        }
        Ok(SwarmToolRole::Hidden)
    }

    pub async fn ensure_session_deletable(&self, session_id: &str) -> TalosResult<()> {
        if let Some(swarm) = self
            .store
            .get_active_or_pending_for_session(session_id)
            .await?
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                format!(
                    "Session has an active or pending swarm '{}' and cannot be deleted.",
                    swarm.swarm_id
                ),
            ));
        }
        Ok(())
    }

    pub async fn start(
        &self,
        actor: &Actor,
        request: SwarmStartRequest,
    ) -> TalosResult<SwarmStartResponse> {
        if request.client_request_id.trim().is_empty() || request.objective.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Swarm clientRequestId and objective must not be empty.",
            ));
        }
        let session = self
            .sessions
            .load_session(actor, &request.coordinator_session_id)
            .await?;
        self.sessions
            .ensure_execution_supported(&session.id)
            .await?;
        self.ensure_local_worker(&session)?;
        self.ensure_kernel_provider(&session, None).await?;
        let title = request
            .title
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| request.objective.chars().take(60).collect());
        let created = self
            .store
            .create_swarm(CreateSwarmParams {
                swarm_id: format!("swarm_{}", Uuid::now_v7().simple()),
                user_id: session.user_id,
                coordinator_session_id: session.id,
                client_request_id: request.client_request_id,
                title,
                objective: request.objective,
                max_concurrency: request
                    .max_concurrency
                    .unwrap_or(DEFAULT_SWARM_MAX_CONCURRENCY)
                    .max(1),
                budget: request.budget,
                coordinator_token_baseline: session.usage.tokens.total_tokens,
                created_at: now_ts(),
            })
            .await?;
        if created.created {
            self.publish_swarm_card(&created.swarm, None, None).await?;
        }
        Ok(SwarmStartResponse {
            swarm: created.swarm.to_summary(),
        })
    }

    pub async fn confirm(
        &self,
        actor: &Actor,
        request: SwarmConfirmRequest,
    ) -> TalosResult<SwarmConfirmResponse> {
        let (swarm, _) = self
            .load_authorized_swarm(actor, &request.coordinator_session_id, &request.swarm_id)
            .await?;
        if swarm.status == SwarmStatus::Active {
            return Ok(SwarmConfirmResponse {
                swarm: swarm.to_summary(),
            });
        }
        let confirmed = self.store.confirm_plan(&swarm.swarm_id).await?;
        self.publish_swarm_card(&confirmed, None, None).await?;
        self.wake();
        Ok(SwarmConfirmResponse {
            swarm: confirmed.to_summary(),
        })
    }

    pub async fn resume(
        &self,
        actor: &Actor,
        request: SwarmResumeRequest,
    ) -> TalosResult<SwarmResumeResponse> {
        if request.objective.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Swarm objective must not be empty.",
            ));
        }
        let (swarm, coord_session) = self
            .load_authorized_swarm(actor, &request.coordinator_session_id, &request.swarm_id)
            .await?;
        self.sessions
            .ensure_execution_supported(&coord_session.id)
            .await?;
        self.ensure_local_worker(&coord_session)?;
        self.ensure_kernel_provider(&coord_session, None).await?;
        let objective = request.objective;
        let divider_body = swarm
            .plan_confirmed
            .then(|| format!("New turn objective: {objective}"));
        let (reopened, divider) = {
            // Serialize reopen + divider + cursor advancement against the background reconciler
            // so standing Waiting members can never wake spuriously on a previous turn's post.
            let _reconcile_guard = self.reconcile_lock.lock().await;
            self.store
                .reopen_swarm(
                    ReopenSwarmParams {
                        swarm_id: swarm.swarm_id,
                        title: request.title,
                        objective,
                        max_concurrency: request.max_concurrency,
                        budget: request.budget,
                    },
                    divider_body,
                )
                .await?
        };
        let resumed_seq = divider.map_or(reopened.latest_seq, |post| post.seq);
        let standing_members = self
            .store
            .list_members(&reopened.swarm_id)
            .await?
            .into_iter()
            .filter(|m| m.activity_state != SwarmMemberActivityState::Removed)
            .map(|m| m.member_name)
            .collect();
        self.publish_swarm_card(&reopened, None, None).await?;
        if reopened.status == SwarmStatus::Active {
            self.wake();
        }
        Ok(SwarmResumeResponse {
            swarm: reopened.to_summary(),
            resumed_seq,
            standing_members,
        })
    }

    pub async fn list_for_session(
        &self,
        actor: &Actor,
        request: SwarmListRequest,
    ) -> TalosResult<SwarmListResponse> {
        let session = self
            .sessions
            .load_session(actor, &request.coordinator_session_id)
            .await?;
        self.ensure_local_worker(&session)?;
        let swarms = self
            .store
            .list_swarms_for_session(&request.coordinator_session_id)
            .await?
            .into_iter()
            .map(|s| s.to_summary())
            .collect();
        Ok(SwarmListResponse { swarms })
    }

    pub async fn get(
        &self,
        actor: &Actor,
        request: SwarmGetRequest,
    ) -> TalosResult<SwarmGetResponse> {
        let (swarm, _) = self
            .load_authorized_swarm(actor, &request.coordinator_session_id, &request.swarm_id)
            .await?;
        let (members, pending_approval_count) = self.load_member_infos(&swarm.swarm_id).await?;
        Ok(SwarmGetResponse {
            swarm: swarm.to_summary(),
            members,
            pending_approval_count,
        })
    }

    pub async fn list_board(
        &self,
        actor: &Actor,
        request: SwarmBoardListRequest,
    ) -> TalosResult<SwarmBoardListResponse> {
        let (swarm, _) = self
            .load_authorized_swarm(actor, &request.coordinator_session_id, &request.swarm_id)
            .await?;
        self.store
            .list_board_posts(BoardListQuery {
                swarm_id: swarm.swarm_id,
                after_seq: request.after_seq,
                before_seq: request.before_seq,
                limit: request.limit.unwrap_or(50),
                sender: request.sender,
                recipient: request.recipient.map(|r| normalize_recipient_filter(&r)),
            })
            .await
    }
}
