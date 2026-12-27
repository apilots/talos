use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use talos_agent::{AgentFuture, AgentResult, AgentSessionContext};
use talos_error::{ErrorCode, TalosError};
use talos_types::AgentProviderKind;

use crate::prompt::ContextRevision;

/// Semantic lookup key for one durable native ACP Session binding.
///
/// Strictly isolates recovery records by Provider, Workspace, owner (`user_id`),
/// bound Agent (when present), and Session ID.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AcpBindingKey {
    pub provider_id: String,
    pub provider_kind: AgentProviderKind,
    pub workspace_id: String,
    pub user_id: String,
    pub bound_agent_id: Option<String>,
    pub session_id: String,
}

impl AcpBindingKey {
    pub fn from_context(provider_id: &str, context: &AgentSessionContext) -> Self {
        Self {
            provider_id: provider_id.to_owned(),
            provider_kind: context.provider_kind,
            workspace_id: context.workspace.workspace_id.clone(),
            user_id: context.workspace.user_id.clone(),
            bound_agent_id: context.bound_agent_id.clone(),
            session_id: context.session_id.clone(),
        }
    }
}

/// Narrow persistence interface consumed by ACP for durable native Session recovery.
/// Service owns the durable implementation, retention, and cleanup.
pub trait AcpBindingStore: Send + Sync {
    fn load<'a>(&'a self, key: &'a AcpBindingKey) -> AgentFuture<'a, AgentResult<Option<String>>>;

    fn save<'a>(
        &'a self,
        key: &'a AcpBindingKey,
        payload_json: String,
    ) -> AgentFuture<'a, AgentResult<()>>;

    fn create<'a>(
        &'a self,
        key: &'a AcpBindingKey,
        payload_json: String,
    ) -> AgentFuture<'a, AgentResult<()>>;

    fn delete<'a>(&'a self, key: &'a AcpBindingKey) -> AgentFuture<'a, AgentResult<()>>;
}

/// In-memory [`AcpBindingStore`] implementation for isolated ACP tests and fixtures.
#[derive(Clone, Default)]
pub struct InMemoryAcpBindingStore {
    entries: Arc<Mutex<HashMap<AcpBindingKey, String>>>,
}

impl InMemoryAcpBindingStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.lock().expect("in-memory binding lock").len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn insert_raw(&self, key: AcpBindingKey, payload_json: String) {
        self.entries
            .lock()
            .expect("in-memory binding lock")
            .insert(key, payload_json);
    }

    pub fn contains_session(&self, session_id: &str) -> bool {
        self.entries
            .lock()
            .expect("in-memory binding lock")
            .keys()
            .any(|key| key.session_id == session_id)
    }
}

impl AcpBindingStore for InMemoryAcpBindingStore {
    fn load<'a>(&'a self, key: &'a AcpBindingKey) -> AgentFuture<'a, AgentResult<Option<String>>> {
        let result = Ok(self
            .entries
            .lock()
            .expect("in-memory binding lock")
            .get(key)
            .cloned());
        Box::pin(std::future::ready(result))
    }

    fn save<'a>(
        &'a self,
        key: &'a AcpBindingKey,
        payload_json: String,
    ) -> AgentFuture<'a, AgentResult<()>> {
        self.entries
            .lock()
            .expect("in-memory binding lock")
            .insert(key.clone(), payload_json);
        Box::pin(std::future::ready(Ok(())))
    }

    fn create<'a>(
        &'a self,
        key: &'a AcpBindingKey,
        payload_json: String,
    ) -> AgentFuture<'a, AgentResult<()>> {
        let mut entries = self.entries.lock().expect("in-memory binding lock");
        let result = if entries.contains_key(key) {
            Err(TalosError::new(
                ErrorCode::Conflict,
                "Target Session already has an ACP binding",
            ))
        } else {
            entries.insert(key.clone(), payload_json);
            Ok(())
        };
        Box::pin(std::future::ready(result))
    }

    fn delete<'a>(&'a self, key: &'a AcpBindingKey) -> AgentFuture<'a, AgentResult<()>> {
        self.entries
            .lock()
            .expect("in-memory binding lock")
            .remove(key);
        Box::pin(std::future::ready(Ok(())))
    }
}

