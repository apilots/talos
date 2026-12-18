//! Causal chain accounting, admitted-parent checks, and cycle prevention.

use std::num::NonZeroU32;

use sqlx::{Sqlite, Transaction};
use talos_error::{ErrorCode, TalosError, TalosResult};

use super::types::{
    ResolvedChain, WorkerDeliveryCausalOrigin, WorkerDeliveryRequester,
    WorkerDeliveryReservationRequest,
};
use crate::execution::{conflict, database_error, encode};

pub(super) async fn reserve_chain_hop(
    tx: &mut Transaction<'_, Sqlite>,
    request: &WorkerDeliveryReservationRequest,
    delivery_id: &str,
    caller_generation: Option<u64>,
    max_automatic_hops: NonZeroU32,
    approval_id: Option<&str>,
) -> TalosResult<ResolvedChain> {
    let user_id = request.requester.user_id();
    let max_hops = i64::from(max_automatic_hops.get());
    if approval_id.is_some() {
        sqlx::query("INSERT INTO delivery_chains(chain_root_delivery_id, user_id, turn_root_key, hop_count) VALUES (?, ?, NULL, 1)")
            .bind(delivery_id).bind(user_id)
            .execute(&mut **tx).await.map_err(database_error)?;
        return Ok(ResolvedChain {
            chain_root_delivery_id: delivery_id.to_owned(),
            parent_delivery_id: None,
        });
    }
    match &request.requester {
        WorkerDeliveryRequester::Client { .. } => {
            sqlx::query(
                "INSERT INTO delivery_chains(chain_root_delivery_id, user_id, turn_root_key, hop_count)
                 VALUES (?, ?, NULL, 0)",
            )
            .bind(delivery_id)
            .bind(user_id)
            .execute(&mut **tx)
            .await
            .map_err(database_error)?;
            Ok(ResolvedChain {
                chain_root_delivery_id: delivery_id.to_owned(),
                parent_delivery_id: None,
            })
        }
        WorkerDeliveryRequester::Tool {
            caller,
            causal_origin: WorkerDeliveryCausalOrigin::FreshTurn,
            ..
        } => {
            let caller_gen = caller_generation.ok_or_else(conflict)?;
            // A Turn started by an admitted delivery must use FollowUp with that parent
            // rather than resetting its causal budget via FreshTurn.
            let started_by_delivery: bool = sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1 FROM live_deliveries
                    WHERE target_session_id = ?
                      AND target_generation = ?
                      AND status = 'admitted'
                      AND admitted_turn_id = ?
                )",
            )
            .bind(&caller.session_id)
            .bind(caller_gen as i64)
            .bind(&caller.turn_id)
            .fetch_one(&mut **tx)
            .await
            .map_err(database_error)?;
            if started_by_delivery {
                return Err(TalosError::authorization_denied());
            }

            let turn_root_key =
                encode(&(user_id, &caller.session_id, caller_gen, &caller.turn_id))?;
            let existing: Option<(String, i64)> = sqlx::query_as(
                "SELECT chain_root_delivery_id, hop_count
                 FROM delivery_chains
                 WHERE turn_root_key = ?",
            )
            .bind(&turn_root_key)
            .fetch_optional(&mut **tx)
            .await
            .map_err(database_error)?;
            if let Some((root_id, hop_count)) = existing {
                ensure_new_target(tx, &root_id, &request.target_session_id).await?;
                if hop_count >= max_hops {
                    return Err(TalosError::new(
                        ErrorCode::SessionBudgetExceeded,
                        "Delivery causal chain hop limit exceeded.",
                    ));
                }
                sqlx::query(
                    "UPDATE delivery_chains
                     SET hop_count = hop_count + 1
                     WHERE chain_root_delivery_id = ?",
                )
                .bind(&root_id)
                .execute(&mut **tx)
                .await
                .map_err(database_error)?;
                Ok(ResolvedChain {
                    chain_root_delivery_id: root_id,
                    parent_delivery_id: None,
                })
            } else {
                sqlx::query(
                    "INSERT INTO delivery_chains(chain_root_delivery_id, user_id, turn_root_key, hop_count)
                     VALUES (?, ?, ?, 1)",
                )
                .bind(delivery_id)
                .bind(user_id)
                .bind(&turn_root_key)
                .execute(&mut **tx)
                .await
                .map_err(database_error)?;
                Ok(ResolvedChain {
                    chain_root_delivery_id: delivery_id.to_owned(),
                    parent_delivery_id: None,
                })
            }
        }
        WorkerDeliveryRequester::Tool {
            caller,
            causal_origin: WorkerDeliveryCausalOrigin::FollowUp { parent_delivery_id },
            ..
        } => {
            let caller_gen = caller_generation.ok_or_else(conflict)?;
            let parent: Option<(String, String, i64, String, Option<String>, String)> =
                sqlx::query_as(
                    "SELECT user_id, target_session_id, target_generation, status,
                            admitted_turn_id, chain_root_delivery_id
                     FROM live_deliveries
                     WHERE delivery_id = ?",
                )
                .bind(parent_delivery_id)
                .fetch_optional(&mut **tx)
                .await
                .map_err(database_error)?;
            let (
                parent_user_id,
                parent_target_session_id,
                parent_target_gen,
                parent_status,
                parent_admitted_turn_id,
                chain_root_id,
            ) = parent.ok_or_else(|| {
                TalosError::new(ErrorCode::InvalidRequest, "Parent delivery does not exist.")
            })?;
            if parent_user_id != user_id
                || parent_target_session_id != caller.session_id
                || parent_target_gen != caller_gen as i64
                || parent_status != "admitted"
                || parent_admitted_turn_id.as_deref() != Some(caller.turn_id.as_str())
            {
                return Err(TalosError::authorization_denied());
            }

            ensure_new_target(tx, &chain_root_id, &request.target_session_id).await?;
            let hop_count: i64 = sqlx::query_scalar(
                "SELECT hop_count FROM delivery_chains WHERE chain_root_delivery_id = ?",
            )
            .bind(&chain_root_id)
            .fetch_one(&mut **tx)
            .await
            .map_err(database_error)?;
            if hop_count >= max_hops {
                return Err(TalosError::new(
                    ErrorCode::SessionBudgetExceeded,
                    "Delivery causal chain hop limit exceeded.",
                ));
            }
            sqlx::query(
                "UPDATE delivery_chains
                 SET hop_count = hop_count + 1
                 WHERE chain_root_delivery_id = ?",
            )
            .bind(&chain_root_id)
            .execute(&mut **tx)
            .await
            .map_err(database_error)?;

            Ok(ResolvedChain {
                chain_root_delivery_id: chain_root_id,
                parent_delivery_id: Some(parent_delivery_id.clone()),
            })
        }
    }
}

async fn ensure_new_target(
    tx: &mut Transaction<'_, Sqlite>,
    root: &str,
    target: &str,
) -> TalosResult<()> {
    let repeated: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM live_deliveries WHERE chain_root_delivery_id = ?
         AND (target_session_id = ? OR caller_session_id = ?))
         OR EXISTS (SELECT 1 FROM delivery_chains, json_each(visited_json)
                    WHERE chain_root_delivery_id = ? AND value = ?)",
    )
    .bind(root)
    .bind(target)
    .bind(target)
    .bind(root)
    .bind(target)
    .fetch_one(&mut **tx)
    .await
    .map_err(database_error)?;
    if repeated {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Repeated Session in delivery chain.",
        ));
    }
    Ok(())
}
