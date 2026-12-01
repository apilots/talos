//! Compose ACP context from the existing scoped Workspace, Memory and Plugin owners.
use std::sync::{Arc, RwLock};
use talos_agent_provider_acp::{AcpTrustedContext, AcpTrustedContextSource};
use talos_config::Config;
use talos_error::{ErrorCode, TalosError};
use talos_memory::{MemoryScope, UserWorkspaceMemorySnapshot};
use talos_prompt::{UserWorkspaceMemoryPromptContext, UserWorkspaceMemoryPromptFileState};
use talos_service::{PluginManagerService, UserWorkspaceMemoryService};
use talos_skills::SkillProvider;

pub(crate) fn source(
    config: Arc<RwLock<Config>>,
    plugins: PluginManagerService,
    memory: Arc<UserWorkspaceMemoryService>,
) -> AcpTrustedContextSource {
    Arc::new(move |context| {
        let config = config.read().expect("Worker config lock poisoned").clone();
        let plugins = plugins.clone();
        let memory = memory.clone();
        Box::pin(async move {
            let workspace = &context.session.workspace;
            let snapshot = memory
                .read(&MemoryScope {
                    workspace_id: workspace.workspace_id.clone(),
                    user_id: workspace.user_id.clone(),
                    workspace_root: workspace.root.clone(),
                })
                .await?;
            let state = match &snapshot {
                UserWorkspaceMemorySnapshot::Missing { .. } => {
                    UserWorkspaceMemoryPromptFileState::Missing
                }
                UserWorkspaceMemorySnapshot::Valid { .. } => {
                    UserWorkspaceMemoryPromptFileState::Valid
                }
                UserWorkspaceMemorySnapshot::Invalid { .. } => {
                    UserWorkspaceMemoryPromptFileState::Invalid
                }
            };
            let content = match snapshot.document() {
                Some(document) => document.prompt_view().map_err(|error| {
                    TalosError::from_source(
                        ErrorCode::InternalError,
                        "Render trusted User Workspace Memory",
                        error,
                    )
                })?,
                None => snapshot.raw_content().to_owned(),
            };
            let memory = UserWorkspaceMemoryPromptContext {
                file_state: state,
                version_token: snapshot.version_token().map(str::to_owned),
                content,
            };
            let roots = plugins.skill_roots(&config.agent.kernel.skills)?;
            let skill_context = talos_skills::LocalSkillProvider::new(roots.clone())
                .prompt_context(talos_skills::SkillPromptRequest {
                    text: String::new(),
                    selected: Vec::new(),
                    budget: talos_skills::SkillPromptBudget {
                        max_available_summary_bytes: roots.max_available_summary_bytes,
                        max_skill_md_bytes: roots.max_skill_md_bytes,
                    },
                })?;
            let snapshot = talos_skills::refresh(&roots)?;
            let mut additional_directories = vec![workspace.root.clone()];
            additional_directories.extend(
                snapshot
                    .skills
                    .iter()
                    .filter(|skill| skill.enabled)
                    .filter_map(|skill| skill.path.parent().map(std::path::Path::to_path_buf)),
            );
            additional_directories.sort();
            additional_directories.dedup();
            let append =
                talos_prompt::read_only_trusted_append(talos_prompt::TrustedPromptContextParams {
                    workspace_dir: workspace.root.clone(),
                    project_root: context.working_directory.clone(),
                    prompt: config.agent.kernel.prompt,
                    user_workspace_memory: Some(memory),
                    skills: Some(skill_context),
                })
                .await?;
            Ok(AcpTrustedContext {
                system_prompt_append: (!append.trim().is_empty()).then_some(append),
                additional_directories,
            })
        })
    })
}
