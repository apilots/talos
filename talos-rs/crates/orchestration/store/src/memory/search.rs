use sqlx::sqlite::SqliteRow;
use sqlx::{QueryBuilder, Sqlite};
use talos_error::{TalosError, TalosResult};
use talos_memory::{
    DreamMemoryDate, DreamMemoryMetadata, DreamMemoryProvenance, DreamMemorySourceRange,
    MemoryDurability, MemoryId, MemoryProjectId, MemoryScope, MemorySessionId,
};
use talos_types::{MemoryEntryListRequest, MemoryKind};

use super::store::MemoryStore;
use super::types::{
    memory_importance_as_str, memory_kind_as_str, parse_memory_importance, parse_memory_kind,
    MemoryIndexScope, MemoryRecord, MemorySearchQuery, MemorySearchRecord,
};
use crate::sqlite_helpers::{storage_error, SqliteRowExt};

// Evaluate on every read, including between maintenance runs and index rebuilds.
const ACTIVE_ENTRY: &str =
    "e.archived = 0 AND (e.expires_at IS NULL OR e.expires_at > unixepoch())";

impl MemoryStore {
    /// Search one user scope with deterministic ranking and bounded results.
    pub(super) async fn search(
        &self,
        scope: &MemoryScope,
        query: &MemorySearchQuery,
    ) -> TalosResult<Vec<MemorySearchRecord>> {
        let index_scope = MemoryIndexScope::from_scope(scope)?;
        let text = query.text.trim();
        let mut sql = matching_entries(
            &index_scope,
            Some(text),
            query.kinds.as_deref(),
            query.since_at,
            query.until_at,
            query.limit,
            20,
        )?;
        push_project_order(&mut sql, query);
        if text.chars().count() < 3 {
            push_short_order(&mut sql, text);
        } else {
            sql.push(
                "bm25(memory_entries_fts, 2.0, 1.0) * CASE e.importance WHEN 'high' THEN 1.2 WHEN 'low' THEN 0.8 ELSE 1.0 END ASC, e.occurred_at DESC, e.memory_id ASC LIMIT ",
            );
        }
        sql.push_bind(i64::from(query.limit));
        let rows = sql
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(storage_error("search memory"))?;
        search_records(rows, text)
    }

    pub(super) async fn list_entries(
        &self,
        scope: &MemoryScope,
        request: &MemoryEntryListRequest,
    ) -> TalosResult<(Vec<MemorySearchRecord>, Option<String>)> {
        let scope = MemoryIndexScope::from_scope(scope)?;
        let limit = request.limit.unwrap_or(30);
        let text = request.query.as_deref().map(str::trim);
        let mut sql = matching_entries(
            &scope,
            text,
            request.kinds.as_deref(),
            request.since_at,
            request.until_at,
            limit,
            100,
        )?;
        if let Some(importance) = request.importance {
            sql.push(" AND e.importance = ")
                .push_bind(memory_importance_as_str(importance));
        }
        if let Some(cursor) = &request.cursor {
            let (at, id) = parse_cursor(cursor)?;
            sql.push(" AND (e.occurred_at < ")
                .push_bind(at)
                .push(" OR (e.occurred_at = ")
                .push_bind(at)
                .push(" AND e.memory_id > ")
                .push_bind(id)
                .push("))");
        }
        sql.push(" ORDER BY e.occurred_at DESC, e.memory_id ASC LIMIT ")
            .push_bind(i64::from(limit) + 1);
        let mut rows = sql
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(storage_error("list memory entries"))?;
        let more = rows.len() > limit as usize;
        rows.truncate(limit as usize);
        let records = search_records(rows, text.unwrap_or_default())?;
        let next = records.last().filter(|_| more).map(|record| {
            format!(
                "{}:{}",
                record.memory.occurred_at,
                record.memory.memory_id.as_str()
            )
        });
        Ok((records, next))
    }

