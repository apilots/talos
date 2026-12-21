use async_trait::async_trait;
use talos_error::TalosResult;

use super::{
    ProfileDailyUsageSummary, ProfileModelUsageSummary, ProfileUsageSummary, ProfileUsageUpdate,
    TurnUsageUpdate,
};

/// Reads and records Profile usage without exposing database records.
///
/// The Profile service uses this interface for user-scoped aggregates and the
/// Turn service records cumulative settlement snapshots. Implementations own SQL
/// and persistence validation; callers do not receive transactions or rows.
#[async_trait]
pub trait ProfileStore: Send + Sync {
    /// Persists one strongly typed Turn or completed model-call usage update.
    async fn record_usage(&self, update: ProfileUsageUpdate) -> TalosResult<()>;

    /// Records the cumulative usage of one logical Turn at waiting or completion.
    async fn record_turn_usage(&self, update: TurnUsageUpdate) -> TalosResult<()> {
        self.record_usage(ProfileUsageUpdate::Turn(update)).await
    }

    /// Removes unfinished usage when a logical Turn fails before finalization.
    async fn discard_turn_usage(&self, session_id: &str, turn_id: &str) -> TalosResult<()>;

    /// Deletes up to `limit` finalized usage rows completed before `completed_before_ms`.
    async fn delete_finalized_before(
        &self,
        completed_before_ms: i64,
        limit: usize,
    ) -> TalosResult<u64>;

    async fn usage_summary(&self, user_id: &str) -> TalosResult<ProfileUsageSummary>;

    async fn daily_usage(
        &self,
        user_id: &str,
        start_date: &str,
        end_date: &str,
    ) -> TalosResult<Vec<ProfileDailyUsageSummary>>;

    async fn model_usage(
        &self,
        user_id: &str,
        limit: usize,
    ) -> TalosResult<Vec<ProfileModelUsageSummary>>;
}

/// SQLite-backed Profile usage repository.
pub struct DatabaseProfileStore {
    pub(super) storage: talos_storage::SqliteStorage,
}

impl DatabaseProfileStore {
    /// Creates a Profile repository sharing the supplied SQLite writer.
    pub fn new(storage: &talos_storage::SqliteStorage) -> Self {
        Self {
            storage: storage.clone(),
        }
    }

    /// Creates an isolated migrated SQLite `:memory:` Profile repository for tests.
    pub async fn in_memory() -> TalosResult<Self> {
        let storage = talos_storage::SqliteStorage::new("sqlite::memory:").await?;
        sqlx::raw_sql(include_str!(
            "../execution/migrations/sqlite/0023_profile.sql"
        ))
        .execute(storage.pool())
        .await
        .map_err(talos_storage::storage_error("initialize Worker profile"))?;
        Ok(Self::new(&storage))
    }
}

#[async_trait]
impl ProfileStore for DatabaseProfileStore {
    async fn record_usage(&self, update: ProfileUsageUpdate) -> TalosResult<()> {
        super::write::record_usage(&self.storage, update).await
    }

    async fn discard_turn_usage(&self, session_id: &str, turn_id: &str) -> TalosResult<()> {
        super::write::discard_turn_usage(&self.storage, session_id, turn_id).await
    }

    async fn delete_finalized_before(
        &self,
        completed_before_ms: i64,
        limit: usize,
    ) -> TalosResult<u64> {
        super::write::delete_finalized_before(&self.storage, completed_before_ms, limit).await
    }

    async fn usage_summary(&self, user_id: &str) -> TalosResult<ProfileUsageSummary> {
        super::query::usage_summary(self.storage.pool(), user_id).await
    }

    async fn daily_usage(
        &self,
        user_id: &str,
        start_date: &str,
        end_date: &str,
    ) -> TalosResult<Vec<ProfileDailyUsageSummary>> {
        super::query::daily_usage(self.storage.pool(), user_id, start_date, end_date).await
    }

    async fn model_usage(
        &self,
        user_id: &str,
        limit: usize,
    ) -> TalosResult<Vec<ProfileModelUsageSummary>> {
        super::query::model_usage(self.storage.pool(), user_id, limit).await
    }
}
