//! Atomic Leader handoff and membership changes.
use super::*;

pub enum Successor<'a> {
    Existing {
        id: &'a str,
        revision: u64,
    },
    New {
        spec: &'a talos_types::AgentNewSuccessorSpec,
        definition: &'a AgentDefinitionObservation,
        change: &'a AgentPresentation,
    },
}

fn leadership_changed() -> TalosError {
    TalosError::new(
        ErrorCode::Conflict,
        "Team leadership changed; reload before retrying.",
    )
}

async fn read_successor(
    tx: &mut dyn StorageTransaction,
    id: &str,
    user_id: &str,
) -> TalosResult<SavedAgentState> {
    read_saved_state_in(tx, id, user_id).await?.ok_or_else(|| {
        TalosError::new(
            ErrorCode::ResourceNotFound,
            "Successor Agent was not found.",
        )
    })
}

async fn change_role(
    tx: &mut dyn StorageTransaction,
    user: &str,
    team: &str,
    agent: &str,
    revision: u64,
    role: AgentRole,
    now: &str,
) -> TalosResult<bool> {
    let (from, to) = match role {
        AgentRole::Leader => ("member", "leader"),
        AgentRole::Member => ("leader", "member"),
    };
    let changed = tx
        .execute(
            "UPDATE agents SET role = ?, revision = revision + 1, updated_at = ?
             WHERE agent_id = ? AND pending = 0 AND retired = 0 AND system = 0
               AND user_id = ? AND team_id = ? AND role = ? AND revision = ?",
            &[to, now, agent, user, team, from, &revision.to_string()],
        )
        .await?;
    Ok(changed == 1)
}