    /// Read one stable memory ID from a user scope.
    pub(super) async fn get(
        &self,
        scope: &MemoryScope,
        memory_id: &str,
    ) -> TalosResult<Option<MemoryRecord>> {
        let index_scope = MemoryIndexScope::from_scope(scope)?;
        if memory_id.trim().is_empty() {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "memory_id is required".to_string(),
            ));
        }
        sqlx::query(&format!(
            "SELECT {} FROM memory_entries e WHERE workspace_id = ? AND user_id = ? AND workspace_root = ? AND memory_id = ? AND {ACTIVE_ENTRY}",
            record_columns()
        ))
        .bind(index_scope.workspace_id())
        .bind(index_scope.user_id())
        .bind(index_scope.workspace_root())
        .bind(memory_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage_error("get memory"))?
        .map(|row| record_from_row(&row))
        .transpose()
    }
}

fn push_short_order<'a>(sql: &mut QueryBuilder<'a, Sqlite>, text: &'a str) {
    sql.push("CASE WHEN instr(lower(e.title), lower(");
    sql.push_bind(text);
    sql.push(")) > 0 THEN 0 ELSE 1 END ASC, CASE WHEN instr(lower(e.title), lower(");
    sql.push_bind(text);
    sql.push(")) > 0 THEN instr(lower(e.title), lower(");
    sql.push_bind(text);
    sql.push(")) ELSE instr(lower(e.body), lower(");
    sql.push_bind(text);
    sql.push(")) END ASC, CASE e.importance WHEN 'high' THEN 0 WHEN 'normal' THEN 1 ELSE 2 END ASC, e.occurred_at DESC, e.memory_id ASC LIMIT ");
}

fn parse_cursor(cursor: &str) -> TalosResult<(i64, &str)> {
    let invalid = || {
        TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "invalid memory entry cursor".to_string(),
        )
    };
    let (at, id) = cursor.split_once(':').ok_or_else(invalid)?;
    MemoryId::parse(id).map_err(|_| invalid())?;
    Ok((at.parse().map_err(|_| invalid())?, id))
}

fn matching_entries<'a>(
    scope: &'a MemoryIndexScope,
    text: Option<&'a str>,
    kinds: Option<&[MemoryKind]>,
    since_at: Option<i64>,
    until_at: Option<i64>,
    limit: u32,
    max_limit: u32,
) -> TalosResult<QueryBuilder<'a, Sqlite>> {
    if !(1..=max_limit).contains(&limit)
        || text.is_some_and(|q| {
            q.is_empty() || q.chars().count() > 512 || q.chars().any(char::is_control)
        })
        || kinds.is_some_and(<[_]>::is_empty)
        || since_at
            .zip(until_at)
            .is_some_and(|(since, until)| since > until)
    {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "invalid memory search request".to_string(),
        ));
    }
    let mut sql = QueryBuilder::new(format!("SELECT {} FROM ", record_columns_with_alias("e")));
    match text {
        Some(text) if text.chars().count() >= 3 => {
            sql.push("memory_entries_fts JOIN memory_entries e ON e.row_id = memory_entries_fts.rowid WHERE memory_entries_fts MATCH ")
                .push_bind(fts_literal(text));
        }
        Some(text) => {
            sql.push("memory_entries e WHERE (instr(lower(e.title), lower(")
                .push_bind(text)
                .push(")) > 0 OR instr(lower(e.body), lower(")
                .push_bind(text)
                .push(")) > 0)");
        }
        None => {
            sql.push("memory_entries e WHERE 1");
        }
    }
    sql.push(" AND ")
        .push(ACTIVE_ENTRY)
        .push(" AND e.workspace_id = ")
        .push_bind(scope.workspace_id())
        .push(" AND e.user_id = ")
        .push_bind(scope.user_id())
        .push(" AND e.workspace_root = ")
        .push_bind(scope.workspace_root());
    if let Some(kinds) = kinds {
        sql.push(" AND e.kind IN (");
        let mut separated = sql.separated(", ");
        for kind in kinds {
            separated.push_bind(memory_kind_as_str(*kind));
        }
        separated.push_unseparated(")");
    }
    if let Some(since_at) = since_at {
        sql.push(" AND e.occurred_at >= ").push_bind(since_at);
    }
    if let Some(until_at) = until_at {
        sql.push(" AND e.occurred_at <= ").push_bind(until_at);
    }
    Ok(sql)
}

