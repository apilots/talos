//! User-scoped resource details and activity on this Computer.
use super::*;
mod agent;
mod project;
mod session;
pub(super) mod session_list;
pub(in crate::execution) use session::{
    decode_session_settings, encode_initial_statistics, encode_session_settings, initial_statistics,
};

impl WorkerExecutionStore {
    // A display can precede execution. Only fall back to it when there is no
    // execution row at all, never when a retired or foreign row failed the join.
    async fn binding_activity<'e>(
        db: impl sqlx::Executor<'e, Database = sqlx::Sqlite>,
        user: &str,
        ids: &[(&str, &str, Option<u64>)],
    ) -> TalosResult<Vec<u64>> {
        let rows: Vec<(i64, Option<String>)> = sqlx::query_as(
            "WITH bindings AS (SELECT key AS idx,value->>0 AS id,value->>1 AS agent,value->>2 AS generation FROM json_each(?1))
             SELECT
               CASE WHEN s.binding_json IS NOT NULL AND s.retired=0
                 AND (b.generation IS NULL OR s.generation=b.generation)
                 AND json_extract(s.binding_json,'$.workspace.user_id')=?2
                 AND json_extract(s.binding_json,'$.agent_id')=b.agent
               THEN COALESCE(json_extract(s.binding_json,'$._execution_scope.last_activity'),0)
               ELSE 0 END,
               CASE WHEN (
                 (s.binding_json IS NOT NULL AND s.retired=0
                  AND (b.generation IS NULL OR s.generation=b.generation)
                  AND json_extract(s.binding_json,'$.workspace.user_id')=?2
                  AND json_extract(s.binding_json,'$.agent_id')=b.agent)
                 OR
                 (s.binding_json IS NULL AND s.retired=0
                  AND COALESCE(s.workspace_user_id,s.user_id)=?2 AND s.agent_id=b.agent
                  AND (b.generation IS NULL OR s.generation=b.generation))
               ) THEN s.initial_statistics ELSE NULL END
             FROM bindings b
             LEFT JOIN sessions s ON s.session_key=b.id
             ORDER BY b.idx",
        )
        .bind(encode(&ids)?)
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
