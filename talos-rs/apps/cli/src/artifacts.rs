//! CLI validation and execution for Session Artifacts and authorized File downloads.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::Path;

use bytes::Bytes;
use talos_error::ErrorCode;
use talos_sdk::{
    ArtifactListRequest, ArtifactPublishRequest, ArtifactStatus, ArtifactTarget, FileReadRequest,
    GatewayClient,
};

use crate::types::{
    ArtifactListCmd, ArtifactPublishCmd, ArtifactsCmd, ArtifactsCommands, FileDownloadCmd,
    FilesCmd, FilesCommands,
};

const MAX_PUBLISH_FILE_BYTES: u64 = 50 * 1024 * 1024;
const MAX_TITLE_CHARS: usize = 160;

pub(crate) fn validate_artifacts_command(cmd: &ArtifactsCmd) -> Result<(), &'static str> {
    match &cmd.command {
        ArtifactsCommands::Publish(publish) => validate_publish(publish),
        ArtifactsCommands::List(list) => validate_list(list),
    }
}

pub(crate) fn validate_files_command(cmd: &FilesCmd) -> Result<(), &'static str> {
    match &cmd.command {
        FilesCommands::Download(download) => {
            if download.file_id.trim().is_empty() {
                return Err("File ID must not be empty.");
            }
            Ok(())
        }
    }
}

fn validate_publish(cmd: &ArtifactPublishCmd) -> Result<(), &'static str> {
    if cmd.session.as_deref().is_some_and(|s| s.trim().is_empty()) {
        return Err("--session must not be empty.");
    }
    if cmd
        .acp_session
        .as_deref()
        .is_some_and(|s| s.trim().is_empty())
    {
        return Err("--acp-session must not be empty.");
    }
    if cmd.provider.as_deref().is_some_and(|s| s.trim().is_empty()) {
        return Err("--provider must not be empty.");
    }
    if let Some(title) = &cmd.title {
        if title.chars().count() > MAX_TITLE_CHARS {
            return Err("--title must be at most 160 characters.");
        }
        if title.chars().any(char::is_control) {
            return Err("--title must be plain text without control characters.");
        }
    }
    if cmd.group.as_deref().is_some_and(|s| s.trim().is_empty()) {
        return Err("--group must not be empty.");
    }
    if cmd
        .request_id
        .as_deref()
        .is_some_and(|s| s.trim().is_empty())
    {
        return Err("--request-id must not be empty.");
    }
    Ok(())
}

fn validate_list(cmd: &ArtifactListCmd) -> Result<(), &'static str> {
    if cmd.session.as_deref().is_some_and(|s| s.trim().is_empty()) {
        return Err("--session must not be empty.");
    }
    if cmd.project.as_deref().is_some_and(|s| s.trim().is_empty()) {
        return Err("--project must not be empty.");
    }
    if cmd.cursor.as_deref().is_some_and(|s| s.trim().is_empty()) {
        return Err("--cursor must not be empty.");
    }
    if cmd.limit == Some(0) {
        return Err("--limit must be at least 1.");
    }
    Ok(())
}

pub(crate) async fn execute_artifacts(
    client: &mut impl GatewayClient,
    out: &mut impl Write,
    cmd: ArtifactsCmd,
) -> Result<(), Box<dyn std::error::Error>> {
    match cmd.command {
        ArtifactsCommands::Publish(publish) => execute_publish(client, out, publish).await,
        ArtifactsCommands::List(list) => execute_list(client, out, list).await,
    }
}

pub(crate) async fn execute_files(
    client: &mut impl GatewayClient,
    out: &mut impl Write,
    cmd: FilesCmd,
) -> Result<(), Box<dyn std::error::Error>> {
    match cmd.command {
        FilesCommands::Download(download) => execute_download(client, out, download).await,
    }
}

async fn execute_publish(
    client: &mut impl GatewayClient,
    out: &mut impl Write,
    cmd: ArtifactPublishCmd,
) -> Result<(), Box<dyn std::error::Error>> {
    let target = match (cmd.session, cmd.acp_session) {
        (Some(session_id), None) => ArtifactTarget::Talos { session_id },
        (None, Some(native_session_id)) => ArtifactTarget::Acp {
            native_session_id,
            provider_id: cmd.provider,
        },
        _ => return Err("Specify exactly one of --session or --acp-session.".into()),
    };
    let (filename, data) = read_regular_file_bounded(&cmd.path, MAX_PUBLISH_FILE_BYTES)?;
    let client_request_id = cmd
        .request_id
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let request = ArtifactPublishRequest {
        target,
        client_request_id: client_request_id.clone(),
        filename,
        title: cmd.title,
        delivery_group: cmd.group,
    };
    match client.publish_artifact(request, data).await {
        Ok(response) => {
            writeln!(out, "{}", serde_json::to_string(&response)?)?;
            Ok(())
        }
        Err(error)
            if error.is_code(ErrorCode::ServiceUnavailable)
                || error.is_code(ErrorCode::Timeout)
                || error.is_code(ErrorCode::InternalError) =>
        {
            Err(format!(
                "{}\nRetry with --request-id {client_request_id}",
                error.to_api_error().message
            )
            .into())
        }
        Err(error) => Err(Box::new(error)),
    }
}

