//! Drain sealed upgrade batches. New deliveries never write these rows.
use super::DatabaseSessionStore;
use crate::sqlite_helpers::StorageRowExt;
use agent_protocol::TimelineImport;
use talos_error::{ErrorCode, TalosError, TalosResult};

impl DatabaseSessionStore {
    pub(super) async fn timeline_batch(
        &self,
        id: &str,
        node: &str,
        generation: u64,
    ) -> TalosResult<Option<(i64, Vec<TimelineImport>)>> {
        let rows = self
            .storage
            .query(
                "SELECT batch,node_id,value->>'$.id' AS id,value->>'$.turn' AS turn_id,
            value->>'$.seq' AS seq,value->>'$.at' AS persisted_at,value->>'$.offset' AS source,
            value->>'$.notice' AS notice FROM
            (SELECT batch,node_id,body FROM session_transfers WHERE session_id=? AND generation=?
             AND kind='timeline' ORDER BY batch LIMIT 1),json_each(body)",
                &[id, &generation.to_string()],
            )
            .await?;
        let Some(first) = rows.first() else {
            return Ok(None);
        };
        const INVALID: &str = "The session history transfer is incomplete.";
        if first.get_string("node_id").as_deref() != Some(node) {
            return Err(TalosError::authorization_denied());
        }
        let batch = first.req_i64("batch", INVALID)?;
        let positions = rows
            .into_iter()
            .map(|r| {
                let worker_offset = r.get_i64("source");
                let notice_json = r.get_string("notice");
                if worker_offset.is_none() && notice_json.is_none() {
                    return Err(TalosError::new(ErrorCode::EventCursorExpired, INVALID));
                }
                Ok(TimelineImport {
                    event_seq: r.req_i64("id", INVALID)?,
                    turn_id: r.req_str("turn_id", INVALID)?,
                    persisted_at: r.req_i64("persisted_at", INVALID)?,
                    sequence: r.get_i64("seq").and_then(|n| n.try_into().ok()),
                    worker_offset,
                    notice_json,
                    terminal: false,
                })
            })
            .collect::<TalosResult<_>>()?;
        Ok(Some((batch, positions)))
    }
}
