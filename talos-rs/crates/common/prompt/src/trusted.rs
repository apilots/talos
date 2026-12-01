//! Provider-neutral trusted context without Kernel tool or planning instructions.
use crate::{
    BootstrapFileScope, PromptBuildConfig, PromptBuilder, PromptSection, PromptSectionKind,
    UserWorkspaceMemoryPromptContext,
};
use std::path::PathBuf;
use talos_config::AgentKernelPromptConfig;
use talos_error::TalosResult;
use talos_skills::SkillPromptContext;

/// Inputs already authorized by the Workspace, Memory and Skill owners.
pub struct TrustedPromptContextParams {
    pub workspace_dir: PathBuf,
    pub project_root: Option<PathBuf>,
    pub prompt: AgentKernelPromptConfig,
    pub user_workspace_memory: Option<UserWorkspaceMemoryPromptContext>,
    pub skills: Option<SkillPromptContext>,
}

/// Reuse configured bootstrap allowlists, precedence and budgets without creating files.
pub async fn read_only_trusted_append(params: TrustedPromptContextParams) -> TalosResult<String> {
    let project_root = params.project_root.or(Some(params.workspace_dir.clone()));
    let builder = PromptBuilder {
        config: PromptBuildConfig {
            workspace_dir: params.workspace_dir.to_string_lossy().into_owned(),
            prompt: params.prompt,
            ..Default::default()
        },
        project_root,
        user_workspace_memory: params.user_workspace_memory,
        ..Default::default()
    };
    let mut files = builder.load_existing_workspace_bootstrap_files().await?;
    // Project files use the existing fallback precedence and replace their workspace counterpart.
    for file in builder.load_project_bootstrap_files().await? {
        files.retain(|existing| {
            existing.kind != file.kind || file.scope == BootstrapFileScope::Workspace
        });
        if !files
            .iter()
            .any(|existing| existing.kind == file.kind && existing.path == file.path)
        {
            files.push(file);
        }
    }
    let mut sections = Vec::new();
    for file in files {
        if file
            .content
            .as_ref()
            .is_none_or(|content| content.trim().is_empty())
        {
            continue;
        }
        let (payload, _) = crate::assembler::build_bootstrap_payload(
            &file,
            builder.config.prompt.bootstrap.max_chars_per_file.max(1),
        );
        sections.push(section(crate::bootstrap_section_kind(file.kind), payload));
    }
    if builder.user_workspace_memory.is_some() {
        sections.push(section(
            PromptSectionKind::UserWorkspaceMemory,
            crate::memory::prompt_payload(&builder),
        ));
    }
    if let Some(skills) = params
        .skills
        .filter(|skills| !skills.available_summary.trim().is_empty())
    {
        sections.push(section(
            PromptSectionKind::SkillCatalog,
            skills.available_summary,
        ));
    }
    Ok(sections
        .iter()
        .map(crate::renderer::render_section_text)
        .collect::<Vec<_>>()
        .join("\n\n"))
}
fn section(kind: PromptSectionKind, payload: String) -> PromptSection {
    PromptSection {
        kind,
        payload,
        role: None,
        estimated_tokens: 0,
    }
}

#[cfg(test)]
#[path = "trusted_tests.rs"]
mod tests;
