use super::{record, SessionQuery};
use crate::session::SessionTreeScope;

// A merge transfers the Work but preserves its original executor on every root.
pub(super) fn agent_join(query: &SessionQuery) -> &'static str {
    if query.tree_scope == SessionTreeScope::Work {
        "JOIN agent_work_roots r ON r.session_id=sessions.session_key
         JOIN agent_work w ON w.work_id=r.work_id
         JOIN agents ON agents.agent_id=w.owner_id AND agents.user_id=sessions.user_id
           AND NOT agents.pending AND NOT agents.retired AND NOT agents.system"
    } else {
        record::SESSION_AGENT_JOIN
    }
}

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
        sql.push_str(agent_join(query));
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
        agent_join(query)
    ));
    (sql, params)
}

pub(super) fn append_session_filters(
    query: &SessionQuery,
    sql: &mut String,
    params: &mut Vec<String>,
) {
    let mut clauses = vec![
        "sessions.settings IS NOT NULL",
        "NOT EXISTS (SELECT 1 FROM swarm_private_sessions WHERE session_id=sessions.session_key)",
    ];
    match &query.tree_scope {
        SessionTreeScope::Primary => {
            clauses.push("sessions.tree_root_session_id IS NULL");
            clauses.push(if query.bound_agent_id.is_some() {
                "sessions.kind = 'primary'"
            } else {
                "sessions.kind = 'standard'"
            });
        }
        SessionTreeScope::Work => {
            if query.user_id.is_none() || query.bound_agent_id.is_none() {
                clauses.push("0");
            }
            clauses.push("sessions.kind = 'work' AND sessions.tree_root_session_id IS NULL");
            clauses.push(
                "NOT EXISTS (SELECT 1 FROM child_sessions WHERE session_id=sessions.session_key)",
            );
        }
        SessionTreeScope::SubagentTree {
            tree_root_session_id,
        } => {
            clauses.push("sessions.tree_root_session_id = ?");
            params.push(tree_root_session_id.clone());
        }
        SessionTreeScope::All => {}
    }
    if let Some(pinned) = query.pinned {
        clauses.push(if pinned {
            "sessions.pinned = 1"
        } else {
            "sessions.pinned = 0"
        });
    }
    if query.without_project {
        clauses.push("NOT EXISTS (SELECT 1 FROM projects p WHERE p.user_id=sessions.user_id AND p.project_id=sessions.project_id)");
    }
    if query.exclude_read_only {
        clauses.push("sessions.read_only = 0");
    }
    if let Some(kind) = query.provider_kind {
        clauses.push("sessions.provider_kind = ?");
        params.push(kind.as_str().to_string());
    }
    if let Some(agent_id) = &query.bound_agent_id {
        clauses.push("agents.agent_id = ?");
        params.push(agent_id.clone());
    }
    for (clause, value) in [
        ("sessions.user_id = ?", &query.user_id),
        ("sessions.project_id = ?", &query.project_id),
    ] {
        if let Some(value) = value.as_deref() {
            clauses.push(clause);
            params.push(value.to_string());
        }
    }
    if let Some(after) = &query.after {
        clauses.push(
            "sessions.created_at <= ? AND (sessions.created_at < ? OR sessions.session_key > ?)",
        );
        params.push(after.timestamp.to_string());
        params.push(after.timestamp.to_string());
        params.push(after.session_id.clone());
    }
    sql.push_str(" WHERE ");
    sql.push_str(&clauses.join(" AND "));
}
