use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;
use talos_error::{TalosError, TalosResult};
use talos_tools_sandbox::{SandboxStdin, ToolProcessCommand};
use talos_types::talos::TalosToolSearchMatch;
use tokio::io::AsyncReadExt;

use crate::runtimes::fs_read::{normalize_existing_tool_path, resolve_tool_path};
use crate::runtimes::{map_sandbox_error, process_environment};
use crate::ToolContext;

mod page;

const DEFAULT_LIMIT: usize = 100;
const MAX_LIMIT: usize = 2_000;
const DEFAULT_TIMEOUT_MS: u64 = 10_000;

fn default_limit() -> usize {
    DEFAULT_LIMIT
}

fn default_timeout_ms() -> u64 {
    DEFAULT_TIMEOUT_MS
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GrepOutputMode {
    Content,
    #[default]
    FilesWithMatches,
    Count,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GrepFilesRequest {
    /// Ripgrep pattern to search for, usually a regex or exact symbol text.
    pub pattern: String,
    /// Optional file glob filter such as *.rs or src/**/*.ts to narrow searched files.
    #[serde(default)]
    pub include: Option<String>,
    /// Preferred file glob filter alias.
    #[serde(default)]
    pub glob: Option<String>,
    /// Optional absolute path or workspace-relative path to limit the search scope.
    #[serde(default)]
    pub path: Option<String>,
    /// Ripgrep file type filter, such as rust, ts, js, py, or md.
    #[serde(default)]
    pub r#type: Option<String>,
    /// Maximum number of matches to return.
    #[serde(default = "default_limit")]
    #[schemars(range(min = 1))]
    pub limit: usize,
    /// Alias for maximum number of matches to return, matching ripgrep-oriented usage.
    #[serde(default)]
    #[schemars(range(min = 1))]
    pub head_limit: Option<usize>,
    /// Offset into the result set.
    #[serde(default)]
    #[schemars(range(min = 0))]
    pub offset: usize,
    /// Controls whether to return matching files, matching content, or only the total count.
    #[serde(default)]
    pub output_mode: GrepOutputMode,
    /// Number of before and after context lines to include.
    #[serde(default)]
    #[schemars(range(min = 0, max = 20))]
    pub context: usize,
    /// Number of context lines before each match.
    #[serde(default)]
    #[schemars(range(min = 0, max = 20))]
    pub before_context: Option<usize>,
    /// Number of context lines after each match.
    #[serde(default)]
    #[schemars(range(min = 0, max = 20))]
    pub after_context: Option<usize>,
    /// Enable multiline regex mode.
    #[serde(default)]
    pub multiline: bool,
    /// Perform case-insensitive matching.
    #[serde(default)]
    pub case_insensitive: bool,
    /// Maximum time to allow ripgrep to run before returning partial output.
    #[serde(default = "default_timeout_ms")]
    #[schemars(range(min = 1))]
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrepFilesResponse {
    pub query: String,
    pub content: String,
    pub matches: Vec<TalosToolSearchMatch>,
    pub offset: usize,
    pub limit: usize,
    pub total_matches: usize,
    pub more_available: bool,
    pub partial: bool,
}

impl From<&GrepFilesResponse> for talos_types::talos::TalosContentItem {
    fn from(response: &GrepFilesResponse) -> Self {
        crate::runtimes::search_results_item(
            &response.query,
            &response.matches,
            response.offset,
            response.limit,
            response.total_matches,
            response.more_available,
            response.partial,
        )
    }
}

pub async fn run(
    request: &GrepFilesRequest,
    context: &ToolContext,
) -> TalosResult<GrepFilesResponse> {
    let search_path = search_path(request, context)?;
    let pattern = request.pattern.trim();
    let limit = request.head_limit.unwrap_or(request.limit).min(MAX_LIMIT);
    let context_lines = request
        .context
        .max(request.before_context.unwrap_or(0))
        .max(request.after_context.unwrap_or(0));
    let rg_output = run_rg(request, pattern, &search_path, context_lines, context).await?;
    let total_matches = rg_output.page.total;
    let offset = request.offset.min(total_matches);
    let selected = rg_output.page.matches;
    let more_available =
        request.output_mode != GrepOutputMode::Count && offset + selected.len() < total_matches;
    let content = render_grep_content(request.output_mode.clone(), &selected, total_matches);

    Ok(GrepFilesResponse {
        query: pattern.to_string(),
        content,
        matches: selected,
        offset,
        limit,
        total_matches,
        more_available,
        partial: rg_output.timed_out,
    })
}

pub(crate) fn search_path(
    request: &GrepFilesRequest,
    context: &ToolContext,
) -> TalosResult<std::path::PathBuf> {
    if request.context > 20
        || request.before_context.is_some_and(|lines| lines > 20)
        || request.after_context.is_some_and(|lines| lines > 20)
    {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "Search context cannot exceed 20 lines on either side.",
        ));
    }
    if request.pattern.trim().is_empty() {
        return Err(TalosError::new(
            talos_error::ErrorCode::ToolExecutionFailed,
            "pattern must not be empty".to_string(),
        ));
    }
    if request.limit == 0 {
        return Err(TalosError::new(
            talos_error::ErrorCode::ToolExecutionFailed,
            "limit must be greater than zero".to_string(),
        ));
    }

    let search_path = if let Some(path) = request.path.as_deref() {
        normalize_existing_tool_path(&resolve_tool_path(path, context)?)?.into_path_buf()
    } else {
        crate::runtimes::resolve_base_dir(context)?
    };
    if search_path.is_file()
        && search_path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name == ".env" || name.starts_with(".env."))
    {
        return Err(TalosError::new(
            talos_error::ErrorCode::ToolExecutionFailed,
            "searching dotenv files is not allowed".to_string(),
        ));
    }
    Ok(search_path)
}

