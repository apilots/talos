use std::path::{Path, PathBuf};
use talos_config::resolve_runtime_path;
use talos_error::{TalosError, TalosResult};
use talos_fs::{FileSystem, WriteOptions};

use crate::{
    memory, regions, BootstrapFileDiagnostic, PromptBuilder, PromptMode, PromptSection,
    PromptSectionKind, WorkspaceBootstrapFile,
};

pub(crate) fn expand_workspace_dir(workspace_dir: &str) -> PathBuf {
    resolve_runtime_path(workspace_dir)
}

pub(crate) async fn ensure_bootstrap_file(path: &Path, template: &str) -> TalosResult<()> {
    let path = path.to_path_buf();
    let template = template.to_string();
    match tokio::task::spawn_blocking(move || {
        talos_fs::std_fs().write_file_with(&path, &template, WriteOptions::create_new())
    })
    .await
    .map_err(|err| {
        TalosError::internal_with_source(
            "join bootstrap write task; technical details were withheld.",
            err,
        )
    })? {
        Ok(()) => Ok(()),
        Err(err) if err.is_code(talos_error::ErrorCode::Conflict) => Ok(()),
        Err(err) => Err(err),
    }
}

pub(crate) fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }

    const SUFFIX: &str = "...[truncated]";
    if max_chars <= SUFFIX.len() {
        return SUFFIX.chars().take(max_chars).collect();
    }

    let keep_chars = max_chars - SUFFIX.len();
    let mut out = text.chars().take(keep_chars).collect::<String>();
    out.push_str(SUFFIX);
    out
}

pub(crate) fn workspace_sections(
    builder: &PromptBuilder<'_>,
    bootstrap_files: &[WorkspaceBootstrapFile],
) -> (Vec<PromptSection>, Vec<BootstrapFileDiagnostic>) {
    let mut sections = Vec::new();
    let mut diagnostics = Vec::new();
    if builder.mode != PromptMode::None && builder.config.prompt.bootstrap.enabled {
        let per_file_limit = builder.config.prompt.bootstrap.max_chars_per_file.max(1);
        for file in bootstrap_files {
            let (payload, diagnostic) = build_bootstrap_payload(file, per_file_limit);
            diagnostics.push(diagnostic);
            sections.push(PromptSection {
                kind: regions::bootstrap_section_kind(file.kind),
                payload,
                role: None,
                estimated_tokens: 0,
            });
        }
    }

    (sections, diagnostics)
}

pub(crate) async fn workspace_context(builder: &PromptBuilder<'_>) -> TalosResult<String> {
    let bootstrap_files = builder.load_bootstrap_files().await?;
    let (mut sections, _) = workspace_sections(builder, &bootstrap_files);
    sections.push(PromptSection {
        kind: PromptSectionKind::UserWorkspaceMemory,
        payload: memory::prompt_payload(builder),
        role: None,
        estimated_tokens: 0,
    });
    Ok(sections
        .iter()
        .map(crate::renderer::render_section_text)
        .collect::<Vec<_>>()
        .join("\n\n"))
}

fn build_bootstrap_payload(
    file: &WorkspaceBootstrapFile,
    per_file_limit: usize,
) -> (String, BootstrapFileDiagnostic) {
    let template = regions::region_template(regions::bootstrap_section_kind(file.kind));
    match file.content.as_ref() {
        None => (
            "- file_state: absent".to_string(),
            BootstrapFileDiagnostic {
                kind: file.kind,
                path: file.path.clone(),
                raw_chars: 0,
                injected_chars: 0,
                truncated: false,
                missing: true,
            },
        ),
        Some(content) => {
            let trimmed = content.trim();
            if trimmed.is_empty() {
                return (
                    "- file_state: empty".to_string(),
                    BootstrapFileDiagnostic {
                        kind: file.kind,
                        path: file.path.clone(),
                        raw_chars: 0,
                        injected_chars: 0,
                        truncated: false,
                        missing: false,
                    },
                );
            }

            let limited = truncate_chars(trimmed, per_file_limit);
            let raw_chars = trimmed.chars().count();
            let injected_chars = limited.chars().count();
            let payload = limited
                .lines()
                .map(str::trim_end)
                .filter(|line| !line.is_empty())
                .map(|line| format!("- {}", line))
                .collect::<Vec<_>>()
                .join("\n");
            (
                if payload.is_empty() {
                    format!("- file_state: present\n- source_file: {}", template.title)
                } else {
                    payload
                },
                BootstrapFileDiagnostic {
                    kind: file.kind,
                    path: file.path.clone(),
                    raw_chars,
                    injected_chars,
                    truncated: raw_chars != injected_chars,
                    missing: false,
                },
            )
        }
    }
}
