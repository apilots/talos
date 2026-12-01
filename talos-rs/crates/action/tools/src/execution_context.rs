//! Shared sandbox and identity construction for admitted tool execution.
use crate::{AbsolutePathBuf, ToolContext, ToolExecutorPort, ToolSandboxEnvironment};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
};
use talos_config::{AgentKernelConfig, TalosPaths};
use talos_error::{TalosError, TalosResult};
use talos_memory::MemoryScope;

/// Trusted identity and effective policy supplied by the execution owner.
pub struct ToolExecutionContextParams {
    pub session_id: String,
    pub turn_id: String,
    pub agent_id: String,
    pub workspace_id: String,
    pub user_id: String,
    pub project_root: Option<PathBuf>,
    pub kernel_config: Arc<AgentKernelConfig>,
}
impl ToolExecutionContextParams {
    fn workspace_roots(&self) -> impl Iterator<Item = &Path> {
        std::iter::once(Path::new(&self.kernel_config.workspace_dir))
            .chain(self.project_root.as_deref())
    }
}
/// Build the shared ToolContext without introducing a new permission owner.
pub fn build_tool_execution_context(
    executor: &dyn ToolExecutorPort,
    params: &ToolExecutionContextParams,
) -> TalosResult<ToolContext> {
    let workspace_roots = params
        .workspace_roots()
        .map(|root| {
            let root = std::fs::canonicalize(root).map_err(|error| {
                let diagnostic = format!("resolve sandbox root {}: {error}", root.display());
                TalosError::internal_with_source(
                    "Resolve sandbox root; technical details were withheld.",
                    error,
                )
                .context(diagnostic)
            })?;
            AbsolutePathBuf::new(root).map_err(|error| {
                TalosError::internal_with_source(
                    "resolve sandbox root; technical details were withheld.",
                    error,
                )
            })
        })
        .collect::<TalosResult<Vec<_>>>()?;
    let readable_roots = resolve_runtime_readable_roots(&workspace_roots);
    let denied_roots = resolve_runtime_denied_roots()?;
    let sandbox_environment = ToolSandboxEnvironment::local(workspace_roots, denied_roots)
        .map_err(|error| {
            TalosError::internal_with_source(
                "resolve sandbox environment; technical details were withheld.",
                error,
            )
        })?
        .with_readable_roots(readable_roots);
    let ctx = executor
        .build_context(
            params.session_id.clone(),
            params.user_id.clone(),
            Some(params.kernel_config.clone()),
        )
        .with_turn_id(params.turn_id.clone())
        .with_agent_id(params.agent_id.clone())
        .with_sandbox_environment(sandbox_environment);
    let ctx = if let Some(project_root) = params.project_root.clone() {
        ctx.with_project_root(project_root)
    } else {
        ctx
    };
    let ctx = ctx.with_memory_scope(MemoryScope {
        workspace_id: params.workspace_id.clone(),
        user_id: params.user_id.clone(),
        workspace_root: params.kernel_config.workspace_dir.clone().into(),
    });
    Ok(ctx)
}

fn resolve_runtime_denied_roots() -> TalosResult<Vec<AbsolutePathBuf>> {
    let env_file = TalosPaths::resolve().env_file;
    let env_file = if env_file.exists() {
        std::fs::canonicalize(&env_file).map_err(|error| {
            let diagnostic = format!("resolve protected env file {}: {error}", env_file.display());
            TalosError::internal_with_source(
                "Resolve protected env file; technical details were withheld.",
                error,
            )
            .context(diagnostic)
        })?
    } else {
        std::path::absolute(&env_file).map_err(|error| {
            let diagnostic = format!("resolve protected env file {}: {error}", env_file.display());
            TalosError::internal_with_source(
                "Resolve protected env file; technical details were withheld.",
                error,
            )
            .context(diagnostic)
        })?
    };
    AbsolutePathBuf::new(env_file)
        .map(|path| vec![path])
        .map_err(|error| {
            TalosError::internal_with_source(
                "resolve protected env file; technical details were withheld.",
                error,
            )
        })
}

fn resolve_runtime_readable_roots(workspace_roots: &[AbsolutePathBuf]) -> Vec<AbsolutePathBuf> {
    workspace_roots
        .iter()
        .filter_map(|path| path.as_path().ancestors().last())
        .filter_map(|path| AbsolutePathBuf::new(path.to_path_buf()).ok())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

#[cfg(test)]
#[path = "execution_context_tests.rs"]
mod tests;
