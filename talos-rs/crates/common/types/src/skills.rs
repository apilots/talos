use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::PathBuf;
use ts_rs::TS;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, PartialOrd, Ord, JsonSchema, TS,
)]
#[serde(rename_all = "snake_case")]
pub enum SkillScope {
    Project,
    Plugin,
    External,
    System,
}

pub use agent_pb::SkillMetadata;

pub trait SkillScopeExt {
    fn priority(self) -> u8;
    fn source_hint(self) -> &'static str;
}

impl SkillScopeExt for SkillScope {
    fn priority(self) -> u8 {
        SkillScope::priority(self)
    }

    fn source_hint(self) -> &'static str {
        SkillScope::source_hint(self)
    }
}

pub trait SkillMetadataExt {
    fn is_empty(&self) -> bool;
}

impl SkillMetadataExt for SkillMetadata {
    fn is_empty(&self) -> bool {
        self.display_name.is_none()
            && self.icon.is_none()
            && self.author.is_none()
            && self.version.is_none()
            && self.argument_hint.is_none()
    }
}

impl SkillScope {
    pub fn priority(self) -> u8 {
        match self {
            Self::Project => 0,
            Self::Plugin => 1,
            Self::External => 2,
            Self::System => 3,
        }
    }

    pub fn source_hint(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Plugin => "plugin",
            Self::External => "external",
            Self::System => "system",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
pub struct SkillRoot {
    pub path: PathBuf,
    pub scope: SkillScope,
    #[serde(default)]
    pub source_plugin: Option<String>,
    #[serde(default)]
    pub source_install: Option<String>,
    #[serde(default)]
    pub read_only: bool,
}

impl SkillRoot {
    pub fn configured(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            scope: SkillScope::External,
            source_plugin: None,
            source_install: None,
            read_only: true,
        }
    }

    pub fn project(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            scope: SkillScope::Project,
            source_plugin: None,
            source_install: None,
            read_only: true,
        }
    }

