use serde::{Deserialize, Serialize};

/// Long-term memory reflection, file layout, and file-list limits.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MemoryConfig {
    /// Reflect on completed primary Turns to update User Workspace Memory.
    pub reflection_enabled: bool,

    /// Allow one Inner Model rewrite after a Session memory search returns no hits.
    pub query_rewrite_enabled: bool,

    /// Workspace memory directory name.
    pub memory_dirname: String,

    /// Default page size for memory file listing.
    pub file_list_default_limit: usize,

    /// Max page size for memory file listing.
    pub file_list_max_limit: usize,
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            reflection_enabled: true,
            query_rewrite_enabled: false,
            memory_dirname: "memory".to_string(),
            file_list_default_limit: 20,
            file_list_max_limit: 90,
        }
    }
}