/// Persisted execution policy for a native ACP binding.
/// Standard and Work bindings omit this field (`None`) to preserve compatibility.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum SessionPolicy {
    Primary {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<String>,
        isolated_process: bool,
    },
}

/// Native identity, permission baseline and exact fork coordinates. Message content stays in the Agent.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    #[serde(default, skip_serializing_if = "ContextRevision::is_empty")]
    pub(crate) context: ContextRevision,
    pub(crate) cwd: PathBuf,
    pub(crate) session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) restore_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) policy: Option<SessionPolicy>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) turn_ends: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) forked_from: Option<(String, String)>,
}

impl Binding {
    pub(crate) fn new(cwd: PathBuf, session_id: String) -> Self {
        Self {
            context: ContextRevision::default(),
            cwd,
            session_id,
            restore_mode: None,
            policy: None,
            turn_ends: BTreeMap::new(),
            forked_from: None,
        }
    }

    pub(crate) fn with_policy(mut self, policy: Option<SessionPolicy>) -> Self {
        self.policy = policy;
        self
    }

    pub(crate) fn primary_mode(&self) -> Option<&str> {
        match &self.policy {
            Some(SessionPolicy::Primary { mode, .. }) => mode.as_deref(),
            None => None,
        }
    }

    /// Guard native resume so a missing or incompatible policy can never
    /// authorize a Primary resume, and a non-Primary Session cannot resume a
    /// Primary binding.
    pub(crate) fn require_policy(
        &self,
        is_primary: bool,
        isolated_process: bool,
        preferred_modes: &[&str],
    ) -> AgentResult<Option<String>> {
        if !is_primary {
            if self.policy.is_some() {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Cannot resume a non-Primary ACP Session from a Primary binding",
                ));
            }
            return Ok(None);
        }
        let Some(SessionPolicy::Primary {
            mode,
            isolated_process: saved_isolated,
        }) = &self.policy
        else {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Cannot resume Primary ACP Session without a matching Primary policy",
            ));
        };
        if *saved_isolated != isolated_process {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Primary ACP Session binding has an incompatible process isolation policy",
            ));
        }
        if let Some(saved_mode) = mode.as_deref() {
            if !preferred_modes.contains(&saved_mode) {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Primary ACP Session binding has an incompatible restrictive mode policy",
                ));
            }
        }
        Ok(mode.clone())
    }

    pub(crate) fn decode(contents: &str) -> AgentResult<Self> {
        let binding: Self = serde_json::from_str(contents).map_err(|error| {
            TalosError::internal_with_source("Invalid ACP Agent session binding", error)
        })?;
        if binding.session_id.trim().is_empty() || !binding.cwd.is_absolute() {
            return Err(TalosError::internal(
                "Invalid ACP Agent session binding: missing native session ID or absolute cwd",
            ));
        }
        Ok(binding)
    }

    pub(crate) fn encode(&self) -> AgentResult<String> {
        serde_json::to_string(self).map_err(|error| {
            TalosError::internal_with_source("Encode ACP Agent session binding", error)
        })
    }

    pub(crate) async fn load(
        store: &dyn AcpBindingStore,
        key: &AcpBindingKey,
    ) -> AgentResult<Option<Self>> {
        store
            .load(key)
            .await?
            .map(|contents| Self::decode(&contents))
            .transpose()
    }

    pub(crate) async fn save(
        &self,
        store: &dyn AcpBindingStore,
        key: &AcpBindingKey,
    ) -> AgentResult<()> {
        store.save(key, self.encode()?).await
    }

    pub(crate) async fn create(
        &self,
        store: &dyn AcpBindingStore,
        key: &AcpBindingKey,
    ) -> AgentResult<()> {
        store.create(key, self.encode()?).await
    }

    pub(crate) async fn delete(
        store: &dyn AcpBindingStore,
        key: &AcpBindingKey,
    ) -> AgentResult<()> {
        store.delete(key).await
    }

    pub(crate) fn require_cwd(&self, cwd: &Path) -> AgentResult<()> {
        if self.cwd != cwd {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "ACP Agent session is bound to its original working directory",
            ));
        }
        Ok(())
    }
}

