//! Network interface and host generation observation for Direct route fencing.
//!
//! Direct LAN bindings are tied to the current local network topology. When OS
//! network interfaces or host-provided network generations change, cached Direct
//! sessions, resolves, LAN suppression, and active Direct streams are fenced.
//! When network changes cannot be observed on the current platform or host,
//! Direct route reuse is explicitly disabled.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::watch;

pub const DEFAULT_NETWORK_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// Deterministic fingerprint probe of the host's current network interfaces and
/// resolvers, or `None` when network state cannot be observed.
pub type NetworkSnapshotFn = Arc<dyn Fn() -> Option<[u8; 32]> + Send + Sync>;

/// Configures how a [`super::ComputerConnectionManager`] observes network
/// changes for LAN Direct fencing and cache reuse.
#[derive(Clone)]
pub struct NetworkObserver {
    snapshot: Option<NetworkSnapshotFn>,
    poll_interval: Duration,
    watch: Option<watch::Receiver<u64>>,
    watch_authoritative: bool,
}

impl std::fmt::Debug for NetworkObserver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetworkObserver")
            .field("has_snapshot", &self.snapshot.is_some())
            .field("poll_interval", &self.poll_interval)
            .field("has_watch", &self.watch.is_some())
            .field("watch_authoritative", &self.watch_authoritative)
            .finish()
    }
}

impl Default for NetworkObserver {
    fn default() -> Self {
        Self::os_default()
    }
}

impl NetworkObserver {
    /// Observe local OS network interfaces and resolver configuration where
    /// supported (Unix `getifaddrs` + `/etc/resolv.conf`). On unsupported
    /// platforms this degrades cleanly to unobservable, disabling Direct reuse.
    pub fn os_default() -> Self {
        Self {
            snapshot: Some(Arc::new(capture_os_network_snapshot)),
            poll_interval: DEFAULT_NETWORK_POLL_INTERVAL,
            watch: None,
            watch_authoritative: false,
        }
    }

    /// Explicitly mark network changes as unobservable so Direct route reuse
    /// is disabled.
    pub fn unobservable() -> Self {
        Self {
            snapshot: None,
            poll_interval: DEFAULT_NETWORK_POLL_INTERVAL,
            watch: None,
            watch_authoritative: false,
        }
    }

    /// Observe network changes from an authoritative host-driven network
    /// generation channel (for example an OS/Desktop network monitor or test).
    pub fn from_watch(receiver: watch::Receiver<u64>) -> Self {
        Self {
            snapshot: None,
            poll_interval: DEFAULT_NETWORK_POLL_INTERVAL,
            watch: Some(receiver),
            watch_authoritative: true,
        }
    }

    /// Observe network changes via a custom snapshot probe and poll interval.
    pub fn from_snapshot(snapshot: NetworkSnapshotFn, poll_interval: Duration) -> Self {
        Self {
            snapshot: Some(snapshot),
            poll_interval: poll_interval.max(Duration::from_millis(5)),
            watch: None,
            watch_authoritative: false,
        }
    }

    /// Attach an additional external network-change trigger channel without
    /// claiming that OS network changes are observable if the underlying
    /// snapshot probe is unavailable.
    pub fn with_external_trigger(mut self, receiver: watch::Receiver<u64>) -> Self {
        self.watch = Some(receiver);
        self
    }

    pub(super) fn into_runtime(self) -> NetworkObserverState {
        let mut initial_snapshot = None;
        let mut snapshot = self.snapshot;
        if let Some(probe) = snapshot.as_ref() {
            match probe() {
                Some(digest) => initial_snapshot = Some(digest),
                None => snapshot = None,
            }
        }
        let mut watch_alive = false;
        let mut last_watch = 0;
        let mut watch_rx = self.watch;
        if let Some(rx) = watch_rx.as_ref() {
            last_watch = *rx.borrow();
            // `has_changed()` returns `Err` only if the sender was already dropped.
            if rx.has_changed().is_err() {
                watch_rx = None;
            } else {
                watch_alive = true;
            }
        }
        let observable = initial_snapshot.is_some() || (self.watch_authoritative && watch_alive);
        NetworkObserverState {
            snapshot: Mutex::new(snapshot),
            last_snapshot: Mutex::new(initial_snapshot),
            poll_interval: self.poll_interval,
            watch_rx: Mutex::new(watch_rx),
            last_watch: AtomicU64::new(last_watch),
            watch_authoritative: self.watch_authoritative,
            observable: AtomicBool::new(observable),
        }
    }
}

