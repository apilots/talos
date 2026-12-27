//! Atomic Leader handoff and membership changes.
use super::*;
impl SqliteAgentStore {
    pub(in crate::agent) async fn handoff_leader_to_existing_row(
        &self,
        user_id: &str,
        leader_agent_id: &str,
        expected_leader_revision: u64,
        successor_agent_id: &str,
        expected_successor_revision: u64,
    ) -> TalosResult<TeamHandoffOutcome> {
        if user_id.trim().is_empty() {
            return Err(TalosError::authorization_denied());
        }
        if leader_agent_id == successor_agent_id {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Successor must be a different Agent in the same Team.",
            ));
        }
        let now = chrono::Utc::now().timestamp().to_string();
        let mut transaction = self.storage.begin_transaction().await?;
        let outcome = match async {
            let leader = read_saved_state_in(transaction.as_mut(), leader_agent_id, user_id)
                .await?
                .ok_or_else(|| {
                    TalosError::new(ErrorCode::ResourceNotFound, "Leader Agent was not found.")
                })?;
            let successor = read_saved_state_in(transaction.as_mut(), successor_agent_id, user_id)
                .await?
                .ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::ResourceNotFound,
                        "Successor Agent was not found.",
                    )
                })?;
            let Some(team_id) = leader.team_id.clone() else {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Leader Agent does not belong to a Team.",
                ));
            };
            if successor.team_id.as_deref() != Some(team_id.as_str()) {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Successor must belong to the same Team.",
                ));
            }
            // Idempotent replay of an already-committed handoff.
            if leader.role == Some(AgentRole::Member)
                && successor.role == Some(AgentRole::Leader)
                && leader.presentation.revision == expected_leader_revision.saturating_add(1)
                && successor.presentation.revision == expected_successor_revision.saturating_add(1)
            {
                return Ok(TeamHandoffOutcome {
                    team_id,
                    previous_leader_id: leader_agent_id.to_owned(),
                    previous_leader: leader,
                    new_leader_id: successor_agent_id.to_owned(),
                    new_leader: successor,
                });
            }
            if leader.role != Some(AgentRole::Leader)
                || successor.role != Some(AgentRole::Member)
                || leader.presentation.revision != expected_leader_revision
                || successor.presentation.revision != expected_successor_revision
            {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Team leadership changed; reload before retrying.",
                ));
            }
            let leader_rev_str = expected_leader_revision.to_string();
            let successor_rev_str = expected_successor_revision.to_string();
            let demoted = transaction
                .execute(
                    "UPDATE agents
                     SET role = 'member', revision = revision + 1, updated_at = ?
                     WHERE agent_id = ? AND pending = 0 AND retired = 0 AND system = 0
                       AND user_id = ? AND team_id = ? AND role = 'leader' AND revision = ?",
                    &[&now, leader_agent_id, user_id, &team_id, &leader_rev_str],
                )
                .await?;
            if demoted != 1 {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Team leadership changed; reload before retrying.",
                ));
            }
            let promoted = transaction
                .execute(
                    "UPDATE agents
                     SET role = 'leader', revision = revision + 1, updated_at = ?
                     WHERE agent_id = ? AND pending = 0 AND retired = 0 AND system = 0
                       AND user_id = ? AND team_id = ? AND role = 'member' AND revision = ?",
                    &[
                        &now,
                        successor_agent_id,
                        user_id,
                        &team_id,
                        &successor_rev_str,
                    ],
                )
                .await?;
            if promoted != 1 {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Team leadership changed; reload before retrying.",
                ));
            }
            let previous_leader =
                read_saved_state_in(transaction.as_mut(), leader_agent_id, user_id)
                    .await?
                    .ok_or_else(|| TalosError::internal("Missing demoted Leader receipt."))?;
            let new_leader = read_saved_state_in(transaction.as_mut(), successor_agent_id, user_id)
                .await?
                .ok_or_else(|| TalosError::internal("Missing promoted Leader receipt."))?;
            Ok(TeamHandoffOutcome {
                team_id,
                previous_leader_id: leader_agent_id.to_owned(),
                previous_leader,
                new_leader_id: successor_agent_id.to_owned(),
                new_leader,
            })
        }
        .await
        {
            Ok(outcome) => outcome,
            Err(error) => {
                transaction.rollback().await?;
                return Err(error);
            }
        };
        transaction.commit().await?;
        Ok(outcome)
    }

    pub(in crate::agent) async fn handoff_leader_to_new_row(
        &self,
        user_id: &str,
        leader_agent_id: &str,
        expected_leader_revision: u64,
        successor_spec: &talos_types::AgentNewSuccessorSpec,
        successor_definition: &AgentDefinitionObservation,
        successor_change: &AgentPresentation,
    ) -> TalosResult<TeamHandoffOutcome> {
        if user_id.trim().is_empty() {
            return Err(TalosError::authorization_denied());
        }
        if leader_agent_id == successor_spec.agent_id {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Successor must be a different Agent.",
            ));
        }
        if successor_definition.agent_id != successor_spec.agent_id || successor_definition.system {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Invalid successor Agent definition.",
            ));
        }
        let now = chrono::Utc::now().timestamp().to_string();
        let mut transaction = self.storage.begin_transaction().await?;
        let outcome = match async {
            let leader = read_saved_state_in(transaction.as_mut(), leader_agent_id, user_id)
                .await?
                .ok_or_else(|| {
                    TalosError::new(ErrorCode::ResourceNotFound, "Leader Agent was not found.")
                })?;
            let Some(team_id) = leader.team_id.clone() else {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Leader Agent does not belong to a Team.",
                ));
            };
            // Idempotent replay check.
            if leader.role == Some(AgentRole::Member)
                && leader.presentation.revision == expected_leader_revision.saturating_add(1)
            {
                if let Some(existing_successor) =
                    read_saved_state_in(transaction.as_mut(), &successor_spec.agent_id, user_id)
                        .await?
                {
                    if existing_successor.team_id.as_deref() == Some(team_id.as_str())
                        && existing_successor.role == Some(AgentRole::Leader)
                    {
                        return Ok(TeamHandoffOutcome {
                            team_id,
                            previous_leader_id: leader_agent_id.to_owned(),
                            previous_leader: leader,
                            new_leader_id: successor_spec.agent_id.clone(),
                            new_leader: existing_successor,
                        });
                    }
                }
            }
            if leader.role != Some(AgentRole::Leader)
                || leader.presentation.revision != expected_leader_revision
            {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Team leadership changed; reload before retrying.",
                ));
            }
            let leader_rev_str = expected_leader_revision.to_string();
            let demoted = transaction
                .execute(
                    "UPDATE agents
                     SET role = 'member', revision = revision + 1, updated_at = ?
                     WHERE agent_id = ? AND pending = 0 AND retired = 0 AND system = 0
                       AND user_id = ? AND team_id = ? AND role = 'leader' AND revision = ?",
                    &[&now, leader_agent_id, user_id, &team_id, &leader_rev_str],
                )
                .await?;
            if demoted != 1 {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Team leadership changed; reload before retrying.",
                ));
            }
            upsert_observation(transaction.as_mut(), successor_definition, &now).await?;
            let publication = MergeCleanup {
                source: successor_spec.agent_id.clone(),
                source_revision: None,
                new_successor: Some(successor_spec.clone()),
                target_session: successor_definition.conversation_session_id.clone()
                    .ok_or_else(|| TalosError::internal("Missing successor Primary."))?,
            };
            let pending = crate::sqlite_helpers::encode_json(&publication, ERR_METADATA)?;
            save_presentation_in(
                transaction.as_mut(),
                &successor_spec.agent_id,
                user_id,
                successor_change,
                &now,
            )
            .await?;
            let promoted = transaction
                .execute(
                    "UPDATE agents
                     SET team_id = ?, role = 'leader', merge_cleanup = ?
                     WHERE agent_id = ? AND pending = 0 AND retired = 0 AND system = 0 AND user_id = ?",
                    &[&team_id, &pending, &successor_spec.agent_id, user_id],
                )
                .await?;
            if promoted != 1 {
                return Err(TalosError::new(ErrorCode::Conflict, "Successor changed."));
            }
            let previous_leader =
                read_saved_state_in(transaction.as_mut(), leader_agent_id, user_id)
                    .await?
                    .ok_or_else(|| TalosError::internal("Missing demoted Leader receipt."))?;
            let new_leader =
                read_saved_state_in(transaction.as_mut(), &successor_spec.agent_id, user_id)
                    .await?
                    .ok_or_else(|| TalosError::internal("Missing promoted Leader receipt."))?;
            Ok(TeamHandoffOutcome {
                team_id,
                previous_leader_id: leader_agent_id.to_owned(),
                previous_leader,
                new_leader_id: successor_spec.agent_id.clone(),
                new_leader,
            })
        }
        .await
        {
            Ok(outcome) => outcome,
            Err(error) => {
                transaction.rollback().await?;
                return Err(error);
            }
        };
        transaction.commit().await?;
        Ok(outcome)
    }

    pub(in crate::agent) async fn move_agent_team_row(
        &self,
        user_id: &str,
        agent_id: &str,
        expected_metadata_revision: u64,
        target_team_id: &str,
        successor_agent_id: Option<&str>,
        expected_successor_revision: Option<u64>,
    ) -> TalosResult<TeamMoveOutcome> {
        if user_id.trim().is_empty() {
            return Err(TalosError::authorization_denied());
        }
        let now = chrono::Utc::now().timestamp().to_string();
        let mut transaction = self.storage.begin_transaction().await?;
        let outcome = match async {
            require_owned_team(transaction.as_mut(), user_id, target_team_id).await?;
            let moving = read_saved_state_in(transaction.as_mut(), agent_id, user_id)
                .await?
                .ok_or_else(|| {
                    TalosError::new(ErrorCode::ResourceNotFound, "Agent was not found.")
                })?;
            let Some(source_team_id) = moving.team_id.clone() else {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Agent does not belong to a Team.",
                ));
            };
            if source_team_id == target_team_id {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Agent is already in this Team.",
                ));
            }
            if moving.presentation.revision != expected_metadata_revision {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Agent metadata changed; reload before moving.",
                ));
            }
            let other_members =
                count_other_team_members(transaction.as_mut(), user_id, &source_team_id, agent_id)
                    .await?;
            let needs_successor = moving.role == Some(AgentRole::Leader) && other_members > 0;
            let promoted_successor_id = if needs_successor {
                let succ_id = successor_agent_id.ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Choose a successor Leader before moving this Team's Leader.",
                    )
                })?;
                let succ_rev = expected_successor_revision.ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Successor revision is required when moving a Team Leader.",
                    )
                })?;
                if succ_id == agent_id {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Successor must be a different Agent in the source Team.",
                    ));
                }
                let succ = read_saved_state_in(transaction.as_mut(), succ_id, user_id)
                    .await?
                    .ok_or_else(|| {
                        TalosError::new(
                            ErrorCode::ResourceNotFound,
                            "Successor Agent was not found.",
                        )
                    })?;
                if succ.team_id.as_deref() != Some(source_team_id.as_str())
                    || succ.role != Some(AgentRole::Member)
                    || succ.presentation.revision != succ_rev
                {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "Successor state changed; reload before moving.",
                    ));
                }
                Some((succ_id.to_owned(), succ_rev))
            } else {
                None
            };

            let target_has_leader =
                team_has_leader(transaction.as_mut(), user_id, target_team_id).await?;
            let new_role = if target_has_leader {
                "member"
            } else {
                "leader"
            };
            let moving_rev_str = expected_metadata_revision.to_string();
            let moved = transaction
                .execute(
                    "UPDATE agents
                     SET team_id = ?, role = ?, revision = revision + 1, updated_at = ?
                     WHERE agent_id = ? AND pending = 0 AND retired = 0 AND system = 0
                       AND user_id = ? AND team_id = ? AND revision = ?",
                    &[
                        target_team_id,
                        new_role,
                        &now,
                        agent_id,
                        user_id,
                        &source_team_id,
                        &moving_rev_str,
                    ],
                )
                .await?;
            if moved != 1 {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Agent metadata changed; reload before moving.",
                ));
            }

            let new_source_leader = if let Some((succ_id, succ_rev)) = promoted_successor_id {
                let succ_rev_str = succ_rev.to_string();
                let promoted = transaction
                    .execute(
                        "UPDATE agents
                         SET role = 'leader', revision = revision + 1, updated_at = ?
                         WHERE agent_id = ? AND pending = 0 AND retired = 0 AND system = 0
                           AND user_id = ? AND team_id = ? AND role = 'member' AND revision = ?",
                        &[&now, &succ_id, user_id, &source_team_id, &succ_rev_str],
                    )
                    .await?;
                if promoted != 1 {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "Successor state changed; reload before moving.",
                    ));
                }
                let saved = read_saved_state_in(transaction.as_mut(), &succ_id, user_id)
                    .await?
                    .ok_or_else(|| TalosError::internal("Missing promoted source Leader."))?;
                Some((succ_id, saved))
            } else {
                None
            };

            // A later move back must not revive an outstanding cross-Team delivery.
            transaction
                .execute(
                    "UPDATE agent_operations SET state=CASE WHEN purpose='request' THEN 'detached' ELSE 'stopped' END
                 WHERE state IN ('pending','admitted') AND sender<>recipient
                   AND (sender=? OR recipient=?)",
                    &[agent_id, agent_id],
                )
                .await?;

            if !team_has_leader(transaction.as_mut(), user_id, target_team_id).await? {
                return Err(TalosError::internal("Target Team must have a Leader."));
            }
            if other_members > 0
                && !team_has_leader(transaction.as_mut(), user_id, &source_team_id).await?
            {
                return Err(TalosError::internal(
                    "Non-empty source Team must have a Leader.",
                ));
            }

            let agent = read_saved_state_in(transaction.as_mut(), agent_id, user_id)
                .await?
                .ok_or_else(|| TalosError::internal("Missing moved Agent receipt."))?;
            let (new_source_leader_id, new_source_leader_state) = match new_source_leader {
                Some((id, state)) => (Some(id), Some(state)),
                None => (None, None),
            };
            Ok(TeamMoveOutcome {
                agent_id: agent_id.to_owned(),
                agent,
                new_source_leader_id,
                new_source_leader: new_source_leader_state,
            })
        }
        .await
        {
            Ok(outcome) => outcome,
            Err(error) => {
                transaction.rollback().await?;
                return Err(error);
            }
        };
        transaction.commit().await?;
        Ok(outcome)
    }
}
