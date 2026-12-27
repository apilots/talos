use super::{append_session_filters, record, SessionQuery};

pub(super) fn activity_page(query: &SessionQuery) -> (String, Vec<String>) {
    // Select the page before evaluating per-Session usage and execution subqueries.
    let mut sql = String::from(
            "WITH candidates AS (
                SELECT sessions.session_key, COALESCE(NULLIF(MAX(
                    COALESCE(json_extract(sessions.initial_statistics,'$.last_activity'),0),
                    COALESCE(json_extract(sessions.binding_json,'$._execution_scope.last_activity'),0)*1000
                ),0), NULLIF(json_extract(sessions.initial_statistics,'$.created_at'),0),
                sessions.created_at) AS activity FROM sessions ",
        );
    if query.bound_agent_id.is_some() {
        sql.push_str(record::SESSION_AGENT_JOIN);
    }
    let mut params = Vec::new();
    let mut filters = query.clone();
    filters.after = None; // Binding scans use creation time, not display activity.
    append_session_filters(&filters, &mut sql, &mut params);
    sql.push_str(" AND sessions.retired = 0");
    if let Some(provider) = &query.provider {
        sql.push_str(" AND sessions.source_provider = ?");
        params.push(provider.clone());
    }
    sql.push_str("), page AS MATERIALIZED (SELECT * FROM candidates");
    if let Some(after) = &query.after {
        sql.push_str(" WHERE activity < CAST(? AS INTEGER) OR (activity = CAST(? AS INTEGER) AND session_key > ?)");
        params.extend([
            after.timestamp.to_string(),
            after.timestamp.to_string(),
            after.session_id.clone(),
        ]);
    }
    sql.push_str(" ORDER BY activity DESC, session_key ASC LIMIT ? OFFSET ?)");
    params.push(
        query
            .limit
            .and_then(|v| i64::try_from(v).ok())
            .unwrap_or(-1)
            .to_string(),
    );
    params.push(
        query
            .offset
            .unwrap_or_default()
            .min(i64::MAX as usize)
            .to_string(),
    );
    sql.push_str(&format!(
        " SELECT {} FROM page JOIN sessions ON sessions.session_key=page.session_key {}
              ORDER BY page.activity DESC, page.session_key ASC",
        record::HYDRATED_SESSION_SELECT,
        record::SESSION_AGENT_JOIN
    ));
    (sql, params)
}