async fn execute_list(
    client: &mut impl GatewayClient,
    out: &mut impl Write,
    cmd: ArtifactListCmd,
) -> Result<(), Box<dyn std::error::Error>> {
    let response = client
        .list_artifacts(ArtifactListRequest {
            file_id: None,
            session_id: cmd.session,
            project_id: cmd.project,
            without_project: cmd.without_project,
            cursor: cmd.cursor,
            limit: cmd.limit,
        })
        .await?;
    if cmd.json {
        writeln!(out, "{}", serde_json::to_string_pretty(&response)?)?;
        return Ok(());
    }
    if response.data.is_empty() {
        writeln!(out, "No artifacts found.")?;
    } else {
        for entry in &response.data {
            match entry.status {
                ArtifactStatus::Saved => {
                    let filename = entry
                        .file
                        .as_ref()
                        .map(|f| f.original_filename.as_str())
                        .unwrap_or("-");
                    let file_id = entry
                        .file
                        .as_ref()
                        .map(|f| f.file_id.as_str())
                        .unwrap_or("-");
                    let size = entry
                        .file
                        .as_ref()
                        .map(|f| format!(" ({} bytes)", f.size_bytes))
                        .unwrap_or_default();
                    writeln!(
                        out,
                        "{} r{} | {} | {}{}",
                        entry.artifact_id, entry.revision, file_id, filename, size
                    )?;
                }
                ArtifactStatus::Deleted => {
                    writeln!(out, "{} r{} | deleted", entry.artifact_id, entry.revision)?;
                }
            }
        }
    }
    if let Some(next_cursor) = response.next_cursor {
        writeln!(out, "Next cursor: {next_cursor}")?;
    }
    Ok(())
}

async fn execute_download(
    client: &mut impl GatewayClient,
    out: &mut impl Write,
    cmd: FileDownloadCmd,
) -> Result<(), Box<dyn std::error::Error>> {
    if cmd.output.symlink_metadata().is_ok() {
        return Err(format!("Output path already exists: {}", cmd.output.display()).into());
    }
    let download = client
        .read_file_content(FileReadRequest {
            file_id: cmd.file_id.clone(),
        })
        .await?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&cmd.output)?;
    if let Err(error) = file.write_all(&download.data).and_then(|()| file.flush()) {
        drop(file);
        let _ = std::fs::remove_file(&cmd.output);
        return Err(Box::new(error));
    }
    writeln!(
        out,
        "Downloaded {} ({} bytes) to {}",
        cmd.file_id,
        download.data.len(),
        cmd.output.display()
    )?;
    Ok(())
}

fn read_regular_file_bounded(
    path: &Path,
    max_bytes: u64,
) -> Result<(String, Bytes), Box<dyn std::error::Error>> {
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| {
            !name.is_empty() && *name != "." && *name != ".." && !name.contains(['/', '\\', '\0'])
        })
        .ok_or("File path must have a valid basename.")?
        .to_string();

    let link_meta = std::fs::symlink_metadata(path)?;
    if link_meta.file_type().is_symlink() {
        return Err("Symbolic links cannot be published.".into());
    }
    if !link_meta.file_type().is_file() {
        return Err("Only regular files can be published.".into());
    }
    if link_meta.len() > max_bytes {
        return Err(format!("File exceeds the {max_bytes} byte upload limit.").into());
    }

    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let meta_before = file.metadata()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta_before.nlink() != 1
            || meta_before.dev() != link_meta.dev()
            || meta_before.ino() != link_meta.ino()
        {
            return Err("Source must be an unchanged, single-link file.".into());
        }
    }
    if !meta_before.file_type().is_file() {
        return Err("Only regular files can be published.".into());
    }
    if meta_before.len() > max_bytes {
        return Err(format!("File exceeds the {max_bytes} byte upload limit.").into());
    }

    let mut buf = Vec::with_capacity(meta_before.len().min(max_bytes) as usize);
    (&file)
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Err(format!("File exceeds the {max_bytes} byte upload limit.").into());
    }

    let meta_after = file.metadata()?;
    if buf.len() as u64 != meta_before.len()
        || meta_after.len() != meta_before.len()
        || meta_after.modified().ok() != meta_before.modified().ok()
    {
        return Err("Source file changed while reading.".into());
    }

    Ok((filename, Bytes::from(buf)))
}
