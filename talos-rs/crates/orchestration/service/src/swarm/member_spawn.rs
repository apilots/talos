//! All-or-nothing member spawning for `Add` batches.
//!
//! Each member is materialized as subagent session -> optional worktree -> member row. When any
//! step of any member fails, everything already materialized in the batch is rolled back in
//! reverse order (worktree `Remove { force_discard }` -> member row -> session) so a failed `Add`
//! leaves no orphan sessions, worktrees, or `waiting` members behind.

use std::path::PathBuf;

use talos_error::TalosResult;
use talos_store::session::SessionRecord;
use talos_store::swarm::{AddMemberParams, AppendBoardPostParams};
use talos_types::talos::SessionSource;
use talos_types::{
    AgentPath, AgentTurnRef, ModelSelection, SessionConf, SwarmBoardPost, SwarmMemberActivityState,
    SwarmMemberInfo, SwarmMemberRole, SwarmWorkspaceMode, WorktreeCommand,
};

use super::SwarmService;
use crate::session::CreateSessionParams;

/// Batch-wide inputs shared by every member spawned by one `Add` call.
pub(super) struct SpawnBatch<'a> {
    pub swarm_id: &'a str,
    pub coord_session: &'a SessionRecord,
    pub turn_ref: AgentTurnRef,
    pub parent_model: ModelSelection,
    pub model_selection: Option<ModelSelection>,
    pub role: SwarmMemberRole,
    pub workspace_mode: SwarmWorkspaceMode,
    pub owned_paths: &'a [String],
    pub exclusions: &'a [String],
    pub created_at: i64,
}

/// Resources materialized for one member, tracked so they can be rolled back.
struct SpawnedMember {
    child: SessionRecord,
    checkout_root: Option<String>,
    member_name: Option<String>,
}

impl SwarmService {
    /// Spawns every target member and appends their `brief` post, or rolls everything back.
    pub(super) async fn spawn_members(
        &self,
        batch: &SpawnBatch<'_>,
        targets: Vec<(String, AgentPath)>,
        brief: AppendBoardPostParams,
    ) -> TalosResult<(Vec<SwarmMemberInfo>, SwarmBoardPost)> {
        let mut spawned = Vec::with_capacity(targets.len());
        let mut infos = Vec::with_capacity(targets.len());
        for (member_name, agent_path) in targets {
            match self
                .spawn_one_member(batch, member_name, agent_path, &mut spawned)
                .await
            {
                Ok(info) => infos.push(info),
                Err(err) => {
                    self.rollback_spawned(batch, spawned).await;
                    return Err(err);
                }
            }
        }
        match self.store.append_board_post(brief).await {
            Ok(post) => Ok((infos, post)),
            Err(err) => {
                self.rollback_spawned(batch, spawned).await;
                Err(err)
            }
        }
    }

    async fn spawn_one_member(
        &self,
        batch: &SpawnBatch<'_>,
        member_name: String,
        agent_path: AgentPath,
        spawned: &mut Vec<SpawnedMember>,
    ) -> TalosResult<SwarmMemberInfo> {
        let coord = batch.coord_session;
        let mut child_source = SessionSource::system();
        child_source.environment = coord.environment.clone();
        let child = self
            .sessions
            .create_subagent_session(
                CreateSessionParams {
                    session_id: None,
                    source: child_source,
                    user_id: coord.user_id.clone(),
                    target_agent: coord.agent_id.clone(),
                    execution_node_id: coord.execution_node_id.clone(),
                    model_selection: Some(batch.parent_model.clone()),
                    conf: Some(SessionConf {
                        model_selection: batch.model_selection.clone(),
                        user_permission_mode: coord.conf.user_permission_mode,
                    }),
                    workspace_id: coord.workspace_id.clone(),
                    project_id: coord.project_id.clone(),
                    current_directory: coord.current_directory.clone(),
                },
                batch.turn_ref.clone(),
                coord.id.clone(),
                agent_path.clone(),
            )
            .await?;
        spawned.push(SpawnedMember {
            child: child.clone(),
            checkout_root: None,
            member_name: None,
        });
        let checkout_root = if batch.workspace_mode == SwarmWorkspaceMode::Worktree {
            let root = self
                .place_member_worktree(coord, &child, batch.swarm_id)
                .await?;
            if let Some(entry) = spawned.last_mut() {
                entry.checkout_root.clone_from(&root);
            }
            root
        } else {
            None
        };
        let record = self
            .store
            .add_member(AddMemberParams {
                swarm_id: batch.swarm_id.to_owned(),
                member_name: member_name.clone(),
                session_id: child.id.clone(),
                agent_path,
                role: batch.role,
                workspace_mode: batch.workspace_mode,
                worktree_checkout_root: checkout_root,
                worktree_base_rev: None,
                owned_paths: batch.owned_paths.to_vec(),
                exclusions: batch.exclusions.to_vec(),
                activity_state: SwarmMemberActivityState::Waiting,
                created_at: batch.created_at,
            })
            .await?;
        if let Some(entry) = spawned.last_mut() {
            entry.member_name = Some(member_name);
        }
        Ok(record.to_info(child.conf.model_selection))
    }

    /// Best-effort reverse-order rollback; every step is attempted even if an earlier one fails.
    async fn rollback_spawned(&self, batch: &SpawnBatch<'_>, spawned: Vec<SpawnedMember>) {
        for entry in spawned.into_iter().rev() {
            let session_id = entry.child.id.clone();
            if let Some(checkout) = entry.checkout_root.as_deref() {
                if let Err(err) = self
                    .discard_member_worktree(batch, &entry.child, checkout)
                    .await
                {
                    tracing::warn!(%session_id, %err, "swarm add rollback: worktree discard failed");
                }
            }
            if let Some(name) = entry.member_name.as_deref() {
                if let Err(err) = self.store.delete_member(batch.swarm_id, name).await {
                    tracing::warn!(%session_id, %err, "swarm add rollback: member delete failed");
                }
            }
            if let Err(err) = self.sessions.delete_subagent_session(entry.child).await {
                tracing::warn!(%session_id, %err, "swarm add rollback: session delete failed");
            }
        }
    }

    async fn discard_member_worktree(
        &self,
        batch: &SpawnBatch<'_>,
        child: &SessionRecord,
        checkout: &str,
    ) -> TalosResult<()> {
        let mut target_record = child.clone();
        if let Some(root_dir) = self
            .sessions
            .resolve_working_directory(batch.coord_session)
            .await?
        {
            target_record.current_directory = Some(root_dir);
        }
        let op_id = format!(
            "swarm_rollback_{}_{}_{}",
            batch.swarm_id,
            child.id,
            uuid::Uuid::now_v7().simple()
        );
        self.run_worktree_command(
            &target_record,
            WorktreeCommand::Remove {
                checkout: PathBuf::from(checkout),
                delete_branch: false,
                target_rev: None,
                force_discard: true,
            },
            op_id,
        )
        .await?;
        Ok(())
    }
}