pub(super) struct NetworkObserverState {
    snapshot: Mutex<Option<NetworkSnapshotFn>>,
    last_snapshot: Mutex<Option<[u8; 32]>>,
    poll_interval: Duration,
    watch_rx: Mutex<Option<watch::Receiver<u64>>>,
    last_watch: AtomicU64,
    watch_authoritative: bool,
    observable: AtomicBool,
}

impl NetworkObserverState {
    pub(super) fn is_observable(&self) -> bool {
        self.observable.load(Ordering::SeqCst)
    }

    pub(super) fn has_watcher_sources(&self) -> bool {
        self.has_snapshot_probe() || self.watch_rx.lock().expect("network watch").is_some()
    }

    pub(super) fn has_snapshot_probe(&self) -> bool {
        self.snapshot.lock().expect("network snapshot").is_some()
    }

    pub(super) fn poll_interval(&self) -> Option<Duration> {
        self.has_snapshot_probe().then_some(self.poll_interval)
    }

    pub(super) fn clone_watch(&self) -> Option<watch::Receiver<u64>> {
        self.watch_rx.lock().expect("network watch").clone()
    }

    /// Synchronously inspect both the external watch channel and the OS
    /// interface snapshot probe. Returns `true` when network state changed or
    /// observation was lost (requiring immediate Direct invalidation).
    pub(super) fn poll_changed(&self) -> bool {
        let mut changed = false;

        let watch_alive = {
            let mut guard = self.watch_rx.lock().expect("network watch");
            if let Some(rx) = guard.as_mut() {
                let status = rx.has_changed();
                let current = *rx.borrow_and_update();
                let previous = self.last_watch.swap(current, Ordering::SeqCst);
                if current != previous {
                    changed = true;
                }
                if status.is_err() {
                    *guard = None;
                    if self.watch_authoritative {
                        changed = true;
                    }
                    false
                } else {
                    true
                }
            } else {
                false
            }
        };

        let probe = self.snapshot.lock().expect("network snapshot").clone();
        let snapshot_alive = if let Some(probe) = probe {
            let next = probe();
            let mut last = self.last_snapshot.lock().expect("network snapshot digest");
            match next {
                Some(digest) => {
                    if *last != Some(digest) {
                        *last = Some(digest);
                        changed = true;
                    }
                    true
                }
                None => {
                    if last.take().is_some() {
                        changed = true;
                    }
                    *self.snapshot.lock().expect("network snapshot") = None;
                    false
                }
            }
        } else {
            false
        };

        self.observable.store(
            snapshot_alive || (self.watch_authoritative && watch_alive),
            Ordering::SeqCst,
        );
        changed
    }
}

