//! Core `SwarmService` lifecycle and user-facing Swarm operations.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::Duration;

use talos_agent_store::swarm::{BoardListQuery, CreateSwarmParams, ReopenSwarmParams, SwarmStore};
use talos_coordinator::AgentCoordinator;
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
use crate::access::ResourceAccessService;
use crate::session::SessionService;
use crate::turn::TurnService;
use crate::{Actor, TimelineEventService};

pub(super) const DEFAULT_STALL_TIMEOUT_SECS: i64 = 30;
const RECONCILER_INTERVAL_SECS: u64 = 15;

pub struct SwarmService {
    pub(super) store: Arc<SwarmStore>,
    pub(super) coordinator: Arc<dyn AgentCoordinator>,
    pub(super) access: ResourceAccessService,
    pub(super) sessions: Arc<SessionService>,
    pub(super) turns: TurnService,
    pub(super) timeline: Arc<TimelineEventService>,
    pub(super) max_active_subagent_turns: std::num::NonZeroU32,
    pub(super) executes: bool,
    guard_tasks: GuardTasks,
    reconciler_handle: OnceLock<GuardTaskHandle>,
    pub(super) reconcile_lock: Mutex<()>,
    pub(super) settlement_lock: Mutex<()>,
    pub(super) resume_pending: StdMutex<BTreeSet<(String, String)>>,
    pub(super) stall_timeout_secs: AtomicI64,
}

impl SwarmService {
    pub(crate) fn new_executing(
        store: Arc<SwarmStore>,
        coordinator: Arc<dyn AgentCoordinator>,
        access: ResourceAccessService,
        sessions: Arc<SessionService>,
        turns: TurnService,
        timeline: Arc<TimelineEventService>,
        max_active_subagent_turns: std::num::NonZeroU32,
    ) -> TalosResult<Arc<Self>> {
        let service = Self::build(
            store,
            coordinator,
            access,
            sessions,
            turns,
            timeline,
            max_active_subagent_turns,
            true,
        );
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

    pub(crate) fn new_definitions_only(
        store: Arc<SwarmStore>,
        coordinator: Arc<dyn AgentCoordinator>,
        access: ResourceAccessService,
        sessions: Arc<SessionService>,
        turns: TurnService,
        timeline: Arc<TimelineEventService>,
        max_active_subagent_turns: std::num::NonZeroU32,
    ) -> Arc<Self> {
        Self::build(
            store,
            coordinator,
            access,
            sessions,
            turns,
            timeline,
            max_active_subagent_turns,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        store: Arc<SwarmStore>,
        coordinator: Arc<dyn AgentCoordinator>,
        access: ResourceAccessService,
        sessions: Arc<SessionService>,
        turns: TurnService,
        timeline: Arc<TimelineEventService>,
        max_active_subagent_turns: std::num::NonZeroU32,
        executes: bool,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            coordinator,
            access,
            sessions,
            turns,
            timeline,
            max_active_subagent_turns,
            executes,
            guard_tasks: GuardTasks::default(),
            reconciler_handle: OnceLock::new(),
            reconcile_lock: Mutex::new(()),
            settlement_lock: Mutex::new(()),
            resume_pending: StdMutex::new(BTreeSet::new()),
            stall_timeout_secs: AtomicI64::new(DEFAULT_STALL_TIMEOUT_SECS),
        })
    }

    pub(crate) fn store(&self) -> &Arc<SwarmStore> {
        &self.store
    }

    pub(crate) async fn shutdown(&self) {
        if let Err(err) = self.guard_tasks.shutdown().await {
            talos_logging::report_error(&err);
        }
    }

    pub(crate) fn wake(&self) {
        if let Some(handle) = self.reconciler_handle.get() {
            handle.wake();
        }
    }

    #[cfg(test)]
    pub(crate) fn set_stall_timeout_secs(&self, secs: i64) {
        self.stall_timeout_secs
            .store(secs.max(0), Ordering::Relaxed);
    }

