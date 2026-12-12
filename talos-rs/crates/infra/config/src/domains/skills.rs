use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct SkillsRuntimeConfig {
    pub max_skill_md_bytes: usize,

    pub max_available_summary_bytes: usize,
}

impl Default for SkillsRuntimeConfig {
    fn default() -> Self {
        Self {
            max_skill_md_bytes: 64 * 1024,
            max_available_summary_bytes: 8 * 1024,
        }
    }
}
