use std::time::{SystemTime, UNIX_EPOCH};

/// Explicit product runtime policy distinguishing shared Server deployments
/// from personal Desktop or CLI hosts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimePolicy {
    PersonalDesktop,
    SharedServer,
}

/// Return a millisecond timestamp.
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}