    pub fn plugin(
        path: impl Into<PathBuf>,
        plugin_id: impl Into<String>,
        install_id: impl Into<String>,
    ) -> Self {
        Self {
            path: path.into(),
            scope: SkillScope::Plugin,
            source_plugin: Some(plugin_id.into()),
            source_install: Some(install_id.into()),
            read_only: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
pub struct SkillRoots {
    pub roots: Vec<SkillRoot>,
    pub state_path: PathBuf,
    pub max_skill_md_bytes: usize,
    pub max_available_summary_bytes: usize,
}

impl SkillRoots {
    pub fn from_home(home: impl Into<PathBuf>) -> Self {
        let home = home.into();
        Self {
            roots: vec![SkillRoot::configured(home.join(".agents").join("skills"))],
            state_path: home
                .join(".talos")
                .join("plugins")
                .join("skills")
                .join("skills-state.json"),
            max_skill_md_bytes: 64 * 1024,
            max_available_summary_bytes: 8 * 1024,
        }
    }

    pub fn from_env_home() -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        Self::from_home(home)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
pub struct SkillSource {
    pub root: PathBuf,
    pub scope: SkillScope,
    #[serde(default)]
    pub source_plugin: Option<String>,
    #[serde(default)]
    pub source_install: Option<String>,
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
pub struct SkillSummary {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub short_description: Option<String>,
    pub root: PathBuf,
    pub path: PathBuf,
    pub scope: SkillScope,
    #[serde(default)]
    pub source_plugin: Option<String>,
    #[serde(default)]
    pub source_install: Option<String>,
    pub enabled: bool,
    pub read_only: bool,
    #[serde(default)]
    pub metadata: Option<SkillMetadata>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
pub struct SkillSuggestion {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub short_description: Option<String>,
    pub root: PathBuf,
    pub path: PathBuf,
    pub scope: SkillScope,
    #[serde(default)]
    pub source_plugin: Option<String>,
    #[serde(default)]
    pub source_install: Option<String>,
    #[serde(default)]
    pub metadata: Option<SkillMetadata>,
}

impl From<&SkillSummary> for SkillSuggestion {
    fn from(skill: &SkillSummary) -> Self {
        Self {
            name: skill.name.clone(),
            description: skill.description.clone(),
            short_description: skill.short_description.clone(),
            root: skill.root.clone(),
            path: skill.path.clone(),
            scope: skill.scope,
            source_plugin: skill.source_plugin.clone(),
            source_install: skill.source_install.clone(),
            metadata: skill.metadata.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
pub struct SkillSelector {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub path: Option<PathBuf>,
}

impl SkillSelector {
    pub fn selection(name: impl Into<String>, path: impl Into<PathBuf>) -> Self {
        Self {
            name: Some(name.into()),
            path: Some(path.into()),
        }
    }

    pub fn by_path(path: impl Into<PathBuf>) -> Self {
        Self {
            name: None,
            path: Some(path.into()),
        }
    }

    pub fn by_name(name: impl Into<String>) -> Self {
        Self {
            name: Some(name.into()),
            path: None,
        }
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if self
            .name
            .as_deref()
            .is_some_and(|name| !name.trim().is_empty())
            || self.path.is_some()
        {
            Ok(())
        } else {
            Err("skill selector requires name, path, or both")
        }
    }
}

impl TryFrom<agent_pb::SkillSelector> for SkillSelector {
    type Error = crate::TalosError;

    fn try_from(value: agent_pb::SkillSelector) -> Result<Self, Self::Error> {
        let selector = Self {
            name: value.name,
            path: value.path.map(PathBuf::from),
        };
        selector.validate().map_err(|message| {
            crate::TalosError::new(talos_error::ErrorCode::InvalidRequest, message)
        })?;
        Ok(selector)
    }
}

impl TryFrom<SkillSelector> for agent_pb::SkillSelector {
    type Error = crate::TalosError;

    fn try_from(value: SkillSelector) -> Result<Self, Self::Error> {
        let path = value
            .path
            .map(|p| {
                p.into_os_string().into_string().map_err(|_| {
                    crate::TalosError::new(
                        talos_error::ErrorCode::InvalidRequest,
                        "Skill path is not valid UTF-8",
                    )
                })
            })
            .transpose()?;
        Ok(Self {
            name: value.name,
            path,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
pub struct SkillDocument {
    pub summary: SkillSummary,
    pub contents: String,
}

/// Classifies skill loading failures at the skills domain boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
pub enum SkillLoadErrorKind {
    SkillRootReadFailed,
    SkillDirectoryReadFailed,
    MissingSkillFile,
    SkillFileMetadataReadFailed,
    SkillFileTooLarge,
    SkillFileReadFailed,
    InvalidFrontmatter,
    MissingRequiredField,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
pub struct SkillLoadError {
    pub kind: SkillLoadErrorKind,
    pub root: PathBuf,
    #[serde(default)]
    pub path: Option<PathBuf>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
pub struct SkillSnapshot {
    pub skills: Vec<SkillSummary>,
    pub errors: Vec<SkillLoadError>,
}

/// Stable warning codes emitted by skill selection and prompt injection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
pub enum SkillWarningCode {
    SkillNotFound,
    AmbiguousSkillName,
    SkillInjectionFailed,
}

impl SkillWarningCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SkillNotFound => "skill_not_found",
            Self::AmbiguousSkillName => "ambiguous_skill_name",
            Self::SkillInjectionFailed => "skill_injection_failed",
        }
    }
}

impl std::fmt::Display for SkillWarningCode {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
pub struct SkillWarning {
    pub code: SkillWarningCode,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS, Default)]
pub struct SkillsListRequest {
    /// Omitted or null selects the embedded Worker.
    #[serde(default, rename = "nodeId")]
    #[ts(rename = "nodeId", optional)]
    pub node_id: Option<String>,

    #[serde(default)]
    pub include_disabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS, Default)]
pub struct SkillsRefreshRequest {
    /// Omitted or null selects the embedded Worker.
    #[serde(default, rename = "nodeId")]
    #[ts(rename = "nodeId", optional)]
    pub node_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS, Default)]
pub struct SkillsSuggestRequest {
    /// Omitted or null selects the embedded Worker.
    #[serde(default, rename = "nodeId")]
    #[ts(rename = "nodeId", optional)]
    pub node_id: Option<String>,

    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
pub struct SkillsReadRequest {
    /// Omitted or null selects the embedded Worker.
    #[serde(default, rename = "nodeId")]
    #[ts(rename = "nodeId", optional)]
    pub node_id: Option<String>,

    pub selector: SkillSelector,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS, Default)]
pub struct SkillsResolveRequest {
    /// Omitted or null selects the embedded Worker.
    #[serde(default, rename = "nodeId")]
    #[ts(rename = "nodeId", optional)]
    pub node_id: Option<String>,

    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub selected: Vec<SkillSelector>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
pub struct SkillsListResponse {
    pub data: Vec<SkillSummary>,
    #[serde(default)]
    pub errors: Vec<SkillLoadError>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
pub struct SkillsReadResponse {
    pub document: SkillDocument,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
pub struct SkillsSuggestResponse {
    pub data: Vec<SkillSuggestion>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
pub struct SkillsResolveResponse {
    pub data: Vec<SkillSummary>,
    #[serde(default)]
    pub warnings: Vec<SkillWarning>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
pub struct SkillState {
    #[serde(default = "default_state_version")]
    pub version: u32,
    #[serde(default)]
    pub disabled: BTreeSet<PluginSkillStateKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema, TS)]
pub struct PluginSkillStateKey {
    pub install_id: String,
    pub relative_skill_md_path: PathBuf,
}

impl SkillState {
    pub fn is_disabled(&self, key: Option<&PluginSkillStateKey>) -> bool {
        let Some(key) = key else {
            return false;
        };
        self.disabled.contains(key)
    }

    pub fn disable(&mut self, key: PluginSkillStateKey) {
        self.disabled.insert(key);
    }

    pub fn enable(&mut self, key: &PluginSkillStateKey) {
        self.disabled.remove(key);
    }
}

fn default_state_version() -> u32 {
    1
}

pub trait SkillProvider: Send + Sync {
    fn prompt_context(&self, request: SkillPromptRequest)
        -> crate::TalosResult<SkillPromptContext>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillPromptRequest {
    pub text: String,
    #[serde(default)]
    pub selected: Vec<SkillSelector>,
    pub budget: SkillPromptBudget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillPromptBudget {
    pub max_available_summary_bytes: usize,
    pub max_skill_md_bytes: usize,
}

impl Default for SkillPromptBudget {
    fn default() -> Self {
        Self {
            max_available_summary_bytes: 8 * 1024,
            max_skill_md_bytes: 64 * 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillPromptContext {
    pub available_summary: String,
    pub injections: Vec<SkillPromptInjection>,
    pub warnings: Vec<SkillPromptWarning>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillPromptInjection {
    pub name: String,
    pub root: PathBuf,
    pub path: PathBuf,
    pub contents: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillPromptWarning {
    pub code: SkillWarningCode,
    pub message: String,
}

impl From<SkillWarning> for SkillPromptWarning {
    fn from(warning: SkillWarning) -> Self {
        Self {
            code: warning.code,
            message: warning.message,
        }
    }
}
