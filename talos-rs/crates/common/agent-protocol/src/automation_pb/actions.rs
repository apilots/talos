use super::{invalid, required};
use talos_error::TalosResult;

pub(crate) fn required_id(id: String) -> TalosResult<String> {
    required(&id)?;
    Ok(id)
}

pub(crate) fn positive_delay(minutes: u32) -> TalosResult<u32> {
    if minutes == 0 {
        return Err(invalid());
    }
    Ok(minutes)
}
