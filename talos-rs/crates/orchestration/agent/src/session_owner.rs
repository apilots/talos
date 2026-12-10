//! Per-session exclusive ownership for the worker that writes the session.
//!
//! The OS file lock is the source of truth. File contents exist only so a
//! refused caller can say who holds the session. The kernel releases the lock
//! when this process dies.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use talos_error::{ErrorCode, ErrorLocalization, SessionOwnerKind, TalosError, TalosResult};
use talos_fs::{std_fs, FileLock, FileSystem};

/// Which Sessions this runtime may drive during background automation scans.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionScanScope {
    All,
    Selected,
    Disabled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LockNote {
    owner_kind: String,
    pid: u64,
    host: String,
    since: String,
}

struct HeldSession {
    _lock: FileLock,
    leases: usize,
    turns: HashSet<String>,
}

#[derive(Default)]
struct State {
    held: HashMap<String, HeldSession>,
    selected_session: Option<String>,
}

impl State {
    fn release_idle(&mut self, session_id: &str) {
        if self
            .held
            .get(session_id)
            .is_some_and(|held| held.leases == 0 && held.turns.is_empty())
        {
            self.held.remove(session_id);
        }
    }
}

struct Inner {
    root: PathBuf,
    kind: SessionOwnerKind,
    scan_scope: SessionScanScope,
    state: Mutex<State>,
}

/// Process-local table of session file locks. Clone shares the same table.
#[derive(Clone)]
pub struct SessionOwner {
    inner: Arc<Inner>,
}

/// Keeps a session locked for one operation, including admission and settlement.
/// Dropping a lease cannot release another operation's lease or turn.
pub struct SessionLease {
    owner: SessionOwner,
    session_id: String,
}

impl SessionOwner {
    pub fn new(
        root: impl Into<PathBuf>,
        kind: SessionOwnerKind,
        scan_scope: SessionScanScope,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                root: root.into(),
                kind,
                scan_scope,
                state: Mutex::default(),
            }),
        }
    }

    pub fn root(&self) -> &Path {
        &self.inner.root
    }

    /// Foreground selection scopes scans without reserving the Session.
    pub fn select_for_scan(&self, session_id: &str) {
        if self.inner.scan_scope == SessionScanScope::Selected {
            self.inner
                .state
                .lock()
                .expect("session owner lock")
                .selected_session = Some(session_id.to_owned());
        }
    }

    pub fn pin(&self, session_id: &str) -> TalosResult<SessionLease> {
        let mut state = self.inner.state.lock().expect("session owner lock");
        self.acquire(&mut state, session_id)?.leases += 1;
        Ok(self.lease(session_id))
    }

    pub fn background_scan_enabled(&self) -> bool {
        self.inner.scan_scope != SessionScanScope::Disabled
    }

    /// Skip a Session outside the configured scope or in use by a peer.
    pub fn try_for_scan(&self, session_id: &str) -> TalosResult<Option<SessionLease>> {
        let mut state = self.inner.state.lock().expect("session owner lock");
        match self.inner.scan_scope {
            SessionScanScope::Disabled => return Ok(None),
            SessionScanScope::Selected if state.selected_session.as_deref() != Some(session_id) => {
                return Ok(None)
            }
            SessionScanScope::Selected | SessionScanScope::All => {}
        }
        match self.acquire(&mut state, session_id) {
            Ok(held) => {
                held.leases += 1;
                Ok(Some(self.lease(session_id)))
            }
            Err(error) if error.is_code(ErrorCode::SessionHeld) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Snapshot the exact Turns whose settlement is still this runtime's responsibility.
    pub fn retained_turns(&self) -> Vec<talos_types::AgentTurnRef> {
        let state = self.inner.state.lock().expect("session owner lock");
        state
            .held
            .iter()
            .flat_map(|(session, held)| {
                held.turns
                    .iter()
                    .map(move |turn| talos_types::AgentTurnRef::new(session, turn))
            })
            .collect()
    }

    pub(crate) fn holds_turn(&self, identity: &talos_types::AgentTurnRef) -> bool {
        self.inner
            .state
            .lock()
            .expect("session owner lock")
            .held
            .get(&identity.session_id)
            .is_some_and(|held| held.turns.contains(&identity.turn_id))
    }

    pub(crate) fn release_turn(&self, identity: &talos_types::AgentTurnRef) {
        let mut state = self.inner.state.lock().expect("session owner lock");
        if let Some(held) = state.held.get_mut(&identity.session_id) {
            held.turns.remove(&identity.turn_id);
            state.release_idle(&identity.session_id);
        }
    }

    fn lease(&self, session_id: &str) -> SessionLease {
        SessionLease {
            owner: self.clone(),
            session_id: session_id.to_owned(),
        }
    }

    fn acquire<'a>(
        &self,
        state: &'a mut State,
        session_id: &str,
    ) -> TalosResult<&'a mut HeldSession> {
        if session_id.is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Session identity is invalid",
            ));
        }
        use std::collections::hash_map::Entry;
        match state.held.entry(session_id.to_owned()) {
            Entry::Occupied(entry) => Ok(entry.into_mut()),
            Entry::Vacant(entry) => {
                let path = self
                    .inner
                    .root
                    .join(format!("{:x}.lock", Sha256::digest(session_id.as_bytes())));
                let Some(lock) = std_fs().try_file_lock(&path)? else {
                    return Err(session_held(session_id, &path));
                };
                let note = LockNote {
                    owner_kind: self.inner.kind.as_str().to_owned(),
                    pid: u64::from(std::process::id()),
                    host: current_host(),
                    since: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
                };
                if let Ok(bytes) = serde_json::to_vec(&note) {
                    let _ = lock.overwrite(&bytes);
                }
                Ok(entry.insert(HeldSession {
                    _lock: lock,
                    leases: 0,
                    turns: HashSet::new(),
                }))
            }
        }
    }
}

