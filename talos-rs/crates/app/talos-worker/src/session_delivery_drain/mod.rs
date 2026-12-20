//! Worker-local busy Session delivery scheduler.

mod scan;

pub(crate) use scan::{
    SessionDeliveryDrainState, SessionDeliveryDrainTask, DELIVERY_DRAIN_INTERVAL,
};

#[cfg(test)]
#[path = "../session_delivery_drain_tests.rs"]
mod tests;
