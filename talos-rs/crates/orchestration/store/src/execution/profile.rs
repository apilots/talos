use super::*;
use crate::profile::ProfileStore;
use chrono::{Days, Utc};
use talos_types::{ProfileDailyUsage, ProfileModelUsage, ProfileReadResponse};

#[derive(Debug, Clone, Copy)]
pub struct ProfileRetention {
    pub completed_before_ms: i64,
    pub batch_size: u32,
    pub max_batches: u32,
}
impl SqliteExecutionStore {
    pub async fn read_profile(&self, user: &str) -> TalosResult<ProfileReadResponse> {
        if user.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Execution actor cannot be empty",
            ));
        }
        self.read_profile_at(user, Utc::now()).await
    }

    async fn read_profile_at(
        &self,
        user: &str,
        now: chrono::DateTime<Utc>,
    ) -> TalosResult<ProfileReadResponse> {
        let timezone_name = self
            .profile_timezone
            .read()
            .expect("Execution Profile timezone lock")
            .clone();
        let timezone = timezone_name.parse::<chrono_tz::Tz>().map_err(|error| {
            TalosError::internal_with_source("Invalid Profile timezone.", error)
        })?;
        let as_of_date = now.with_timezone(&timezone).date_naive();
        let start_date = as_of_date
            .checked_sub_days(Days::new(363))
            .ok_or_else(|| TalosError::internal("profile date window underflow"))?;
        let start_date = start_date.format("%Y-%m-%d").to_string();
        let as_of_date = as_of_date.format("%Y-%m-%d").to_string();
        let profiles = self.profile_store();
        let (session_count, message_count, project_count) = self.profile_counts(user).await?;
        let (usage, daily_usage, model_usage) = tokio::try_join!(
            profiles.usage_summary(user),
            profiles.daily_usage(user, &start_date, &as_of_date),
            profiles.model_usage(user, 3),
        )?;

        let profile = ProfileReadResponse {
            session_count,
            message_count,
            project_count,
            usage: usage.usage,
            usage_available: usage.usage_available,
            usage_session_count: usage.usage_session_count,
            usage_started_at: usage
                .usage_started_at_ms
                .map(|timestamp| timestamp.div_euclid(1_000)),
            as_of_date,
            daily_usage: daily_usage
                .into_iter()
                .map(|usage| ProfileDailyUsage {
                    date: usage.date,
                    usage: usage.usage,
                    usage_available: usage.usage_available,
                })
                .collect(),
            model_usage: model_usage
                .into_iter()
                .map(|usage| ProfileModelUsage {
                    model_ref: usage.model_ref,
                    turn_count: usage.turn_count,
                    usage: usage.usage,
                    usage_available: usage.usage_available,
                })
                .collect(),
        };
        Ok(profile)
    }

    /// Preserve the open-mode native-job boundary for orphaned historical usage.
    pub async fn verify_anonymous_profile_owner(&self, user: &str) -> TalosResult<()> {
        let foreign: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM turn_usage WHERE user_id NOT IN (?, 'anonymous', ?))",
        )
        .bind(user)
        .bind(talos_types::LOCAL_COMPUTER_ID)
        .fetch_one(&self.pool)
        .await
        .map_err(database_error)?;
        if foreign {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Native job controls require ownership of the execution Computer",
            ));
        }
        Ok(())
    }

    pub async fn retain_profile(&self, request: ProfileRetention) -> TalosResult<u64> {
        if request.batch_size == 0 || request.max_batches == 0 {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Profile retention limits must be positive.",
            ));
        }
        let profiles = self.profile_store();
        let mut deleted = 0;
        for _ in 0..request.max_batches {
            let batch = profiles
                .delete_finalized_before(request.completed_before_ms, request.batch_size as usize)
                .await?;
            deleted += batch;
            if batch < u64::from(request.batch_size) {
                break;
            }
        }
        Ok(deleted)
    }

    /// Account for an auxiliary memory call outside a Turn settlement or Dream receipt.
    pub async fn record_memory_usage(
        &self,
        session: &AgentSessionContext,
        kind: talos_types::ModelUsageKind,
        call: &agent_protocol::AgentMemoryModelUsage,
    ) -> TalosResult<()> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        // Reserve the writer before the usage lookup to prevent concurrent SQLite
        // readers from racing to upgrade stale snapshots on insert.
        Self::reserve_writer_binding(&mut tx, session).await?;
        Self::record_model_usage_in(&mut tx, session, kind, call).await?;
        tx.commit().await.map_err(database_error)
    }

    pub(super) async fn record_model_usage_in(
        tx: &mut Transaction<'_, Sqlite>,
        session: &AgentSessionContext,
        kind: talos_types::ModelUsageKind,
        call: &agent_protocol::AgentMemoryModelUsage,
    ) -> TalosResult<()> {
        let completed_at_ms = call.completed_at.checked_mul(1_000).ok_or_else(|| {
            TalosError::internal("Model usage timestamp exceeds supported range.")
        })?;
        let timezone = call.timezone.parse::<chrono_tz::Tz>().map_err(|error| {
            TalosError::internal_with_source("Invalid model usage timezone.", error)
        })?;
        let date = chrono::DateTime::from_timestamp_millis(completed_at_ms)
            .ok_or_else(|| TalosError::internal("Model usage timestamp is invalid."))?
            .with_timezone(&timezone)
            .date_naive()
            .format("%Y-%m-%d")
            .to_string();
        crate::profile::write::record_model_call_usage_in(
            tx,
            crate::profile::ModelCallUsageUpdate {
                user_id: session.workspace.user_id.clone(),
                session_id: Some(session.session_id.clone()),
                request_id: call.request_id.clone(),
                kind,
                model_ref: call.model_ref.clone(),
                usage: call.usage.clone(),
                usage_available: call.usage.is_available(),
                timezone: call.timezone.clone(),
                completed_at_ms,
                usage_date: date,
            },
        )
        .await
    }

    async fn profile_counts(&self, user: &str) -> TalosResult<(u64, u64, u64)> {
        let rows: Vec<(Option<String>, i64)> = sqlx::query_as(
            "SELECT s.initial_statistics,
                (SELECT COUNT(*) FROM execution_events e
                 WHERE e.session_id=s.session_key AND e.generation=s.generation
                   AND e.event_kind='turnCompleted'
                   AND json_extract(e.settlement_json,'$.type')='finished'
                   AND EXISTS(SELECT 1 FROM execution_events u
                              WHERE u.session_id=e.session_id AND u.generation=e.generation
                                AND u.turn_id=e.turn_id AND u.event_kind='messageCompleted'
                                AND u.message_role='user' AND u.event_offset<e.event_offset))
             FROM sessions s
             WHERE COALESCE(s.workspace_user_id,s.user_id)=?
               AND NOT EXISTS (SELECT 1 FROM swarm_private_sessions WHERE session_id=s.session_key)
               AND (s.settings IS NOT NULL OR s.initial_statistics IS NOT NULL
                    OR NULLIF(s.title,'') IS NOT NULL OR s.pinned<>0)
               AND (s.binding_json IS NULL OR (s.retired=0
                 AND json_extract(s.binding_json,'$.workspace.user_id')=?
                 AND json_extract(s.binding_json,'$._execution_scope.tree_identity.type')='primary'))",
        )
        .bind(user)
        .bind(user)
        .fetch_all(&self.pool)
        .await
        .map_err(database_error)?;
        let session_count = rows.len() as u64;
        let mut message_count = 0u64;
        for (initial, user_turns) in rows {
            let initial_count = super::catalog::initial_statistics(initial)?.message_count;
            let live_count = (user_turns.max(0) as u64).saturating_mul(2);
            message_count = message_count.saturating_add(initial_count.saturating_add(live_count));
        }
        let project_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM projects WHERE user_id=?")
                .bind(user)
                .fetch_one(&self.pool)
                .await
                .map_err(database_error)?;
        Ok((session_count, message_count, project_count as u64))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[tokio::test]
    async fn profile_api_preserves_timezone_counts_and_account_isolation() {
        let directory = tempfile::tempdir().unwrap();
        let store = SqliteExecutionStore::open(&directory.path().join("execution.sqlite"))
            .await
            .unwrap();
        for (user, id) in [("alice", "local"), ("other", "private")] {
            sqlx::query("INSERT INTO sessions(session_key,user_id,provider_kind,generation,pinned,initial_statistics) VALUES(?,?,'kernel',0,0,?)")
                .bind(id)
                .bind(user)
                .bind(
                    super::super::catalog::encode_initial_statistics(
                        &agent_protocol::SessionStatistics {
                            message_count: 2,
                            ..Default::default()
                        },
                    )
                    .unwrap(),
                )
                .execute(&store.pool).await.unwrap();
            sqlx::query("INSERT INTO projects(project_id,user_id,name,directory,created_at,updated_at) VALUES(?,?,'Project',?,1,1)")
                .bind(id).bind(user).bind(format!("/{id}")).execute(&store.pool).await.unwrap();
        }
        sqlx::query("INSERT INTO sessions(session_key,user_id,provider_kind,initial_statistics)
                     SELECT 'member',user_id,provider_kind,initial_statistics FROM sessions WHERE session_key='local'")
            .execute(&store.pool).await.unwrap();
        sqlx::query("INSERT INTO swarm_private_roots VALUES ('member','task','assignment')")
            .execute(&store.pool)
            .await
            .unwrap();
        store.set_profile_timezone("Asia/Shanghai").unwrap();
        let profile = store
            .read_profile_at(
                "alice",
                Utc.with_ymd_and_hms(2026, 7, 15, 16, 30, 0).unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(profile.as_of_date, "2026-07-16");
        assert_eq!(
            (
                profile.session_count,
                profile.message_count,
                profile.project_count
            ),
            (1, 2, 1)
        );
        assert!(profile.daily_usage.is_empty());
        assert!(!profile.usage_available);
    }

    #[tokio::test]
    async fn profile_api_reads_only_this_computers_usage() {
        let directory = tempfile::tempdir().unwrap();
        let first = SqliteExecutionStore::open(&directory.path().join("first.sqlite"))
            .await
            .unwrap();
        let second = SqliteExecutionStore::open(&directory.path().join("second.sqlite"))
            .await
            .unwrap();
        sqlx::query("INSERT INTO projects(project_id,user_id,name,directory,created_at,updated_at) VALUES('p','alice','Project','/first',1,1)")
            .execute(&first.pool).await.unwrap();
        for (store, count) in [(first, 1), (second, 0)] {
            let profile = store.read_profile("alice").await.unwrap();
            assert_eq!(profile.project_count, count);
        }
    }
}

#[cfg(test)]
#[path = "profile_retention_tests.rs"]
mod retention_tests;