impl SessionLease {
    /// An in-process operation may still be settling a committed terminal event.
    /// A scan can reconcile that work once it is the only operation holding a lease.
    pub fn can_reconcile(&self) -> bool {
        self.owner
            .inner
            .state
            .lock()
            .expect("session owner lock")
            .held[&self.session_id]
            .leases
            == 1
    }

    pub(crate) fn retain_turn(&self, turn_id: &str) {
        let mut state = self.owner.inner.state.lock().expect("session owner lock");
        state
            .held
            .get_mut(&self.session_id)
            .expect("held session lease")
            .turns
            .insert(turn_id.to_owned());
    }
}

impl Drop for SessionLease {
    fn drop(&mut self) {
        let mut state = self.owner.inner.state.lock().expect("session owner lock");
        let held = state
            .held
            .get_mut(&self.session_id)
            .expect("held session lease");
        held.leases -= 1;
        state.release_idle(&self.session_id);
    }
}

fn session_held(session_id: &str, path: &Path) -> TalosError {
    let note = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<LockNote>(&bytes).ok());
    let (owner_kind, pid, host, since) = note
        .map(|note| {
            (
                parse_kind(&note.owner_kind),
                note.pid,
                note.host,
                note.since,
            )
        })
        .unwrap_or((SessionOwnerKind::Unknown, 0, String::new(), String::new()));
    TalosError::localized(ErrorLocalization::SessionHeld {
        session_id: session_id.to_owned(),
        owner_kind,
        pid,
        host,
        since,
    })
}

fn parse_kind(value: &str) -> SessionOwnerKind {
    match value {
        "tui" => SessionOwnerKind::Tui,
        "exec" => SessionOwnerKind::Exec,
        "cli" => SessionOwnerKind::Cli,
        "server" => SessionOwnerKind::Server,
        "desktop" => SessionOwnerKind::Desktop,
        _ => SessionOwnerKind::Unknown,
    }
}

fn current_host() -> String {
    let mut buffer = [0u8; 256];
    let rc = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };
    if rc != 0 {
        return "localhost".to_owned();
    }
    let end = buffer
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(buffer.len());
    let host = String::from_utf8_lossy(&buffer[..end]).trim().to_owned();
    if host.is_empty() {
        "localhost".to_owned()
    } else {
        host
    }
}

#[cfg(test)]
#[path = "session_owner_tests.rs"]
mod tests;
