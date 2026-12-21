use super::*;
use crate::profile::ProfileStore;
use chrono::{Days, Utc};
use talos_types::{ProfileDailyUsage, ProfileModelUsage, ProfileReadResponse};

impl WorkerExecutionStore {
    pub async fn read_profile(
        &self,
        user: &str,
        request: agent_protocol::WorkerProfileRequest,
    ) -> TalosResult<agent_protocol::WorkerProfileResponse> {
        self.read_profile_at(user, request, Utc::now()).await
    }

    async fn read_profile_at(
        &self,
        user: &str,
        request: agent_protocol::WorkerProfileRequest,
        now: chrono::DateTime<Utc>,
    ) -> TalosResult<agent_protocol::WorkerProfileResponse> {
        let timezone = request.timezone.parse::<chrono_tz::Tz>().map_err(|error| {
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
        Ok(agent_protocol::WorkerProfileResponse {
            profile_json: serde_json::to_string(&profile).map_err(|error| {
                TalosError::internal_with_source("Encode Worker Profile.", error)
            })?,
        })
    }

    async fn profile_counts(&self, user: &str) -> TalosResult<(u64, u64, u64)> {
        let bindings: Vec<(String, String, i64)> = sqlx::query_as(
            "SELECT d.session_id,d.agent_id,d.generation FROM session_display d
             LEFT JOIN sessions s ON s.session_id=d.session_id
             WHERE d.user_id=? AND (s.session_id IS NULL OR (s.retired=0
               AND s.generation=d.generation
               AND json_extract(s.binding_json,'$.workspace.user_id')=?
               AND json_extract(s.binding_json,'$._execution_scope.tree_identity.type')='primary'))"
        ).bind(user).bind(user).fetch_all(&self.pool).await.map_err(database_error)?;
        let session_count = bindings.len() as u64;
        let page = self
            .list_session_displays(
                user,
                agent_protocol::SessionDisplayQuery {
                    bindings: bindings
                        .into_iter()
                        .map(
                            |(session_id, agent_id, _generation)| agent_protocol::SessionListKey {
                                session_id,
                                agent_id,
                                baseline: 0,
                            },
                        )
                        .collect(),
                    limit: u64::MAX,
                    ..Default::default()
                },
            )
            .await?;
        let message_count = page
            .rows
            .into_iter()
            .filter_map(|row| row.display.and_then(|display| display.statistics))
            .map(|statistics| statistics.message_count)
            .sum();
        let project_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM projects WHERE user_id=? AND directory IS NOT NULL",
        )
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
    use prost::Message;

    #[tokio::test]
    async fn profile_api_preserves_timezone_counts_and_account_isolation() {
        let directory = tempfile::tempdir().unwrap();
        let store = WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
            .await
            .unwrap();
        for (user, id) in [("alice", "local"), ("other", "private")] {
            sqlx::query("INSERT INTO session_display(session_id,user_id,agent_id,generation,pinned,initial_statistics) VALUES(?,?,'agent',0,0,?)")
                .bind(id).bind(user).bind(agent_protocol::SessionStatistics { message_count:2, ..Default::default() }.encode_to_vec())
                .execute(&store.pool).await.unwrap();
            sqlx::query("INSERT INTO projects(project_id,user_id,name,directory,created_at,updated_at) VALUES(?,?,'Project',?,1,1)")
                .bind(id).bind(user).bind(format!("/{id}")).execute(&store.pool).await.unwrap();
        }
        let response = store
            .read_profile_at(
                "alice",
                agent_protocol::WorkerProfileRequest {
                    timezone: "Asia/Shanghai".into(),
                },
                Utc.with_ymd_and_hms(2026, 7, 15, 16, 30, 0).unwrap(),
            )
            .await
            .unwrap();
        let profile: ProfileReadResponse = serde_json::from_str(&response.profile_json).unwrap();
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
        let first = WorkerExecutionStore::open(&directory.path().join("first.sqlite"))
            .await
            .unwrap();
        let second = WorkerExecutionStore::open(&directory.path().join("second.sqlite"))
            .await
            .unwrap();
        sqlx::query("INSERT INTO projects(project_id,user_id,name,directory,created_at,updated_at) VALUES('p','alice','Project','/first',1,1)")
            .execute(&first.pool).await.unwrap();
        for (store, count) in [(first, 1), (second, 0)] {
            let response = store
                .read_profile(
                    "alice",
                    agent_protocol::WorkerProfileRequest {
                        timezone: "UTC".into(),
                    },
                )
                .await
                .unwrap();
            let profile: ProfileReadResponse =
                serde_json::from_str(&response.profile_json).unwrap();
            assert_eq!(profile.project_count, count);
        }
    }
}
