use super::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use talos_types::{
    ArtifactInfo, ArtifactListRequest, ArtifactListResponse, ArtifactOccurrence, ArtifactOrigin,
    ArtifactProducer, ArtifactProjectState, ArtifactStatus,
};

fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Invalid Artifact filters or cursor.",
    )
}

impl SqliteExecutionStore {
    pub async fn session_artifact_files(&self, session_id: &str) -> TalosResult<BTreeSet<String>> {
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT r.file_id FROM sessions s
             JOIN artifact_outputs o ON o.session_id=s.session_key AND
             o.owner_user_id=s.user_id AND o.generation=s.generation
             JOIN artifact_revisions r ON r.publication=o.publication AND
             r.owner_user_id=o.owner_user_id
             WHERE s.session_key IN (
                 SELECT ?1 UNION ALL
                 SELECT i.session_id FROM agents a
                 JOIN inherited_agent_sessions i ON i.owner=a.agent_id AND i.user_id=a.user_id
                 JOIN sessions source ON source.session_key=i.session_id AND source.user_id=i.user_id
                 WHERE a.conversation_session_id=?1 AND source.kind='primary'
             ) AND s.settings IS NOT NULL AND s.retired=0 AND
             NOT EXISTS (SELECT 1 FROM swarm_private_sessions WHERE session_id=s.session_key)
             AND r.deleted_at IS NULL",
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await
        .map_err(database_error)?;
        Ok(ids.into_iter().collect())
    }

    /// Return the catalog page and the File IDs to hydrate in a single owner-scoped batch.
    pub async fn artifact_page(
        &self,
        owner: &str,
        q: &ArtifactListRequest,
    ) -> TalosResult<(ArtifactListResponse, Vec<String>)> {
        let limit = q.limit.unwrap_or(50);
        if !(1..=100).contains(&limit) || (q.without_project && q.project_id.is_some()) {
            return Err(invalid());
        }
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let generation: Option<i64> = if let Some(id) = &q.session_id {
            Some(
                sqlx::query_scalar(
                    "SELECT generation FROM sessions
                     WHERE session_key=? AND user_id=? AND retired=0 AND settings IS NOT NULL
                     AND NOT EXISTS (SELECT 1 FROM swarm_private_sessions WHERE session_id=sessions.session_key)",
                )
                .bind(id)
                .bind(owner)
                .fetch_optional(&mut *tx)
                .await
                .map_err(database_error)?
                .ok_or_else(unavailable)?,
            )
        } else {
            None
        };
        let scope = encode_json(
            &(
                owner,
                &q.session_id,
                generation,
                &q.file_id,
                &q.project_id,
                q.without_project,
            ),
            "artifact cursor",
        )?;
        let fingerprint = format!("{:x}", Sha256::digest(scope.as_bytes()));
        let before = if let Some(cursor) = &q.cursor {
            let (prefix, offset) = cursor.split_once('.').ok_or_else(invalid)?;
            if prefix != fingerprint {
                return Err(invalid());
            }
            offset.parse::<i64>().map_err(|_| invalid())?
        } else {
            i64::MAX
        };
        let mut sql = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "SELECT
             r.publication,r.file_id,r.artifact_id,r.created_at,r.revision,r.deleted_at,
             a.project_id,p.project_id AS
             linked_project,a.title,s.session_key,s.generation,ag.agent_id, ",
        );
        sql.push(target::TREE_COLUMNS).push(
            " FROM artifact_revisions r JOIN artifacts a ON a.artifact_id=r.artifact_id
             AND a.owner_user_id=r.owner_user_id
             LEFT JOIN projects p ON p.project_id=a.project_id AND
             p.user_id=a.owner_user_id
             LEFT JOIN sessions s ON s.session_key=a.session_id AND
             s.generation=a.generation AND s.user_id=a.owner_user_id
             AND s.settings IS NOT NULL AND s.retired=0
             AND (s.read_only=0 OR (s.kind='primary' AND EXISTS (
                 SELECT 1 FROM inherited_agent_sessions i
                 WHERE i.session_id=s.session_key AND i.user_id=s.user_id)))
             LEFT JOIN agents ag ON ag.agent_id=a.agent_id AND ag.user_id IN ('',a.owner_user_id)
             AND ag.conversation_session_id=COALESCE(s.tree_root_session_id,s.session_key)
             AND ag.pending=0 AND (ag.retired=0 OR (s.read_only=1 AND ag.merged_into_agent_id IS NOT NULL)) ",
        );
        if let Some(id) = &q.session_id {
            sql.push(
                "JOIN artifact_outputs o ON o.publication=r.publication AND
             o.owner_user_id=r.owner_user_id AND o.session_id=",
            )
            .push_bind(id)
            .push(" AND o.generation=")
            .push_bind(generation);
        }
        sql.push(" WHERE r.owner_user_id=")
            .push_bind(owner)
            .push(" AND r.publication<")
            .push_bind(before);
        if q.session_id.is_none() {
            sql.push(" AND r.deleted_at IS NULL");
        }
        if let Some(file_id) = &q.file_id {
            sql.push(" AND r.file_id=").push_bind(file_id);
        }
        if let Some(project) = &q.project_id {
            sql.push(" AND p.project_id=").push_bind(project);
        }
        if q.without_project {
            sql.push(" AND a.project_id IS NULL");
        }
        sql.push(" ORDER BY r.publication DESC LIMIT ")
            .push_bind(limit + 1);
        let rows = sql
            .build()
            .fetch_all(&mut *tx)
            .await
            .map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        let more = rows.len() > limit as usize;
        let mut data = Vec::new();
        let mut ids = Vec::new();
        let mut last = 0i64;
        for row in rows.into_iter().take(limit as usize) {
            last = row.col("publication")?;
            let project_id: Option<String> = row.col("linked_project")?;
            let project_state = if project_id.is_some() {
                ArtifactProjectState::Linked
            } else if row.col::<Option<String>>("project_id")?.is_none() {
                ArtifactProjectState::None
            } else {
                ArtifactProjectState::Unavailable
            };
            let (session_id, origin_generation, agent_id) = if target::valid_tree(&row)? {
                (
                    row.col("session_key")?,
                    row.opt_u64_col("generation")?,
                    row.col("agent_id")?,
                )
            } else {
                (None, None, None)
            };
            let status = if row.col::<Option<i64>>("deleted_at")?.is_some() {
                ArtifactStatus::Deleted
            } else {
                ids.push(row.col("file_id")?);
                ArtifactStatus::Saved
            };
            data.push(ArtifactInfo {
                status,
                artifact_id: row.col("artifact_id")?,
                revision: row.col("revision")?,
                file: None,
                title: row.col("title")?,
                producer: ArtifactProducer::SessionPublish,
                created_at: row.col("created_at")?,
                origin: ArtifactOrigin {
                    project_id,
                    session_id,
                    generation: origin_generation,
                    turn_id: None,
                    agent_id,
                    tool_call_id: None,
                    work_id: None,
                },
                project_state,
                occurrence: q.session_id.as_ref().zip(generation).map(|(id, g)| {
                    ArtifactOccurrence {
                        session_id: id.clone(),
                        generation: g as u64,
                        turn_id: None,
                    }
                }),
                media: vec![],
                notice: None,
            });
        }
        Ok((
            ArtifactListResponse {
                data,
                next_cursor: more.then(|| format!("{fingerprint}.{last}")),
            },
            ids,
        ))
    }
}
