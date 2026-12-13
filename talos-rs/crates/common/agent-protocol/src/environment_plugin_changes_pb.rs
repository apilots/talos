use crate::{
    environment_pb as wire, WorkerPluginInstall, WorkerPluginPrepared, WorkerPluginUpdate,
};
use talos_error::TalosResult;

pub(crate) fn validate_prepared(value: &WorkerPluginPrepared) -> TalosResult<()> {
    if value.preparation_id.is_empty() {
        return Err(wire::invalid());
    }
    Ok(())
}

pub(crate) fn validate_worker_install(value: &WorkerPluginInstall) -> TalosResult<()> {
    if value.preparation_id.is_empty() {
        return Err(wire::invalid());
    }
    Ok(())
}

pub(crate) fn validate_worker_update(value: &WorkerPluginUpdate) -> TalosResult<()> {
    if value.preparation_id.is_empty() {
        return Err(wire::invalid());
    }
    Ok(())
}
