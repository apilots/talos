use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use sqlx::{QueryBuilder, Sqlite};
use talos_error::{TalosError, TalosResult};
use talos_types::FileScope;

use super::{
    FileIncompleteCursor, FileListQuery, FileOwnerKey, FileReadyUpdate, FileRecord,
    FileRecordUpdate, FileStatus,
};
use crate::sqlite_helpers::{
    encode_json, sqlite_str_enum, storage_error, validate_positive_limit, with_write_tx,
    SqliteRowExt,
};

const FILE_COLUMNS: &str = "file_id, owner_user_id, project_id, storage_id, object_key, storage_peer_id, original_filename, mime_type, size_bytes, status, metadata_json, created_at, updated_at";

sqlite_str_enum!(parse_file_status, FileStatus, "Unknown file status.", {
    "uploading" => FileStatus::Uploading,
    "ready" => FileStatus::Ready,
    "deleting" => FileStatus::Deleting,
});

/// Persists file lifecycle records without exposing SQL or storage objects.
///
/// `FileService` owns authorization and object I/O. Implementations of this
/// interface own database state transitions and owner-scoped lookup semantics.
#[async_trait]
pub trait FileStore: Send + Sync {
    async fn create_file(&self, record: FileRecord) -> TalosResult<()>;

    async fn get_file_for_owner(&self, key: &FileOwnerKey) -> TalosResult<Option<FileRecord>>;

    /// Loads requested metadata in one owner-scoped database query.
    async fn get_files_for_owner(
        &self,
        owner_user_id: &str,
        file_ids: &[String],
    ) -> TalosResult<Vec<FileRecord>>;

    async fn list_files_for_owner(&self, query: FileListQuery) -> TalosResult<Vec<FileRecord>>;

    async fn mark_ready(&self, update: FileReadyUpdate) -> TalosResult<bool>;

    async fn update_file_for_owner(
        &self,
        key: &FileOwnerKey,
        update: FileRecordUpdate,
    ) -> TalosResult<Option<FileRecord>>;

    async fn mark_deleting_for_owner(
        &self,
        key: &FileOwnerKey,
        updated_at: i64,
    ) -> TalosResult<Option<FileRecord>>;

    /// Idempotently removes one incomplete lifecycle record.
    async fn delete_file_record(&self, file_id: &str) -> TalosResult<()>;

    async fn list_incomplete_files(
        &self,
        cursor: Option<FileIncompleteCursor>,
        limit: usize,
    ) -> TalosResult<Vec<FileRecord>>;

    async fn count_by_project(&self, project_id: &str) -> TalosResult<u64>;

    async fn list_storage_ids(&self) -> TalosResult<BTreeSet<String>>;
}

/// SQLite-backed file repository.
pub struct DatabaseFileStore {
    storage: talos_storage::SqliteStorage,
    standalone: bool,
}

impl DatabaseFileStore {
    /// Standalone Workers have no product database. Project grants arrive via
    /// the authenticated gateway; the catalog still enforces actor and scope.
    pub async fn standalone(storage: talos_storage::SqliteStorage) -> TalosResult<Self> {
        sqlx::migrate!("./src/file/migrations/sqlite")
            .run(storage.pool())
            .await
            .map_err(|error| {
                TalosError::internal_with_source("Migrate Worker file catalog", error)
            })?;
        Ok(Self {
            storage,
            standalone: true,
        })
    }

    pub fn new(storage: &talos_storage::SqliteStorage) -> Self {
        Self {
            storage: storage.clone(),
            standalone: false,
        }
    }

