//! Durable ACP binding format shared by the provider and indexed Session resolution.
use crate::{AgentFuture, AgentResult, AgentSessionContext};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use talos_error::{ErrorCode, TalosError};
use talos_types::AgentProviderKind;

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

/// Only revisions of context delivered to the native conversation, never document bodies.
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContextRevision {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory: Option<String>,
}

impl ContextRevision {
    pub fn is_empty(&self) -> bool {
        self.instructions.is_none() && self.memory.is_none()
    }
}

/// Persisted execution policy for a native ACP binding.
/// Standard and Work bindings omit this field (`None`) to preserve compatibility.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SessionPolicy {
    Primary {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<String>,
        isolated_process: bool,
    },
}

/// Explicit management operations on a settled native session.
pub enum NativePlacement {
    Check { turn: String, target: PathBuf },
    Transfer { turn: String, target: PathBuf },
    Detach,
}

/// A verified change committed together with the Git checkout, never by a provider callback.
pub struct NativeMove {
    pub key: AcpBindingKey,
    pub expected: String,
    pub candidate: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ForkSegment {
    pub session_id: String,
    pub cwd: PathBuf,
    pub turn_ends: BTreeMap<String, String>,
}

/// Native identity, permission baseline and exact fork coordinates. Message content stays in the Agent.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    #[serde(default, skip_serializing_if = "ContextRevision::is_empty")]
    pub context: ContextRevision,
    pub cwd: PathBuf,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    policy: Option<SessionPolicy>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub turn_ends: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub segments: Vec<ForkSegment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moving_to: Option<PathBuf>,
    #[serde(default)]
    pub fresh: bool,
    #[serde(default)]
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<(String, String)>,
}

impl Binding {
    pub fn new(cwd: PathBuf, session_id: String) -> Self {
        Self {
            context: ContextRevision::default(),
            cwd,
            session_id,
            restore_mode: None,
            policy: None,
            turn_ends: BTreeMap::new(),
            segments: vec![],
            fresh: false,
            revision: 0,
            moving_to: None,
            forked_from: None,
        }
    }

    pub fn with_policy(mut self, policy: Option<SessionPolicy>) -> Self {
        self.policy = policy;
        self
    }

    pub fn primary_mode(&self) -> Option<&str> {
        match &self.policy {
            Some(SessionPolicy::Primary { mode, .. }) => mode.as_deref(),
            None => None,
        }
    }

    /// Guard native resume so a missing or incompatible policy can never
    /// authorize a Primary resume, and a non-Primary Session cannot resume a
    /// Primary binding.
    pub fn require_policy(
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

    pub fn decode(contents: &str) -> AgentResult<Self> {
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

    pub fn encode(&self) -> AgentResult<String> {
        serde_json::to_string(self).map_err(|error| {
            TalosError::internal_with_source("Encode ACP Agent session binding", error)
        })
    }

    pub async fn load(
        store: &dyn AcpBindingStore,
        key: &AcpBindingKey,
    ) -> AgentResult<Option<Self>> {
        store
            .load(key)
            .await?
            .map(|contents| Self::decode(&contents))
            .transpose()
    }

    pub async fn save(&self, store: &dyn AcpBindingStore, key: &AcpBindingKey) -> AgentResult<()> {
        store.save(key, self.encode()?).await
    }

    pub async fn create(
        &self,
        store: &dyn AcpBindingStore,
        key: &AcpBindingKey,
    ) -> AgentResult<()> {
        store.create(key, self.encode()?).await
    }

    pub async fn delete(store: &dyn AcpBindingStore, key: &AcpBindingKey) -> AgentResult<()> {
        store.delete(key).await
    }

    pub fn archive(&mut self) {
        self.segments.push(ForkSegment {
            session_id: self.session_id.clone(),
            cwd: self.cwd.clone(),
            turn_ends: std::mem::take(&mut self.turn_ends),
        });
    }

    pub fn matches_attachment(&self, other: &Self) -> bool {
        !self.fresh
            && self.moving_to.is_none()
            && self.revision == other.revision
            && self.session_id == other.session_id
            && self.cwd == other.cwd
    }

    pub fn require_cwd(&self, cwd: &Path) -> AgentResult<()> {
        if self.moving_to.is_some() || self.cwd != cwd {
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
