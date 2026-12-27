use crate::sqlite_helpers::sqlite_str_enum;
use talos_error::{TalosError, TalosResult};
use talos_memory::{DreamMemoryDate, DreamMemoryProvenance, MemoryId, MemoryScope};
pub use talos_types::{MemoryImportance, MemoryKind};

sqlite_str_enum!(
    pub(super) memory_kind_as_str,
    parse_memory_kind,
    MemoryKind,
    "invalid stored memory kind; technical details were withheld.",
    {
        "preference" => MemoryKind::Preference,
        "fact" => MemoryKind::Fact,
        "decision" => MemoryKind::Decision,
        "task" => MemoryKind::Task,
        "episode" => MemoryKind::Episode,
    }
);

sqlite_str_enum!(
    pub(super) memory_importance_as_str,
    parse_memory_importance,
    MemoryImportance,
    "invalid stored memory importance; technical details were withheld.",
    {
        "low" => MemoryImportance::Low,
        "normal" => MemoryImportance::Normal,
        "high" => MemoryImportance::High,
    }
);

/// Store-owned typed representation of one indexed Dream Memory entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryRecord {
    pub memory_id: MemoryId,
    pub title: String,
    pub body: String,
    pub kind: MemoryKind,
    pub importance: MemoryImportance,
    pub occurred_at: i64,
    pub source_date: DreamMemoryDate,
    pub metadata: talos_memory::DreamMemoryMetadata,
    pub formation: Option<talos_memory::FormationStamp>,
    pub provenance: DreamMemoryProvenance,
}

/// Validated query consumed only by the memory store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemorySearchQuery {
    pub active_project_id: Option<String>,
    pub text: String,
    pub limit: u32,
    pub kinds: Option<Vec<MemoryKind>>,
    pub since_at: Option<i64>,
    pub until_at: Option<i64>,
}

/// Ranked store result converted to public DTOs by the service layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemorySearchRecord {
    pub memory: MemoryRecord,
    pub preview: String,
    pub rank: u32,
}

/// Validated identity used by every derived-index query and mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MemoryIndexScope {
    workspace_id: String,
    user_id: String,
    workspace_root: String,
}

impl MemoryIndexScope {
    pub(super) fn from_scope(scope: &MemoryScope) -> TalosResult<Self> {
        let workspace_id = scope.workspace_id.trim();
        let user_id = scope.user_id.trim();
        let workspace_root = scope.workspace_root.to_str().ok_or_else(|| {
            TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "memory workspace_root must be valid UTF-8".to_string(),
            )
        })?;
        if workspace_id.is_empty() || user_id.is_empty() || workspace_root.trim().is_empty() {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "memory workspace_id, user_id, and workspace_root are required".to_string(),
            ));
        }
        Ok(Self {
            workspace_id: workspace_id.to_string(),
            user_id: user_id.to_string(),
            workspace_root: workspace_root.to_string(),
        })
    }

    pub(super) fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    pub(super) fn user_id(&self) -> &str {
        &self.user_id
    }

    pub(super) fn workspace_root(&self) -> &str {
        &self.workspace_root
    }
}

#[derive(Debug, Clone)]
pub(super) struct ParsedMemoryRecord {
    pub has_explicit_metadata: bool,
    pub record: MemoryRecord,
}

#[derive(Debug, Clone)]
pub(super) struct ParsedMemorySource {
    pub source_path: String,
    pub source_date: DreamMemoryDate,
    pub fingerprint: String,
    pub records: Vec<ParsedMemoryRecord>,
}