/// Use the same storage namespace for provider startup and offline checks.
pub fn provider_id(kind: AgentProviderKind) -> Option<&'static str> {
    use AgentProviderKind::*;
    match kind {
        Kernel => None,
        Codex => Some("codex"),
        Antigravity => Some("antigravity"),
        Pi => Some("pi"),
        Claude => Some("claude"),
    }
}

/// An existing native session cannot resume in a different directory.
pub async fn check_working_directory_change(
    store: &dyn AcpBindingStore,
    context: &AgentSessionContext,
    target: Option<&Path>,
) -> AgentResult<()> {
    let Some(provider) = provider_id(context.provider_kind) else {
        return Ok(());
    };
    let key = AcpBindingKey::from_context(provider, context);
    if let Some(binding) = Binding::load(store, &key).await? {
        if target != Some(binding.cwd.as_path()) {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "This external Agent requires its original worktree. Restore it or start a new Session.",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn session_ctx(
        provider_kind: AgentProviderKind,
        bound_agent_id: Option<&str>,
        session_id: &str,
        workspace_id: &str,
        user_id: &str,
    ) -> AgentSessionContext {
        AgentSessionContext::from_saved_ids(
            talos_types::SessionKind::Standard,
            provider_kind,
            bound_agent_id.map(str::to_owned),
            session_id.into(),
            workspace_id.into(),
            user_id.into(),
        )
    }

    #[tokio::test]
    async fn native_session_rejects_worktree_relocation_only_after_binding() {
        let dir = tempfile::tempdir().unwrap();
        let store = InMemoryAcpBindingStore::new();
        let context = session_ctx(
            AgentProviderKind::Codex,
            Some("agent"),
            "session",
            "workspace",
            "user",
        );
        let key = AcpBindingKey::from_context("codex", &context);
        let original = dir.path().join("original");
        check_working_directory_change(&store, &context, None)
            .await
            .unwrap();
        Binding::new(original.clone(), "native".into())
            .save(&store, &key)
            .await
            .unwrap();
        check_working_directory_change(&store, &context, Some(&original))
            .await
            .unwrap();
        assert!(check_working_directory_change(&store, &context, None)
            .await
            .unwrap_err()
            .is_code(ErrorCode::Conflict));
        assert!(check_working_directory_change(
            &store,
            &context,
            Some(&dir.path().join("different"))
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    }

    #[tokio::test]
    async fn bindings_are_isolated_by_provider_owner_workspace_agent_and_session() {
        let store = InMemoryAcpBindingStore::new();
        let base = session_ctx(
            AgentProviderKind::Codex,
            Some("agent-a"),
            "session-1",
            "ws-1",
            "alice",
        );
        let base_key = AcpBindingKey::from_context("codex", &base);
        Binding::new(PathBuf::from("/work/base"), "native-base".into())
            .save(&store, &base_key)
            .await
            .unwrap();

        let variants = [
            AcpBindingKey::from_context(
                "claude",
                &session_ctx(
                    AgentProviderKind::Claude,
                    Some("agent-a"),
                    "session-1",
                    "ws-1",
                    "alice",
                ),
            ),
            AcpBindingKey::from_context(
                "codex",
                &session_ctx(
                    AgentProviderKind::Codex,
                    Some("agent-a"),
                    "session-1",
                    "ws-1",
                    "bob",
                ),
            ),
            AcpBindingKey::from_context(
                "codex",
                &session_ctx(
                    AgentProviderKind::Codex,
                    Some("agent-a"),
                    "session-1",
                    "ws-2",
                    "alice",
                ),
            ),
            AcpBindingKey::from_context(
                "codex",
                &session_ctx(
                    AgentProviderKind::Codex,
                    Some("agent-b"),
                    "session-1",
                    "ws-1",
                    "alice",
                ),
            ),
            AcpBindingKey::from_context(
                "codex",
                &session_ctx(AgentProviderKind::Codex, None, "session-1", "ws-1", "alice"),
            ),
            AcpBindingKey::from_context(
                "codex",
                &session_ctx(
                    AgentProviderKind::Codex,
                    Some("agent-a"),
                    "session-2",
                    "ws-1",
                    "alice",
                ),
            ),
        ];
        for variant in variants {
            assert!(
                Binding::load(&store, &variant).await.unwrap().is_none(),
                "variant {variant:?} must not read base binding"
            );
        }
        assert_eq!(
            Binding::load(&store, &base_key)
                .await
                .unwrap()
                .unwrap()
                .session_id,
            "native-base"
        );
    }

    #[tokio::test]
    async fn primary_policy_binding_guards_resume_and_preserves_standard() {
        let store = InMemoryAcpBindingStore::new();
        let ctx = session_ctx(AgentProviderKind::Codex, None, "s-pol", "ws-1", "alice");
        let key = AcpBindingKey::from_context("codex", &ctx);

        // Legacy/Standard binding (no policy field) remains valid for Standard/Work
        // but cannot authorize a Primary resume.
        let standard = Binding::new(PathBuf::from("/work/s"), "native-std".into());
        let encoded = standard.encode().unwrap();
        assert!(!encoded.contains("policy"));
        standard.save(&store, &key).await.unwrap();
        let loaded = Binding::load(&store, &key).await.unwrap().unwrap();
        assert!(loaded.require_policy(false, false, &["read-only"]).is_ok());
        assert!(loaded
            .require_policy(true, false, &["read-only"])
            .unwrap_err()
            .is_code(ErrorCode::Conflict));

        // Primary binding persists its applied policy and guards against mismatches.
        let primary = Binding::new(PathBuf::from("/work/s"), "native-pri".into()).with_policy(
            Some(SessionPolicy::Primary {
                mode: Some("read-only".into()),
                isolated_process: false,
            }),
        );
        primary.save(&store, &key).await.unwrap();
        let loaded = Binding::load(&store, &key).await.unwrap().unwrap();
        assert_eq!(
            loaded
                .require_policy(true, false, &["read-only", "workspace-write"])
                .unwrap()
                .as_deref(),
            Some("read-only")
        );
        // Process isolation mismatch rejected.
        assert!(loaded
            .require_policy(true, true, &["read-only", "workspace-write"])
            .unwrap_err()
            .is_code(ErrorCode::Conflict));
        // Incompatible restrictive mode rejected.
        assert!(loaded
            .require_policy(true, false, &["plan", "default"])
            .unwrap_err()
            .is_code(ErrorCode::Conflict));
        // Non-Primary session cannot resume a Primary binding.
        assert!(loaded
            .require_policy(false, false, &["read-only"])
            .unwrap_err()
            .is_code(ErrorCode::Conflict));
    }

    #[tokio::test]
    async fn corrupt_and_incomplete_bindings_fail_closed() {
        let store = InMemoryAcpBindingStore::new();
        let ctx = session_ctx(AgentProviderKind::Codex, None, "s1", "ws-1", "alice");
        let key = AcpBindingKey::from_context("codex", &ctx);

        for invalid in [
            "{not-json".to_owned(),
            r#"{"cwd":"/work","session_id":"native","unknown":1}"#.to_owned(),
            r#"{"cwd":"/work","session_id":"   "}"#.to_owned(),
            r#"{"cwd":"relative/path","session_id":"native"}"#.to_owned(),
        ] {
            store.insert_raw(key.clone(), invalid);
            let err = Binding::load(&store, &key)
                .await
                .err()
                .expect("fail closed");
            assert!(err.is_code(ErrorCode::InternalError), "got {err:?}");
        }
    }

    #[tokio::test]
    async fn create_is_atomic_and_snapshot_eviction_preserves_bindings() {
        struct FailOnSaveStore {
            inner: InMemoryAcpBindingStore,
            fail_save: AtomicBool,
        }
        impl AcpBindingStore for FailOnSaveStore {
            fn load<'a>(
                &'a self,
                key: &'a AcpBindingKey,
            ) -> AgentFuture<'a, AgentResult<Option<String>>> {
                self.inner.load(key)
            }
            fn save<'a>(
                &'a self,
                key: &'a AcpBindingKey,
                payload_json: String,
            ) -> AgentFuture<'a, AgentResult<()>> {
                if self.fail_save.load(Ordering::SeqCst) {
                    return Box::pin(std::future::ready(Err(TalosError::internal(
                        "injected write failure",
                    ))));
                }
                self.inner.save(key, payload_json)
            }
            fn create<'a>(
                &'a self,
                key: &'a AcpBindingKey,
                payload_json: String,
            ) -> AgentFuture<'a, AgentResult<()>> {
                if self.fail_save.load(Ordering::SeqCst) {
                    return Box::pin(std::future::ready(Err(TalosError::internal(
                        "injected write failure",
                    ))));
                }
                self.inner.create(key, payload_json)
            }
            fn delete<'a>(&'a self, key: &'a AcpBindingKey) -> AgentFuture<'a, AgentResult<()>> {
                self.inner.delete(key)
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let store = FailOnSaveStore {
            inner: InMemoryAcpBindingStore::new(),
            fail_save: AtomicBool::new(true),
        };
        let ctx = session_ctx(AgentProviderKind::Codex, None, "s1", "ws-1", "alice");
        let key = AcpBindingKey::from_context("codex", &ctx);
        let original = Binding::new(PathBuf::from("/work/s1"), "native-1".into());
        assert!(original.create(&store, &key).await.is_err());
        assert!(Binding::load(&store, &key).await.unwrap().is_none());

        store.fail_save.store(false, Ordering::SeqCst);
        original.create(&store, &key).await.unwrap();
        // Duplicate create fails with Conflict without overwriting.
        let dup = Binding::new(PathBuf::from("/work/s1"), "native-2".into());
        assert!(dup
            .create(&store, &key)
            .await
            .unwrap_err()
            .is_code(ErrorCode::Conflict));
        assert_eq!(
            Binding::load(&store, &key)
                .await
                .unwrap()
                .unwrap()
                .session_id,
            "native-1"
        );

        // Writing & deleting rebuildable catalog snapshots leaves durable binding intact.
        let scope = [9u8; 32];
        let catalog = talos_types::ModelListResponse {
            permission_modes: Vec::new(),
            default_permission_mode: None,
            agent_capabilities: None,
            agent_input: Vec::new(),
            models: Vec::new(),
            default_model_selection: talos_types::ModelSelection {
                model_ref: talos_types::ModelRef {
                    provider: "codex".into(),
                    id: "m".into(),
                },
                reasoning_effort: None,
                agent_options: None,
            },
            agent_options: Vec::new(),
            accounts: Vec::new(),
            refreshed_at: Some(1234),
        };
        crate::snapshot::save(dir.path(), "codex", scope, &catalog);
        assert!(crate::snapshot::load(dir.path(), "codex", scope).is_some());
        std::fs::remove_dir_all(dir.path().join("acp")).unwrap();
        assert!(crate::snapshot::load(dir.path(), "codex", scope).is_none());
        assert_eq!(
            Binding::load(&store, &key)
                .await
                .unwrap()
                .unwrap()
                .session_id,
            "native-1"
        );
    }
}