struct RgOutput {
    page: page::SearchPage,
    timed_out: bool,
}

async fn run_rg(
    request: &GrepFilesRequest,
    pattern: &str,
    search_path: &Path,
    context_lines: usize,
    context: &ToolContext,
) -> TalosResult<RgOutput> {
    let mut args = vec![
        "--no-config".to_string(),
        "--json".to_string(),
        "--line-number".to_string(),
        "--column".to_string(),
        "--with-filename".to_string(),
        "--color".to_string(),
        "never".to_string(),
        "--no-heading".to_string(),
    ];

    if context_lines > 0 {
        args.extend(["-C".to_string(), context_lines.min(20).to_string()]);
    }
    if request.multiline {
        args.push("--multiline".to_string());
    }
    if request.case_insensitive {
        args.push("--ignore-case".to_string());
    }
    if let Some(glob) = request.glob.as_deref().or(request.include.as_deref()) {
        if !glob.trim().is_empty() {
            args.extend(["--glob".to_string(), glob.to_string()]);
        }
    }
    if let Some(kind) = request.r#type.as_deref() {
        if !kind.trim().is_empty() {
            args.extend(["--type".to_string(), kind.to_string()]);
        }
    }
    args.extend([
        "--glob".to_string(),
        "!.env".to_string(),
        "--glob".to_string(),
        "!.env.*".to_string(),
    ]);
    args.push("--".to_string());
    args.push(pattern.to_string());
    args.push(search_path.to_string_lossy().into_owned());
    let cwd = if search_path.is_dir() {
        search_path
    } else {
        search_path.parent().ok_or_else(|| {
            TalosError::new(
                talos_error::ErrorCode::ToolExecutionFailed,
                format!(
                    "search path has no parent directory: {}",
                    search_path.display()
                ),
            )
        })?
    };

    let permit = context.sandbox_permit()?;
    let tool_path = context.tool_search_path();
    let program = tool_path
        .resolve("rg")
        .ok_or_else(|| context.missing_ripgrep())?;
    let command = ToolProcessCommand {
        program,
        args,
        env: process_environment(&tool_path)?,
        cwd: cwd.to_path_buf(),
        stdin: SandboxStdin::Closed,
    };
    let mut child = permit.spawn(command).await.map_err(map_sandbox_error)?;
    let stdout = child.take_stdout().ok_or_else(|| {
        TalosError::new(
            talos_error::ErrorCode::ToolExecutionFailed,
            "failed to capture rg stdout".to_string(),
        )
    })?;
    let mut stderr = child.take_stderr().ok_or_else(|| {
        TalosError::new(
            talos_error::ErrorCode::ToolExecutionFailed,
            "failed to capture rg stderr".to_string(),
        )
    })?;

    let budget = context
        .kernel_config()
        .map(|config| config.tool_result_max_bytes)
        .unwrap_or(10_000)
        .min(crate::output_budget::MAX_MODEL_TOOL_BYTES)
        .saturating_sub(1024)
        .min(8192);
    let query = request.clone();
    let stopped = tokio_util::sync::CancellationToken::new();
    let parser_stop = stopped.clone();
    let stdout_task =
        tokio::spawn(async move { page::collect(stdout, query, budget, parser_stop).await });
    let stderr_task = tokio::spawn(async move {
        let mut preview = Vec::new();
        let mut buffer = [0; 4096];
        loop {
            let read = stderr.read(&mut buffer).await.map_err(|error| {
                TalosError::internal_with_source(
                    "Read search diagnostics; technical details were withheld.",
                    error,
                )
            })?;
            if read == 0 {
                break;
            }
            let keep = read.min(4096_usize.saturating_sub(preview.len()));
            preview.extend_from_slice(&buffer[..keep]);
        }
        Ok::<_, TalosError>(preview)
    });
    let deadline = Duration::from_millis(request.timeout_ms.max(1));
    let status = tokio::time::timeout(deadline, child.wait()).await;
    let timed_out = status.is_err();
    if timed_out {
        stopped.cancel();
        child.kill().await.map_err(map_sandbox_error)?;
    }
    let page = stdout_task
        .await
        .map_err(|error| TalosError::internal_with_source("Search reader task failed.", error))?;
    let stderr = stderr_task.await.map_err(|error| {
        TalosError::internal_with_source("Search diagnostic task failed.", error)
    })??;
    let page = page?;
    if let Ok(status) = status {
        let status = status.map_err(map_sandbox_error)?;
        if !status.success() && status.code() != Some(1) {
            return Err(TalosError::new(
                talos_error::ErrorCode::ToolExecutionFailed,
                "Search command failed.",
            )
            .context(String::from_utf8_lossy(&stderr)));
        }
    }
    Ok(RgOutput { page, timed_out })
}

fn render_grep_content(
    output_mode: GrepOutputMode,
    matches: &[TalosToolSearchMatch],
    total_matches: usize,
) -> String {
    match output_mode {
        GrepOutputMode::Count => total_matches.to_string(),
        GrepOutputMode::FilesWithMatches => {
            let mut paths = BTreeSet::new();
            for item in matches {
                paths.insert(item.path.clone());
            }
            paths.into_iter().collect::<Vec<_>>().join("\n")
        }
        GrepOutputMode::Content => matches
            .iter()
            .map(|item| format!("{}:{}:{}", item.path, item.line, item.text.trim()))
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

#[cfg(test)]
#[path = "fs_search_tests.rs"]
mod tests;
