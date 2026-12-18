//! `PlanPreview` and `Add` member spawning actions.

use talos_agent_store::swarm::{AppendBoardPostParams, SwarmRecord};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::session::SessionRecord;
use talos_types::{
    AgentCaller, ModelSelection, SwarmBoardPostKind, SwarmBudget, SwarmControlResult,
    SwarmMemberActivityState, SwarmMemberRole, SwarmPlanMemberSpec, SwarmPlanPreview, SwarmStatus,
    SwarmWorkspaceMode,
};

use super::member_ops::now_ts;
use super::member_spawn::SpawnBatch;
use super::templates::{
    build_swarm_agent_path, format_initial_brief, normalize_member_name, paths_overlap,
    RoleCardinality, SwarmRoleTemplate,
};
use super::SwarmService;

pub(super) struct PlanPreviewArgs {
    pub objective: String,
    pub success_criteria: Vec<String>,
    pub members: Vec<SwarmPlanMemberSpec>,
    pub max_concurrency: Option<u32>,
    pub budget: Option<SwarmBudget>,
    pub cost_warning: Option<String>,
    pub rationale: Option<String>,
}

pub(super) struct AddMemberArgs {
    pub name: String,
    pub count: Option<u32>,
    pub role: Option<SwarmMemberRole>,
    pub model_selection: Option<ModelSelection>,
    pub workspace_mode: Option<SwarmWorkspaceMode>,
    pub owned_paths: Vec<String>,
    pub exclusions: Vec<String>,
    pub dependencies: Vec<String>,
    pub dod: Vec<String>,
    pub checks: Vec<String>,
    pub brief: String,
}

impl SwarmService {
    pub(super) async fn handle_plan_preview(
        &self,
        swarm: &SwarmRecord,
        coord_session: &SessionRecord,
        caller: &AgentCaller,
        args: PlanPreviewArgs,
    ) -> TalosResult<SwarmControlResult> {
        if swarm.status != SwarmStatus::PendingConfirmation {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Swarm plan preview can only be updated while awaiting confirmation.",
            ));
        }
        if args.objective.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Plan preview objective must not be empty.",
            ));
        }
        for spec in &args.members {
            self.ensure_kernel_provider(coord_session, spec.model_selection.as_ref())
                .await?;
        }
        self.ensure_tree_node_capacity(&coord_session.id, args.members.len())
            .await?;
        let max_conc = args.max_concurrency.unwrap_or(swarm.max_concurrency).max(1);
        let budget = args.budget.or_else(|| swarm.budget.clone());
        let preview = SwarmPlanPreview {
            objective: args.objective,
            success_criteria: args.success_criteria,
            members: args.members,
            max_concurrency: max_conc,
            budget: budget.clone(),
            cost_warning: args.cost_warning,
            rationale: args.rationale,
        };
        let updated = self
            .store
            .set_plan_preview(&swarm.swarm_id, &preview, max_conc, budget.as_ref())
            .await?;
        self.publish_swarm_card(&updated, Some(&caller.turn_id), None)
            .await?;
        Ok(SwarmControlResult::PlanPreview {
            swarm: updated.to_summary(),
        })
    }

    pub(super) async fn handle_add_members(
        &self,
        swarm: &SwarmRecord,
        coord_session: &SessionRecord,
        caller: &AgentCaller,
        args: AddMemberArgs,
    ) -> TalosResult<SwarmControlResult> {
        let _admission = self.reconcile_lock.lock().await;
        let swarm = self
            .store
            .get_swarm(&swarm.swarm_id)
            .await?
            .ok_or_else(|| TalosError::new(ErrorCode::ResourceNotFound, "Swarm not found."))?;
        Self::require_active_swarm(&swarm)?;
        let now = now_ts();
        if self.is_swarm_budget_exceeded(&swarm, now).await? {
            return Err(TalosError::new(
                ErrorCode::SessionBudgetExceeded,
                "Swarm token or duration budget has been exceeded.",
            ));
        }
        let count = args.count.unwrap_or(1);
        if count == 0 || args.brief.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Member count must be >= 1 and brief must not be empty.",
            ));
        }
        let role = args.role.unwrap_or(SwarmMemberRole::Worker);
        let template = SwarmRoleTemplate::for_role(role);
        let workspace_mode = args
            .workspace_mode
            .unwrap_or(template.default_workspace_mode);
        self.ensure_kernel_provider(coord_session, args.model_selection.as_ref())
            .await?;

        let base_name = normalize_member_name(&args.name)?;
        let names: Vec<String> = if count == 1 {
            vec![base_name]
        } else {
            (1..=count)
                .map(|idx| normalize_member_name(&format!("{base_name}-{idx}")))
                .collect::<TalosResult<_>>()?
        };

        let existing = self.store.list_members(&swarm.swarm_id).await?;
        if template.cardinality == RoleCardinality::Single
            && (names.len() > 1
                || existing.iter().any(|m| {
                    m.activity_state != SwarmMemberActivityState::Removed && m.role == role
                }))
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                format!(
                    "Role '{}' allows at most one active member per swarm.",
                    template.role_tag
                ),
            ));
        }

        let mut targets = Vec::with_capacity(names.len());
        for member_name in &names {
            let path = build_swarm_agent_path(&swarm.swarm_id, member_name)?;
            self.turns.validate_subagent_depth(&path)?;
            if existing
                .iter()
                .any(|m| &m.member_name == member_name || m.agent_path == path)
                || targets.iter().any(|(_, p)| p == &path)
            {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    format!("Swarm member '{member_name}' already exists."),
                ));
            }
            targets.push((member_name.clone(), path));
        }

        if !args.owned_paths.is_empty() {
            if targets.len() > 1 {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Multiple homogeneous members cannot share identical ownedPaths.",
                ));
            }
            for active in existing
                .iter()
                .filter(|m| m.activity_state != SwarmMemberActivityState::Removed)
            {
                if paths_overlap(&args.owned_paths, &active.owned_paths) {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        format!(
                            "ownedPaths overlap with active swarm member '{}'.",
                            active.member_name
                        ),
                    ));
                }
            }
        }

        self.ensure_tree_node_capacity(&coord_session.id, targets.len())
            .await?;
        self.turns
            .validate_subagent_agent(
                &coord_session.agent_id,
                &coord_session.user_id,
                &coord_session.execution_node_id,
            )
            .await?;
        let parent_info = self.sessions.session_info(coord_session).await?;

        let brief = AppendBoardPostParams {
            swarm_id: swarm.swarm_id.clone(),
            sender: "coordinator".into(),
            recipients: names.iter().map(|n| format!("@{n}")).collect(),
            kind: SwarmBoardPostKind::Brief,
            outcome: None,
            reply_to_seq: None,
            body: format_initial_brief(
                &names,
                template,
                workspace_mode,
                &args.owned_paths,
                &args.exclusions,
                &args.dependencies,
                &args.dod,
                &args.checks,
                &args.brief,
            ),
            evidence: None,
            created_at: now,
            wake_coordinator: false,
        };
        let batch = SpawnBatch {
            swarm_id: &swarm.swarm_id,
            coord_session,
            turn_ref: caller.turn_ref(),
            parent_model: parent_info.model_selection,
            model_selection: args.model_selection.clone(),
            role,
            workspace_mode,
            owned_paths: &args.owned_paths,
            exclusions: &args.exclusions,
            created_at: now,
        };
        let (added_members, post) = self.spawn_members(&batch, targets, brief).await?;
        self.wake();
        Ok(SwarmControlResult::Add {
            swarm_id: swarm.swarm_id.clone(),
            added_members,
            brief_seq: post.seq,
        })
    }
}