    async fn load_records<'a>(
        &self,
        query: sqlx::query::Query<'a, Sqlite, sqlx::sqlite::SqliteArguments<'a>>,
    ) -> TalosResult<Vec<FileRecord>> {
        let rows = query
            .fetch_all(self.storage.pool())
            .await
            .map_err(storage_error("query files"))?;
        let mut records = rows
            .iter()
            .map(parse_record)
            .collect::<TalosResult<Vec<_>>>()?;
        self.load_tags(&mut records).await?;
        Ok(records)
    }

    async fn load_tags(&self, records: &mut [FileRecord]) -> TalosResult<()> {
        if records.is_empty() {
            return Ok(());
        }

        let mut builder =
            QueryBuilder::<Sqlite>::new("SELECT file_id, tag FROM file_tags WHERE file_id IN (");
        let mut separated = builder.separated(", ");
        for record in records.iter() {
            separated.push_bind(&record.file_id);
        }
        separated.push_unseparated(") ORDER BY file_id, tag");
        let rows = builder
            .build()
            .fetch_all(self.storage.pool())
            .await
            .map_err(storage_error("query file tags"))?;

        let mut by_file = BTreeMap::<String, Vec<String>>::new();
        for row in rows {
            by_file
                .entry(row.col("file_id")?)
                .or_default()
                .push(row.col("tag")?);
        }
        for record in records {
            record.tags = by_file.remove(&record.file_id).unwrap_or_default();
        }
        Ok(())
    }

    async fn insert_tags(
        transaction: &mut sqlx::SqliteConnection,
        file_id: &str,
        tags: &[String],
    ) -> TalosResult<()> {
        for tag in tags {
            sqlx::query("INSERT INTO file_tags (file_id, tag) VALUES (?, ?)")
                .bind(file_id)
                .bind(tag)
                .execute(&mut *transaction)
                .await
                .map_err(storage_error("insert file tag"))?;
        }
        Ok(())
    }
}