    pub(super) fn stall_timeout_secs(&self) -> i64 {
        self.stall_timeout_secs.load(Ordering::Relaxed)
    }

    pub(super) fn ensure_local_worker(
        session: &talos_store::session::SessionRecord,
    ) -> TalosResult<()> {
        if session.execution_node_id == "embedded" {
            return Ok(());
        }
        Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Swarm execution requires the local Worker that owns this session.",
        ))
    }

    pub(super) fn ensure_executes(&self) -> TalosResult<()> {
        if self.executes {
            Ok(())
        } else {
            Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "This management entry does not own Swarm execution.",
            ))
        }
    }

    pub(crate) async fn tool_role(&self, session_id: &str) -> TalosResult<SwarmToolRole> {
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

    pub(crate) async fn ensure_session_deletable(&self, session_id: &str) -> TalosResult<()> {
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

    pub(crate) async fn start(
        &self,
        actor: &Actor,
        request: SwarmStartRequest,
    ) -> TalosResult<SwarmStartResponse> {
        self.ensure_executes()?;
        if request.client_request_id.trim().is_empty() || request.objective.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Swarm clientRequestId and objective must not be empty.",
            ));
        }
        let session = self
            .access
            .load_session(actor, &request.coordinator_session_id)
            .await?;
        self.sessions
            .ensure_execution_supported(&session.id)
            .await?;
        Self::ensure_local_worker(&session)?;
        self.ensure_kernel_provider(&session, None).await?;
        if let Some(existing) = self
            .store
            .get_active_or_pending_for_session(&session.id)
            .await?
        {
            if existing.client_request_id == request.client_request_id {
                return Ok(SwarmStartResponse {
                    swarm: existing.to_summary(),
                });
            }
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Session already has an active or pending swarm.",
            ));
        }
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

    pub(crate) async fn confirm(
        &self,
        actor: &Actor,
        request: SwarmConfirmRequest,
    ) -> TalosResult<SwarmConfirmResponse> {
        self.ensure_executes()?;
        let (swarm, _) = self.load_authorized_swarm(actor, &request.swarm_id).await?;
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

    pub(crate) async fn resume(
        &self,
        actor: &Actor,
        request: SwarmResumeRequest,
    ) -> TalosResult<SwarmResumeResponse> {
        self.ensure_executes()?;
        if request.objective.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Swarm objective must not be empty.",
            ));
        }
        let (swarm, coord_session) = self.load_authorized_swarm(actor, &request.swarm_id).await?;
        self.sessions
            .ensure_execution_supported(&coord_session.id)
            .await?;
        Self::ensure_local_worker(&coord_session)?;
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

    pub(crate) async fn list_for_session(
        &self,
        actor: &Actor,
        request: SwarmListRequest,
    ) -> TalosResult<SwarmListResponse> {
        self.access
            .load_session(actor, &request.coordinator_session_id)
            .await?;
        let swarms = self
            .store
            .list_swarms_for_session(&request.coordinator_session_id)
            .await?
            .into_iter()
            .map(|s| s.to_summary())
            .collect();
        Ok(SwarmListResponse { swarms })
    }

    pub(crate) async fn get(
        &self,
        actor: &Actor,
        request: SwarmGetRequest,
    ) -> TalosResult<SwarmGetResponse> {
        let (swarm, _) = self.load_authorized_swarm(actor, &request.swarm_id).await?;
        let (members, pending_approval_count) = self.load_member_infos(&swarm.swarm_id).await?;
        Ok(SwarmGetResponse {
            swarm: swarm.to_summary(),
            members,
            pending_approval_count,
        })
    }

    pub(crate) async fn list_board(
        &self,
        actor: &Actor,
        request: SwarmBoardListRequest,
    ) -> TalosResult<SwarmBoardListResponse> {
        let (swarm, _) = self.load_authorized_swarm(actor, &request.swarm_id).await?;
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
