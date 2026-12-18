//! A route never carries object coordinates or credentials.
use crate::sqlite_helpers::{encode_json, storage_error, with_write_tx};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::SqliteStorage;

pub struct FileRoutes {
    storage: SqliteStorage,
}

impl FileRoutes {
    pub fn new(storage: &SqliteStorage) -> Self {
        Self {
            storage: storage.clone(),
        }
    }

    pub async fn owner(&self, owner: &str, id: &str) -> TalosResult<Option<String>> {
        // Imported Peer coordinates and older local keys are interpreted only
        // by the original catalog's FileService, never by a new Worker.
        let recorded = sqlx::query_scalar(
            "SELECT 'embedded' FROM files WHERE owner_user_id=? AND file_id=?
            UNION ALL SELECT node_id FROM file_routes WHERE owner_user_id=? AND file_id=? LIMIT 1",
        )
        .bind(owner)
        .bind(id)
        .bind(owner)
        .bind(id)
        .fetch_optional(self.storage.pool())
        .await
        .map_err(storage_error("read file route"))?;
        if recorded.is_some() {
            return Ok(recorded);
        }

        // Historical tool outputs are routing hints only. Browser and ACP resources
        // use the structured files array. The target still authorizes each file ID.
        let nodes: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT s.execution_node_id
             FROM sessions s JOIN visible_agent_events e ON e.session_id=s.session_key
             JOIN json_each(e.payload_json,'$.data.block.content.data.content') item
             WHERE s.user_id=? AND json_extract(e.payload_json,'$.type')='messageBlockCompleted'
               AND json_extract(e.payload_json,'$.data.block.content.type')='toolResult'
               AND item.type='object' AND (
                 (json_extract(item.value,'$.type')='image' AND json_extract(item.value,'$.fileId')=?2)
                 OR (json_extract(item.value,'$.type')='json' AND json_type(item.value,'$.value.files')='array'
                     AND EXISTS (SELECT 1 FROM json_each(item.value,'$.value.files') file
                         WHERE file.type='object' AND json_extract(file.value,'$.fileId')=?2
                           AND json_extract(file.value,'$.scope.type')='personal'
                           AND json_type(file.value,'$.originalFilename')='text'
                           AND json_type(file.value,'$.mimeType')='text'
                           AND json_type(file.value,'$.sizeBytes')='integer'))
               ) LIMIT 2",
        )
        .bind(owner)
        .bind(id)
        .fetch_all(self.storage.pool())
        .await
        .map_err(storage_error("resolve tool file origin"))?;
        if nodes.len() > 1 {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Ambiguous tool file origin.",
            ));
        }
        Ok(nodes.into_iter().next())
    }

    /// Resolve references only against existing file ownership. A reference in
    /// a User message is never evidence that the Session itself owns the bytes.
    pub async fn session_references(
        &self,
        owner: &str,
        session_id: &str,
    ) -> TalosResult<Vec<(String, String)>> {
        sqlx::query_as("WITH refs(file_id) AS (
            SELECT DISTINCT j.value FROM visible_agent_events e JOIN sessions s ON e.session_id=s.session_key
            JOIN json_tree(e.payload_json) j
            WHERE e.session_id=? AND s.user_id=? AND j.key='fileId' AND j.type='text'
        )
        SELECT CASE WHEN f.file_id IS NOT NULL THEN 'embedded' ELSE r.node_id END AS node_id, refs.file_id
        FROM refs LEFT JOIN files f ON f.file_id=refs.file_id AND f.owner_user_id=? AND f.status='ready'
        LEFT JOIN file_routes r ON r.file_id=refs.file_id AND r.owner_user_id=?
        WHERE f.file_id IS NOT NULL OR r.file_id IS NOT NULL ORDER BY node_id,refs.file_id")
        .bind(session_id).bind(owner).bind(owner).bind(owner).fetch_all(self.storage.pool()).await
        .map_err(storage_error("resolve Session file references"))
    }

    pub async fn remove(&self, owner: &str, id: &str, node: &str) -> TalosResult<()> {
        with_write_tx(&self.storage, async |tx| {
            sqlx::query(
                "DELETE FROM file_routes WHERE owner_user_id=? AND file_id=? AND node_id=?",
            )
            .bind(owner)
            .bind(id)
            .bind(node)
            .execute(&mut **tx)
            .await
            .map_err(storage_error("remove deleted file route"))?;
            Ok(())
        })
        .await
    }

    pub async fn record(&self, owner: &str, id: &str, node: &str) -> TalosResult<()> {
        self.record_ids(owner, &[id], node).await
    }

    pub async fn record_page(
        &self,
        owner: &str,
        files: &[talos_types::FileInfo],
        node: &str,
    ) -> TalosResult<()> {
        let ids: Vec<_> = files.iter().map(|file| file.file_id.as_str()).collect();
        self.record_ids(owner, &ids, node).await
    }

    async fn record_ids(&self, owner: &str, ids: &[&str], node: &str) -> TalosResult<()> {
        if ids.is_empty() || node == "embedded" {
            return Ok(());
        }
        let values = encode_json(&ids, "file routes")?;
        with_write_tx(&self.storage, async |tx| {
            let result = sqlx::query(
                "INSERT INTO file_routes(file_id,owner_user_id,node_id)
                SELECT j.value,?,? FROM json_each(?) j
                WHERE NOT EXISTS (SELECT 1 FROM files WHERE file_id=j.value)
                ON CONFLICT(file_id) DO UPDATE SET node_id=excluded.node_id
                WHERE node_id=excluded.node_id AND owner_user_id=excluded.owner_user_id",
            )
            .bind(owner)
            .bind(node)
            .bind(&values)
            .execute(&mut **tx)
            .await
            .map_err(storage_error("register file routes"))?;
            if result.rows_affected() != ids.len() as u64 {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "File already has an owner.",
                ));
            }
            Ok(())
        })
        .await
    }
}
