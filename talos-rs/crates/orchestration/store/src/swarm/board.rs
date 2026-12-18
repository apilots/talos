//! Append-only Board persistence and keyset pagination for Swarms.

use talos_error::{TalosError, TalosResult};
use talos_storage::{Storage, StorageTransaction};
use talos_types::{SwarmBoardListResponse, SwarmBoardPost};

use super::store::SwarmStore;
use super::types::{
    not_found, parse_board_post_row, post_kind_str, post_outcome_str, AppendBoardPostParams,
    BoardListQuery,
};
use crate::sqlite_helpers::{
    encode_json, non_negative_i64_as, opt_encode_json, with_write_tx, StorageTxQueryExt,
};

impl SwarmStore {
    /// Appends one immutable board post with an atomically allocated monotonic `seq`.
    pub async fn append_board_post(
        &self,
        params: AppendBoardPostParams,
    ) -> TalosResult<SwarmBoardPost> {
        let recipients = encode_json(&params.recipients, "swarm board recipients")?;
        let evidence =
            opt_encode_json(params.evidence.as_ref(), "swarm board evidence")?.unwrap_or_default();
        let outcome = params.outcome.map(post_outcome_str).unwrap_or_default();
        let reply_to = params
            .reply_to_seq
            .map(|v| v.to_string())
            .unwrap_or_default();
        let created = params.created_at.to_string();
        let wake = if params.wake_coordinator { "1" } else { "0" };
        with_write_tx(&self.storage, async |tx| {
            let bump = "UPDATE swarms SET latest_seq = latest_seq + 1, last_board_at = CAST(? AS INTEGER), coordinator_wakeup_pending = CASE WHEN ? = '1' THEN 1 ELSE coordinator_wakeup_pending END WHERE swarm_id = ? RETURNING latest_seq";
            let head_row = tx
                .query_opt(bump, &[&created, wake, &params.swarm_id])
                .await?
                .ok_or_else(|| not_found("Swarm not found."))?;
            let seq_str = non_negative_i64_as::<u64>(&head_row, "latest_seq").to_string();
            let ins = "INSERT INTO swarm_board_posts (swarm_id, seq, sender, recipients_json, kind, outcome, reply_to_seq, body, evidence_json, created_at) VALUES (?, CAST(? AS INTEGER), ?, ?, ?, NULLIF(?, ''), CAST(NULLIF(?, '') AS INTEGER), ?, NULLIF(?, ''), CAST(? AS INTEGER)) RETURNING *";
            let post_row = tx
                .query_opt(
                    ins,
                    &[
                        &params.swarm_id,
                        &seq_str,
                        &params.sender,
                        &recipients,
                        post_kind_str(params.kind),
                        outcome,
                        &reply_to,
                        &params.body,
                        &evidence,
                        &created,
                    ],
                )
                .await?
                .ok_or_else(|| TalosError::internal("Inserted board post is missing."))?;
            tx.execute(
                "UPDATE swarm_members SET last_post_seq = MAX(last_post_seq, CAST(? AS INTEGER)) WHERE swarm_id = ? AND member_name = ?",
                &[&seq_str, &params.swarm_id, &params.sender],
            )
            .await?;
            parse_board_post_row(&post_row)
        })
        .await
    }

    /// Reads board posts using forward (`after_seq`) or backward (`before_seq`) keyset cursors.
    pub async fn list_board_posts(
        &self,
        query: BoardListQuery,
    ) -> TalosResult<SwarmBoardListResponse> {
        let limit = query.limit.clamp(1, 200) as usize;
        let query_limit = (limit + 1).to_string();
        let sender = query.sender.as_deref().unwrap_or("");
        let recip = query.recipient.as_deref().unwrap_or("");
        let backward = query.before_seq.is_some() && query.after_seq.is_none();
        let after = query.after_seq.unwrap_or(0).to_string();
        let before = query.before_seq.map(|v| v.to_string()).unwrap_or_default();
        let order = if backward { "DESC" } else { "ASC" };
        let sql = format!(
            "SELECT * FROM swarm_board_posts
             WHERE swarm_id = ?
               AND seq > CAST(? AS INTEGER)
               AND (? = '' OR seq < CAST(NULLIF(?, '') AS INTEGER))
               AND (? = '' OR sender = ?)
               AND (? = '' OR EXISTS (SELECT 1 FROM json_each(recipients_json) WHERE value = ?))
             ORDER BY seq {order} LIMIT ?"
        );
        let mut tx = self.storage.begin_read_transaction().await?;
        let head_row = tx
            .query_opt(
                "SELECT latest_seq FROM swarms WHERE swarm_id = ?",
                &[&query.swarm_id],
            )
            .await?
            .ok_or_else(|| not_found("Swarm not found."))?;
        let latest_seq: u64 = non_negative_i64_as(&head_row, "latest_seq");
        let rows = tx
            .query(
                &sql,
                &[
                    &query.swarm_id,
                    &after,
                    &before,
                    &before,
                    sender,
                    sender,
                    recip,
                    recip,
                    &query_limit,
                ],
            )
            .await?;
        tx.rollback().await?;
        let has_more = rows.len() > limit;
        let mut posts = rows
            .iter()
            .take(limit)
            .map(parse_board_post_row)
            .collect::<TalosResult<Vec<_>>>()?;
        if backward {
            posts.reverse();
        }
        Ok(SwarmBoardListResponse {
            swarm_id: query.swarm_id,
            latest_seq,
            posts,
            has_more,
        })
    }
}