fn search_records(rows: Vec<SqliteRow>, text: &str) -> TalosResult<Vec<MemorySearchRecord>> {
    rows.into_iter()
        .enumerate()
        .map(|(index, row)| {
            let memory = record_from_row(&row)?;
            Ok(MemorySearchRecord {
                preview: build_preview(&memory.body, text),
                memory,
                rank: u32::try_from(index.saturating_add(1)).unwrap_or(u32::MAX),
            })
        })
        .collect()
}

fn push_project_order<'a>(sql: &mut QueryBuilder<'a, Sqlite>, query: &'a MemorySearchQuery) {
    sql.push(" ORDER BY ");
    if let Some(project_id) = &query.active_project_id {
        sql.push("CASE WHEN e.project_id = ")
            .push_bind(project_id)
            .push(" THEN 0 WHEN e.project_id IS NULL THEN 1 ELSE 2 END, ");
    }
}

fn fts_literal(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

fn build_preview(body: &str, query: &str) -> String {
    let start = if query.is_empty() {
        0
    } else {
        let folded_body = body.to_lowercase();
        let folded_query = query.to_lowercase();
        let match_start = folded_body
            .find(&folded_query)
            .map(|byte_index| folded_body[..byte_index].chars().count());
        match_start.unwrap_or(0).saturating_sub(80)
    };
    body.chars()
        .skip(start)
        .take(300)
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn record_columns() -> &'static str {
    "memory_id, title, body, kind, importance, occurred_at, source_date, session_id, source_from_seq, source_until_seq, durability, expires_at, archived, project_id, formation"
}

fn record_columns_with_alias(alias: &str) -> String {
    record_columns()
        .split(", ")
        .map(|column| format!("{alias}.{column}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn record_from_row(row: &SqliteRow) -> TalosResult<MemoryRecord> {
    let memory_id: String = row.col("memory_id")?;
    let source_date: String = row.col("source_date")?;
    let session_id: Option<String> = row.col("session_id")?;
    let source_from_seq = row.opt_u64_col("source_from_seq")?;
    let source_until_seq = row.opt_u64_col("source_until_seq")?;
    let occurred_at = row.col("occurred_at")?;
    Ok(MemoryRecord {
        memory_id: MemoryId::parse(memory_id).map_err(invalid_stored_memory)?,
        title: row.col("title")?,
        body: row.col("body")?,
        kind: parse_memory_kind(&row.col::<String>("kind")?)?,
        importance: parse_memory_importance(&row.col::<String>("importance")?)?,
        occurred_at,
        formation: row
            .col::<Option<String>>("formation")?
            .as_deref()
            .map(talos_memory::FormationStamp::parse)
            .transpose()
            .map_err(invalid_stored_memory)?,
        metadata: DreamMemoryMetadata {
            durability: MemoryDurability::parse(
                &row.col::<String>("durability")?,
                row.col("expires_at")?,
                occurred_at,
            )
            .map_err(invalid_stored_memory)?,
            archived: row.col("archived")?,
            project_id: row
                .col::<Option<String>>("project_id")?
                .map(MemoryProjectId::parse)
                .transpose()
                .map_err(invalid_stored_memory)?,
        },
        source_date: DreamMemoryDate::parse(&source_date).map_err(invalid_stored_memory)?,
        provenance: decode_provenance(session_id, source_from_seq, source_until_seq)?,
    })
}

fn decode_provenance(
    session_id: Option<String>,
    source_from_seq: Option<u64>,
    source_until_seq: Option<u64>,
) -> TalosResult<DreamMemoryProvenance> {
    match (session_id, source_from_seq, source_until_seq) {
        (None, None, None) => Ok(DreamMemoryProvenance::UserAuthored),
        (Some(session_id), Some(from_seq), Some(until_seq)) => {
            Ok(DreamMemoryProvenance::Generated {
                session_id: MemorySessionId::parse(session_id).map_err(invalid_stored_memory)?,
                source_range: DreamMemorySourceRange::new(from_seq, until_seq)
                    .map_err(invalid_stored_memory)?,
            })
        }
        _ => Err(TalosError::internal(
            "stored Dream Memory provenance is incomplete",
        )),
    }
}

fn invalid_stored_memory(error: talos_memory::DreamMemoryError) -> TalosError {
    TalosError::internal_with_source(
        "invalid stored Dream Memory; technical details were withheld.",
        error,
    )
}
