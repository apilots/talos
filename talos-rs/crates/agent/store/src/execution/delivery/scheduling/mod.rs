//! Worker-owned queue priority markers, durable per-owner monotonic epochs, and bounded FIFO scans.

mod fifo;
mod owner_lifecycle;

pub use fifo::WorkerPendingDeliveryHead;

pub(in crate::execution) use fifo::{has_pending_delivery_in_tx, is_fifo_head_in_tx};
pub(in crate::execution) use owner_lifecycle::is_automatic_admission_blocked_in_tx;
