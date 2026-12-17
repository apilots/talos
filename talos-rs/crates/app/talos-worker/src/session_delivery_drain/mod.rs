//! Worker-local busy Session delivery scheduler and per-owner OS lease lifecycle.

mod owner_leases;
mod scan;

pub(crate) use owner_leases::QueueOwnerLeases;
pub(crate) use scan::{
    SessionDeliveryDrainState, SessionDeliveryDrainTask, DELIVERY_DRAIN_INTERVAL,
};

#[cfg(test)]
#[path = "../session_delivery_drain_tests.rs"]
mod tests;
