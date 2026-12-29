use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use talos_error::{ErrorCode, TalosError, TalosResult};
use ts_rs::TS;

pub const DEFAULT_GIT_BRANCH_PREFIX: &str = "talos/";
pub const MAX_GIT_INSTRUCTIONS_CHARS: usize = 4096;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename_all = "snake_case")]
pub enum GitPrMergeMethod {
    Merge,
    #[default]
    Squash,
    Rebase,
}

impl GitPrMergeMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Squash => "squash",
            Self::Rebase => "rebase",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(default, deny_unknown_fields)]
pub struct GitConfig {
    pub branch_prefix: String,
    pub pr_merge_method: GitPrMergeMethod,
    pub always_force_push: bool,
    pub create_draft_prs: bool,
    pub commit_instructions: String,
    pub pr_instructions: String,
}

impl Default for GitConfig {
    fn default() -> Self {
        Self {
            branch_prefix: DEFAULT_GIT_BRANCH_PREFIX.to_string(),
            pr_merge_method: GitPrMergeMethod::default(),
            always_force_push: false,
            create_draft_prs: false,
            commit_instructions: String::new(),
            pr_instructions: String::new(),
        }
    }
}

impl GitConfig {
    pub fn validate(&self) -> TalosResult<()> {
        validate_git_branch_prefix(&self.branch_prefix)?;
        validate_instructions(&self.commit_instructions, "git.commit_instructions")?;
        validate_instructions(&self.pr_instructions, "git.pr_instructions")?;
        Ok(())
    }

    pub fn format_branch_name(&self, slug: &str) -> String {
        format!("{}{}", self.branch_prefix, slug)
    }
}

pub fn validate_git_branch_prefix(prefix: &str) -> TalosResult<()> {
    if prefix.is_empty() {
        return Ok(());
    }
    let invalid = |reason: &str| {
        Err(TalosError::new(
            ErrorCode::InvalidRequest,
            format!("git.branch_prefix {reason}"),
        ))
    };
    if prefix.starts_with('-') || prefix.starts_with('/') {
        return invalid("cannot start with '-' or '/'");
    }
    if prefix.contains("..") || prefix.contains("//") || prefix.contains("@{") {
        return invalid("contains a forbidden Git ref sequence");
    }
    if prefix.ends_with('.') {
        return invalid("cannot end with '.'");
    }
    for ch in prefix.chars() {
        if ch.is_whitespace()
            || ch.is_control()
            || matches!(ch, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
        {
            return invalid("contains a forbidden Git ref character");
        }
    }
    for segment in prefix.split('/') {
        if segment.starts_with('.') || segment.ends_with('.') || segment.ends_with(".lock") {
            return invalid("contains an invalid Git ref path component");
        }
    }
    Ok(())
}

fn validate_instructions(value: &str, field: &str) -> TalosResult<()> {
    if value.chars().count() > MAX_GIT_INSTRUCTIONS_CHARS {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            format!("{field} must be at most {MAX_GIT_INSTRUCTIONS_CHARS} characters"),
        ));
    }
    Ok(())
}
