//! Launch-only data shared by the local Gateway and its managed harnesses.
//! This handle never enters serialized configuration, history or provider cache keys.
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

#[derive(Clone, Default)]
pub struct HarnessGateway(Arc<OnceLock<Attachment>>);

pub type WorktreeHandler = fn(
    HarnessGateway,
    Vec<String>,
    String,
) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = talos_error::TalosResult<String>> + Send>,
>;

struct Attachment {
    worktree: OnceLock<WorktreeHandler>,
    home: String,
    origin: String,
    system_token: Option<String>,
}

impl HarnessGateway {
    pub const RESERVED: [&'static str; 6] = [
        Self::WORKTREE_STDIO,
        "TALOS_HOME",
        "TALOS_GATEWAY_URL",
        "TALOS_SYSTEM_TOKEN",
        "TALOS_SESSION_ID",
        "TALOS_TURN_ID",
    ];

    pub fn attach(&self, home: &std::path::Path, port: u16, token: Option<&str>) {
        self.0.get_or_init(|| Attachment {
            worktree: OnceLock::new(),
            home: home.to_string_lossy().into_owned(),
            origin: format!("https://127.0.0.1:{port}"),
            system_token: token.map(str::to_owned),
        });
    }

    pub const WORKTREE_STDIO: &'static str = "TALOS_WORKTREE_STDIO";

    pub fn install_worktree_handler(&self, handler: WorktreeHandler) {
        if let Some(host) = self.0.get() {
            host.worktree.get_or_init(|| handler);
        }
    }

    pub fn worktree_handler(&self) -> Option<WorktreeHandler> {
        self.0.get()?.worktree.get().copied()
    }

    pub fn available(&self) -> bool {
        self.0.get().is_some()
    }

    pub fn clear_overrides(env: &mut BTreeMap<String, String>) {
        env.retain(|key, _| {
            !Self::RESERVED
                .iter()
                .any(|name| key.eq_ignore_ascii_case(name))
        });
    }

    /// Called only at the final launch boundary, after ordinary environment filtering.
    pub fn apply(&self, env: &mut BTreeMap<String, String>) {
        Self::clear_overrides(env);
        if let Some(host) = self.0.get() {
            env.insert("TALOS_HOME".into(), host.home.clone());
            env.insert("TALOS_GATEWAY_URL".into(), host.origin.clone());
            if let Some(token) = &host.system_token {
                env.insert("TALOS_SYSTEM_TOKEN".into(), token.clone());
            }
        }
    }
}
