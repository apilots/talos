//! Launch-only data shared by the local Gateway and its managed harnesses.
//! This handle never enters serialized configuration, history or provider cache keys.
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

#[derive(Clone, Default)]
pub struct HarnessGateway(Arc<OnceLock<Attachment>>);

struct Attachment {
    home: String,
    origin: String,
    system_token: Option<String>,
}

impl HarnessGateway {
    pub const RESERVED: [&'static str; 5] = [
        "TALOS_HOME",
        "TALOS_GATEWAY_URL",
        "TALOS_SYSTEM_TOKEN",
        "TALOS_SESSION_ID",
        "TALOS_TURN_ID",
    ];

    pub fn attach(&self, home: &std::path::Path, port: u16, token: Option<&str>) {
        self.0.get_or_init(|| Attachment {
            home: home.to_string_lossy().into_owned(),
            origin: format!("https://127.0.0.1:{port}"),
            system_token: token.map(str::to_owned),
        });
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