impl SqliteAgentStore {
    pub(in crate::agent) async fn handoff_leader_row(
        &self,
        user_id: &str,
        leader_id: &str,
        revision: u64,
        successor: Successor<'_>,
    ) -> TalosResult<TeamHandoffOutcome> {
        if user_id.trim().is_empty() {
            return Err(TalosError::authorization_denied());
        }
        let successor_id = match successor {
            Successor::Existing { id, .. } => {
                if id == leader_id {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Successor must be a different Agent in the same Team.",
                    ));
                }
                id
            }
            Successor::New {
                spec, definition, ..
            } => {
                if spec.agent_id == leader_id {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Successor must be a different Agent.",
                    ));
                }
                if definition.agent_id != spec.agent_id || definition.system {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Invalid successor Agent definition.",
                    ));
                }
                &spec.agent_id
            }
        };
        let now = chrono::Utc::now().timestamp().to_string();
        let mut transaction = self.storage.begin_transaction().await?;
        let result = async {
            let tx = transaction.as_mut();
            let leader = read_saved_state_in(tx, leader_id, user_id)
                .await?
                .ok_or_else(|| {
                    TalosError::new(ErrorCode::ResourceNotFound, "Leader Agent was not found.")
                })?;
            let existing = match successor {
                Successor::Existing {
                    revision: expected, ..
                } => Some((read_successor(tx, successor_id, user_id).await?, expected)),
                Successor::New { .. } => None,
            };
            let team_id = leader.team_id.clone().ok_or_else(|| {
                TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Leader Agent does not belong to a Team.",
                )
            })?;
            let replay = leader.role == Some(AgentRole::Member)
                && leader.presentation.revision == revision.saturating_add(1);
            let receipt = |previous_leader, new_leader| TeamHandoffOutcome {
                team_id: team_id.clone(),
                previous_leader_id: leader_id.to_owned(),
                previous_leader,
                new_leader_id: successor_id.to_owned(),
                new_leader,
            };
            if let Some((saved, expected)) = existing {
                if saved.team_id.as_ref() != Some(&team_id) {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Successor must belong to the same Team.",
                    ));
                }
                if replay
                    && saved.role == Some(AgentRole::Leader)
                    && saved.presentation.revision == expected.saturating_add(1)
                {
                    return Ok(receipt(leader, saved));
                }
                if saved.role != Some(AgentRole::Member) || saved.presentation.revision != expected
                {
                    return Err(leadership_changed());
                }
            } else if replay {
                if let Some(saved) = read_saved_state_in(tx, successor_id, user_id).await? {
                    if saved.team_id.as_ref() == Some(&team_id)
                        && saved.role == Some(AgentRole::Leader)
                    {
                        return Ok(receipt(leader, saved));
                    }
                }
            }
            if leader.role != Some(AgentRole::Leader) || leader.presentation.revision != revision {
                return Err(leadership_changed());
            }
            if !change_role(
                tx,
                user_id,
                &team_id,
                leader_id,
                revision,
                AgentRole::Member,
                &now,
            )
            .await?
            {
                return Err(leadership_changed());
            }
            match successor {
                Successor::Existing {
                    revision: expected, ..
                } => {
                    if !change_role(
                        tx,
                        user_id,
                        &team_id,
                        successor_id,
                        expected,
                        AgentRole::Leader,
                        &now,
                    )
                    .await?
                    {
                        return Err(leadership_changed());
                    }
                }
                Successor::New {
                    spec,
                    definition,
                    change,
                } => {
                    merge::require_unused_successor(tx, successor_id).await?;
                    upsert_observation(tx, definition, &now).await?;
                    let publication = MergeCleanup {
                        source: spec.agent_id.clone(),
                        source_revision: None,
                        new_successor: Some(spec.clone()),
                        target_session: definition
                            .conversation_session_id
                            .clone()
                            .ok_or_else(|| TalosError::internal("Missing successor Primary."))?,
                    };
                    let pending = crate::sqlite_helpers::encode_json(&publication, ERR_METADATA)?;
                    save_presentation_in(tx, successor_id, user_id, change, &now).await?;
                    let promoted = tx
                        .execute(
                            "UPDATE agents SET team_id = ?, role = 'leader', merge_cleanup = ?
                             WHERE agent_id = ? AND pending = 0 AND retired = 0
                               AND system = 0 AND user_id = ?",
                            &[&team_id, &pending, successor_id, user_id],
                        )
                        .await?;
                    if promoted != 1 {
                        return Err(TalosError::new(ErrorCode::Conflict, "Successor changed."));
                    }
                }
            }
            let previous = read_saved_state_in(tx, leader_id, user_id)
                .await?
                .ok_or_else(|| TalosError::internal("Missing demoted Leader receipt."))?;
            let next = read_saved_state_in(tx, successor_id, user_id)
                .await?
                .ok_or_else(|| TalosError::internal("Missing promoted Leader receipt."))?;
            Ok(receipt(previous, next))
        }
        .await;
        finish_write(transaction, result).await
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
        let result = async {
            let tx = transaction.as_mut();
            require_owned_team(tx, user_id, target_team_id).await?;
            let moving = read_saved_state_in(tx, agent_id, user_id)
                .await?
                .ok_or_else(|| {
                    TalosError::new(ErrorCode::ResourceNotFound, "Agent was not found.")
                })?;
            let Some(source_team_id) = moving.team_id else {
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
                has_other_team_members(tx, user_id, &source_team_id, agent_id).await?;
            let needs_successor = moving.role == Some(AgentRole::Leader) && other_members;
            let successor = if needs_successor {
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
                let succ = read_successor(tx, succ_id, user_id).await?;
                if succ.team_id.as_deref() != Some(source_team_id.as_str())
                    || succ.role != Some(AgentRole::Member)
                    || succ.presentation.revision != succ_rev
                {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "Successor state changed; reload before moving.",
                    ));
                }
                Some((succ_id, succ_rev))
            } else {
                None
            };

            let new_role = if team_has_leader(tx, user_id, target_team_id).await? {
                "member"
            } else {
                "leader"
            };
            let moving_rev_str = expected_metadata_revision.to_string();
            let moved = tx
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

            let new_source_leader = if let Some((succ_id, succ_rev)) = successor {
                if !change_role(
                    tx,
                    user_id,
                    &source_team_id,
                    succ_id,
                    succ_rev,
                    AgentRole::Leader,
                    &now,
                )
                .await?
                {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "Successor state changed; reload before moving.",
                    ));
                }
                let saved = read_saved_state_in(tx, succ_id, user_id)
                    .await?
                    .ok_or_else(|| TalosError::internal("Missing promoted source Leader."))?;
                Some((succ_id.to_owned(), saved))
            } else {
                None
            };

            // A later move back must not revive an outstanding cross-Team delivery.
            tx.execute(
                "UPDATE agent_operations
                 SET state=CASE WHEN purpose='request' THEN 'detached' ELSE 'stopped' END
                 WHERE state IN ('pending','admitted') AND sender<>recipient
                   AND (sender=? OR recipient=?)",
                &[agent_id, agent_id],
            )
            .await?;

            if !team_has_leader(tx, user_id, target_team_id).await? {
                return Err(TalosError::internal("Target Team must have a Leader."));
            }
            if other_members && !team_has_leader(tx, user_id, &source_team_id).await? {
                return Err(TalosError::internal(
                    "Non-empty source Team must have a Leader.",
                ));
            }

            let agent = read_saved_state_in(tx, agent_id, user_id)
                .await?
                .ok_or_else(|| TalosError::internal("Missing moved Agent receipt."))?;
            let (new_source_leader_id, new_source_leader) = new_source_leader.unzip();
            Ok(TeamMoveOutcome {
                agent_id: agent_id.to_owned(),
                agent,
                new_source_leader_id,
                new_source_leader,
            })
        }
        .await;
        finish_write(transaction, result).await
    }
}
