use talos_error::{TalosError, TalosResult};
mod query;
mod store;
mod types;
mod usage;
pub(crate) mod write;

pub use store::{DatabaseProfileStore, ProfileStore};
pub use types::{
    ModelCallUsageUpdate, ProfileDailyUsageSummary, ProfileModelUsageSummary, ProfileUsageSummary,
    ProfileUsageUpdate, TurnUsageUpdate,
};

#[cfg(test)]
#[path = "profile_tests.rs"]
mod tests;

fn validate_positive_limit(limit: usize, label: &str) -> TalosResult<i64> {
    if limit == 0 {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            format!("{label} must be greater than zero"),
        ));
    }
    i64::try_from(limit).map_err(|_| {
        TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            format!("{label} is too large"),
        )
    })
}