#[async_trait]
impl FileStore for DatabaseFileStore {
    async fn create_file(&self, record: FileRecord) -> TalosResult<()> {
        let (storage_id, object_key) = record.local_location()?;
        let metadata_json = encode_json(&record.metadata, "file metadata")?;
        let size_bytes = record.size_bytes.map(size_to_i64).transpose()?;
        with_write_tx(&self.storage, async |transaction| {
            let project = record.project_id.as_ref().filter(|_| !self.standalone);
            let query = if project.is_some() {
                sqlx::query(
                    r#"
                    INSERT INTO files (
                        file_id, owner_user_id, project_id, storage_id, object_key,
                        original_filename, mime_type, size_bytes, status, metadata_json,
                        created_at, updated_at
                    )
                    SELECT ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?
                    FROM projects
                    WHERE project_id = ?
                    "#,
                )
            } else {
                sqlx::query(
                    r#"
                    INSERT INTO files (
                        file_id, owner_user_id, project_id, storage_id, object_key,
                        original_filename, mime_type, size_bytes, status, metadata_json,
                        created_at, updated_at
                    )
                    VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                    "#,
                )
            };
            let query = query
                .bind(&record.file_id)
                .bind(&record.owner_user_id)
                .bind(&record.project_id)
                .bind(storage_id)
                .bind(object_key)
                .bind(&record.original_filename)
                .bind(&record.mime_type)
                .bind(size_bytes)
                .bind(record.status.as_str())
                .bind(&metadata_json)
                .bind(record.created_at)
                .bind(record.updated_at);
            let query = match project {
                Some(project_id) => query.bind(project_id),
                None => query,
            };
            let result = query
                .execute(&mut **transaction)
                .await
                .map_err(storage_error("insert file"))?;
            if result.rows_affected() == 0 {
                let project_id = record.project_id.as_deref().unwrap_or_default();
                return Err(TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    format!("Project {project_id} was not found."),
                ));
            }
            Self::insert_tags(transaction, &record.file_id, &record.tags).await
        })
        .await
    }

    async fn get_file_for_owner(&self, key: &FileOwnerKey) -> TalosResult<Option<FileRecord>> {
        let sql =
            format!("SELECT {FILE_COLUMNS} FROM files WHERE storage_peer_id IS NULL AND file_id = ? AND owner_user_id = ?");
        Ok(self
            .load_records(
                sqlx::query(&sql)
                    .bind(&key.file_id)
                    .bind(&key.owner_user_id),
            )
            .await?
            .into_iter()
            .next())
    }

    async fn get_files_for_owner(
        &self,
        owner_user_id: &str,
        file_ids: &[String],
    ) -> TalosResult<Vec<FileRecord>> {
        if file_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut builder = QueryBuilder::<Sqlite>::new(format!(
            "SELECT {FILE_COLUMNS} FROM files WHERE storage_peer_id IS NULL AND owner_user_id = "
        ));
        builder.push_bind(owner_user_id).push(" AND file_id IN (");
        let mut separated = builder.separated(", ");
        for file_id in file_ids {
            separated.push_bind(file_id);
        }
        separated.push_unseparated(")");
        self.load_records(builder.build()).await
    }

    async fn list_files_for_owner(&self, query: FileListQuery) -> TalosResult<Vec<FileRecord>> {
        let limit = validate_positive_limit(query.limit, "file query limit")?;
        let mut builder = QueryBuilder::<Sqlite>::new(format!(
            "SELECT {FILE_COLUMNS} FROM files WHERE storage_peer_id IS NULL AND owner_user_id = "
        ));
        builder.push_bind(&query.owner_user_id);
        builder.push(" AND status = 'ready'");
        if let Some(ids) = &query.session_file_ids {
            if ids.is_empty() {
                return Ok(Vec::new());
            }
            builder
                .push(" AND file_id IN (SELECT value FROM json_each(")
                .push_bind(encode_json(ids, "Session file references")?)
                .push("))");
        } else if let Some(session_id) = &query.session_id {
            if self.standalone {
                return Ok(Vec::new());
            }
            builder.push(" AND EXISTS (SELECT 1 FROM agent_events e JOIN sessions s ON s.session_key=e.session_id JOIN json_tree(e.payload_json) j WHERE e.session_id=");
            builder.push_bind(session_id);
            builder.push(
                " AND s.user_id=files.owner_user_id AND j.key='fileId' AND j.value=files.file_id)",
            );
        }
        match query.scope {
            None => {}
            Some(FileScope::Personal) => {
                builder.push(" AND project_id IS NULL");
            }
            Some(FileScope::Project { project_id }) => {
                builder.push(" AND project_id = ").push_bind(project_id);
            }
        }
        for tag in query.tags {
            builder
                .push(" AND EXISTS (SELECT 1 FROM file_tags WHERE file_tags.file_id = files.file_id AND file_tags.tag = ")
                .push_bind(tag)
                .push(")");
        }
        if let Some(cursor) = query.cursor {
            builder
                .push(" AND (created_at < ")
                .push_bind(cursor.created_at)
                .push(" OR (created_at = ")
                .push_bind(cursor.created_at)
                .push(" AND file_id < ")
                .push_bind(cursor.file_id)
                .push("))");
        }
        builder
            .push(" ORDER BY created_at DESC, file_id DESC LIMIT ")
            .push_bind(limit);
        self.load_records(builder.build()).await
    }

    async fn mark_ready(&self, update: FileReadyUpdate) -> TalosResult<bool> {
        let size_bytes = size_to_i64(update.size_bytes)?;
        with_write_tx(&self.storage, async |transaction| {
            let result = sqlx::query(
                "UPDATE files SET mime_type = ?, size_bytes = ?, status = 'ready', updated_at = ? WHERE file_id = ? AND status = 'uploading'",
            )
            .bind(update.mime_type)
            .bind(size_bytes)
            .bind(update.updated_at)
            .bind(update.file_id)
            .execute(&mut **transaction)
            .await
            .map_err(storage_error("mark file ready"))?;
            Ok(result.rows_affected() == 1)
        })
        .await
    }

    async fn update_file_for_owner(
        &self,
        key: &FileOwnerKey,
        update: FileRecordUpdate,
    ) -> TalosResult<Option<FileRecord>> {
        let metadata_json = update
            .metadata
            .as_ref()
            .map(|metadata| encode_json(metadata, "file metadata"))
            .transpose()?;
        let updated = with_write_tx(&self.storage, async |transaction| {
            let result = match metadata_json {
                Some(metadata_json) => {
                    sqlx::query(
                        "UPDATE files SET metadata_json = ?, updated_at = ? WHERE storage_peer_id IS NULL AND file_id = ? AND owner_user_id = ? AND status = 'ready'",
                    )
                    .bind(metadata_json)
                    .bind(update.updated_at)
                    .bind(&key.file_id)
                    .bind(&key.owner_user_id)
                    .execute(&mut **transaction)
                    .await
                }
                None => {
                    sqlx::query(
                        "UPDATE files SET updated_at = ? WHERE storage_peer_id IS NULL AND file_id = ? AND owner_user_id = ? AND status = 'ready'",
                    )
                    .bind(update.updated_at)
                    .bind(&key.file_id)
                    .bind(&key.owner_user_id)
                    .execute(&mut **transaction)
                    .await
                }
            }
            .map_err(storage_error("update file metadata"))?;
            if result.rows_affected() != 1 {
                return Ok(false);
            }
            if let Some(tags) = update.tags {
                sqlx::query("DELETE FROM file_tags WHERE file_id = ?")
                    .bind(&key.file_id)
                    .execute(&mut **transaction)
                    .await
                    .map_err(storage_error("clear file tags"))?;
                Self::insert_tags(transaction, &key.file_id, &tags).await?;
            }
            Ok(true)
        })
        .await?;
        if updated {
            self.get_file_for_owner(key).await
        } else {
            Ok(None)
        }
    }

    async fn mark_deleting_for_owner(
        &self,
        key: &FileOwnerKey,
        updated_at: i64,
    ) -> TalosResult<Option<FileRecord>> {
        with_write_tx(&self.storage, async |transaction| {
            sqlx::query(
                "UPDATE files SET status = 'deleting', updated_at = ? WHERE storage_peer_id IS NULL AND file_id = ? AND owner_user_id = ? AND status = 'ready'",
            )
            .bind(updated_at)
            .bind(&key.file_id)
            .bind(&key.owner_user_id)
            .execute(&mut **transaction)
            .await
            .map_err(storage_error("mark file deleting"))?;
            Ok(())
        })
        .await?;
        Ok(self
            .get_file_for_owner(key)
            .await?
            .filter(|record| record.status == FileStatus::Deleting))
    }

    async fn delete_file_record(&self, file_id: &str) -> TalosResult<()> {
        with_write_tx(&self.storage, async |transaction| {
            sqlx::query(
                "DELETE FROM files WHERE file_id = ? AND status IN ('uploading', 'deleting')",
            )
            .bind(file_id)
            .execute(&mut **transaction)
            .await
            .map_err(storage_error("delete file record"))?;
            Ok(())
        })
        .await
    }

    async fn list_incomplete_files(
        &self,
        cursor: Option<FileIncompleteCursor>,
        limit: usize,
    ) -> TalosResult<Vec<FileRecord>> {
        let limit = validate_positive_limit(limit, "file query limit")?;
        let mut builder = QueryBuilder::<Sqlite>::new(format!(
            "SELECT {FILE_COLUMNS} FROM files WHERE status IN ('uploading', 'deleting')"
        ));
        if let Some(cursor) = cursor {
            builder
                .push(" AND (updated_at > ")
                .push_bind(cursor.updated_at)
                .push(" OR (updated_at = ")
                .push_bind(cursor.updated_at)
                .push(" AND file_id > ")
                .push_bind(cursor.file_id)
                .push("))");
        }
        builder
            .push(" ORDER BY updated_at, file_id LIMIT ")
            .push_bind(limit);
        self.load_records(builder.build()).await
    }

    async fn count_by_project(&self, project_id: &str) -> TalosResult<u64> {
        let count = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM files WHERE storage_peer_id IS NULL AND project_id = ?",
        )
        .bind(project_id)
        .fetch_one(self.storage.pool())
        .await
        .map_err(storage_error("count project files"))?;
        u64::try_from(count).map_err(|_| TalosError::internal("project file count is negative"))
    }

    async fn list_storage_ids(&self) -> TalosResult<BTreeSet<String>> {
        let ids = sqlx::query_scalar::<_, String>(
            "SELECT DISTINCT storage_id FROM files WHERE storage_id IS NOT NULL ORDER BY storage_id",
        )
        .fetch_all(self.storage.pool())
        .await
        .map_err(storage_error("list file storage ids"))?;
        Ok(ids.into_iter().collect())
    }
}

fn parse_record(row: &sqlx::sqlite::SqliteRow) -> TalosResult<FileRecord> {
    let status = parse_file_status(&row.col::<String>("status")?)?;
    Ok(FileRecord {
        file_id: row.col("file_id")?,
        owner_user_id: row.col("owner_user_id")?,
        project_id: row.col("project_id")?,
        location: match row.col::<Option<String>>("storage_peer_id")? {
            Some(peer_id) => super::FileLocation::Peer { peer_id },
            None => super::FileLocation::Local {
                storage_id: row.col("storage_id")?,
                object_key: row.col("object_key")?,
            },
        },
        original_filename: row.col("original_filename")?,
        mime_type: row.col("mime_type")?,
        size_bytes: row.opt_u64_col("size_bytes")?,
        status,
        tags: Vec::new(),
        metadata: row.json_col("metadata_json")?,
        created_at: row.col("created_at")?,
        updated_at: row.col("updated_at")?,
    })
}

fn size_to_i64(size: u64) -> TalosResult<i64> {
    i64::try_from(size).map_err(|_| {
        TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "file size exceeds SQLite range".to_string(),
        )
    })
}