/// Capture a deterministic SHA-256 fingerprint of current OS network interfaces
/// and resolver configuration, or `None` if unsupported or unreadable.
#[cfg(unix)]
pub fn capture_os_network_snapshot() -> Option<[u8; 32]> {
    use sha2::{Digest, Sha256};
    use std::ffi::CStr;

    struct IfAddrs(*mut libc::ifaddrs);
    impl Drop for IfAddrs {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated by `libc::getifaddrs` and is freed once here.
                unsafe { libc::freeifaddrs(self.0) };
            }
        }
    }

    let mut raw: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: `getifaddrs` initializes `raw` on success (return value 0).
    if unsafe { libc::getifaddrs(&mut raw) } != 0 {
        return None;
    }
    let guard = IfAddrs(raw);
    let mut entries: Vec<Vec<u8>> = Vec::new();
    let mut cursor = guard.0;
    while !cursor.is_null() {
        // SAFETY: `cursor` points to a valid node in the list returned by `getifaddrs`.
        let ifa = unsafe { &*cursor };
        let mut record = Vec::with_capacity(64);
        if !ifa.ifa_name.is_null() {
            // SAFETY: `ifa_name` is a NUL-terminated C string when non-null.
            record.extend_from_slice(unsafe { CStr::from_ptr(ifa.ifa_name) }.to_bytes());
        }
        record.push(0);
        let flags = (ifa.ifa_flags as i32)
            & (libc::IFF_UP | libc::IFF_RUNNING | libc::IFF_LOOPBACK | libc::IFF_POINTOPOINT);
        record.extend_from_slice(&flags.to_be_bytes());
        if !ifa.ifa_addr.is_null() {
            // SAFETY: `ifa_addr` points to a valid `sockaddr` header.
            let family = i32::from(unsafe { (*ifa.ifa_addr).sa_family });
            if family == libc::AF_INET {
                record.push(4);
                // SAFETY: `family == AF_INET` guarantees a `sockaddr_in` layout.
                let sin =
                    unsafe { std::ptr::read_unaligned(ifa.ifa_addr.cast::<libc::sockaddr_in>()) };
                record.extend_from_slice(&sin.sin_addr.s_addr.to_ne_bytes());
                if !ifa.ifa_netmask.is_null()
                    // SAFETY: `ifa_netmask` points to a valid `sockaddr` header when non-null.
                    && i32::from(unsafe { (*ifa.ifa_netmask).sa_family }) == libc::AF_INET
                {
                    // SAFETY: `AF_INET` netmask has `sockaddr_in` layout.
                    let mask = unsafe {
                        std::ptr::read_unaligned(ifa.ifa_netmask.cast::<libc::sockaddr_in>())
                    };
                    record.extend_from_slice(&mask.sin_addr.s_addr.to_ne_bytes());
                }
            } else if family == libc::AF_INET6 {
                record.push(6);
                // SAFETY: `family == AF_INET6` guarantees a `sockaddr_in6` layout.
                let sin6 =
                    unsafe { std::ptr::read_unaligned(ifa.ifa_addr.cast::<libc::sockaddr_in6>()) };
                record.extend_from_slice(&sin6.sin6_addr.s6_addr);
                record.extend_from_slice(&sin6.sin6_scope_id.to_be_bytes());
                if !ifa.ifa_netmask.is_null()
                    // SAFETY: `ifa_netmask` points to a valid `sockaddr` header when non-null.
                    && i32::from(unsafe { (*ifa.ifa_netmask).sa_family }) == libc::AF_INET6
                {
                    // SAFETY: `AF_INET6` netmask has `sockaddr_in6` layout.
                    let mask = unsafe {
                        std::ptr::read_unaligned(ifa.ifa_netmask.cast::<libc::sockaddr_in6>())
                    };
                    record.extend_from_slice(&mask.sin6_addr.s6_addr);
                }
            } else {
                record.push(0);
            }
        }
        entries.push(record);
        cursor = ifa.ifa_next;
    }
    entries.sort();
    entries.dedup();

    let mut hasher = Sha256::new();
    for entry in entries {
        hasher.update((entry.len() as u32).to_be_bytes());
        hasher.update(&entry);
    }
    if let Ok(resolv) = std::fs::read("/etc/resolv.conf") {
        let capped = &resolv[..resolv.len().min(64 * 1024)];
        hasher.update((capped.len() as u32).to_be_bytes());
        hasher.update(capped);
    } else {
        hasher.update(0u32.to_be_bytes());
    }
    Some(hasher.finalize().into())
}

#[cfg(not(unix))]
pub fn capture_os_network_snapshot() -> Option<[u8; 32]> {
    None
}
