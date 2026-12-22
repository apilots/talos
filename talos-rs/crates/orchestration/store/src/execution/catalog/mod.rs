//! User-scoped resource details and activity on this Computer.
use super::*;
mod agent;
mod project;
mod session;
pub(super) mod session_list;
pub(super) use session::initial_statistics;

impl WorkerExecutionStore {
    // A display can precede execution. Only fall back to it when there is no
    // execution row at all, never when a retired or foreign row failed the join.
    async fn binding_activity<'e>(
        db: impl sqlx::Executor<'e, Database = sqlx::Sqlite>,
        user: &str,
        ids: &[(&str, &str, Option<u64>)],
    ) -> TalosResult<Vec<u64>> {
        let rows: Vec<(i64, Option<Vec<u8>>)> = sqlx::query_as(
            "WITH bindings AS (SELECT key AS idx,value->>0 AS id,value->>1 AS agent,value->>2 AS generation FROM json_each(?))
             SELECT COALESCE(json_extract(s.binding_json,'$._execution_scope.last_activity'),0),d.initial_statistics
             FROM bindings b
             LEFT JOIN execution_sessions s ON s.session_id=b.id AND s.retired=0 AND (b.generation IS NULL OR s.generation=b.generation)
               AND json_extract(s.binding_json,'$.workspace.user_id')=? AND json_extract(s.binding_json,'$.agent_id')=b.agent
             LEFT JOIN session_display d ON d.session_id=b.id AND d.user_id=? AND d.agent_id=b.agent
               AND (d.generation=s.generation OR (
                    NOT EXISTS (SELECT 1 FROM execution_sessions WHERE session_id=b.id)
                    AND (b.generation IS NULL OR d.generation=b.generation)))
             ORDER BY b.idx",
        )
        .bind(encode(&ids)?)
        .bind(user)
        .bind(user)
        .fetch_all(db)
        .await
        .map_err(database_error)?;
        rows.into_iter()
            .map(|(activity, initial)| {
                let initial = initial_statistics(initial)?;
                Ok((activity.max(0) as u64)
                    .saturating_mul(1000)
                    .max(initial.last_activity))
            })
            .collect()
    }
}

#[cfg(test)]
#[path = "catalog_tests.rs"]
mod tests;
