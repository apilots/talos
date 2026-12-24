//! Bind native scheduler controls to the execution host's configuration.
use std::path::PathBuf;
use talos_config::YamlConfigStore;
use talos_error::{TalosError, TalosResult};
use talos_store::automation::native_jobs::{
    NativeJobControlStore, NativeJobStoreFuture, SetNativeJobPaused,
};
use talos_types::BuiltinJobId;

pub(crate) struct YamlNativeJobControlStore(YamlConfigStore);
impl YamlNativeJobControlStore {
    pub(crate) fn new(path: impl Into<PathBuf>) -> Self {
        Self(YamlConfigStore::new(path.into()))
    }
}
impl NativeJobControlStore for YamlNativeJobControlStore {
    fn load_paused<'a>(&'a self, instance: &'a str) -> NativeJobStoreFuture<'a, Vec<BuiltinJobId>> {
        Box::pin(async move {
            self.0
                .load_native_job_pauses(instance)?
                .into_iter()
                .map(|job| parse_job(&job))
                .collect()
        })
    }
    fn set_paused<'a>(&'a self, update: SetNativeJobPaused<'a>) -> NativeJobStoreFuture<'a, ()> {
        Box::pin(async move {
            self.0.set_native_job_paused(
                update.execution_instance_id,
                update.job_id.as_str(),
                update.paused,
            )
        })
    }
}
fn parse_job(job: &str) -> TalosResult<BuiltinJobId> {
    match job {
        "profile-usage-retention" => Ok(BuiltinJobId::ProfileUsageRetention),
        "dream-memory-maintenance" => Ok(BuiltinJobId::DreamMemoryMaintenance),
        _ => Err(TalosError::internal(
            "Unknown maintenance job in host configuration.",
        )),
    }
}

#[cfg(test)]
#[path = "native_job_controls_tests.rs"]
mod tests;
