use super::*;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, SeekFrom};

const READ_CHUNK_BYTES: u64 = 8 * 1024;

pub(super) async fn load_recent_artifacts(
    path: &Path,
    session_id: &str,
    limit: usize,
    matches: fn(&SessionArtifactRecord) -> bool,
) -> TalosResult<Vec<SessionArtifactRecord>> {
    let mut file = tokio::fs::File::open(path).await.map_err(|error| {
        let diagnostic = format!("open session artifact {}: {error}", path.display());
        TalosError::internal_with_source(
            "Open session artifact; technical details were withheld.",
            error,
        )
        .context(diagnostic)
    })?;
    let mut position = file
        .metadata()
        .await
        .map_err(|error| {
            let diagnostic = format!("read session artifact metadata {}: {error}", path.display());
            TalosError::internal_with_source(
                "Read session artifact metadata; technical details were withheld.",
                error,
            )
            .context(diagnostic)
        })?
        .len();
    if position == 0 {
        return Ok(Vec::new());
    }
    let mut carry = Vec::new();
    let mut records = Vec::with_capacity(limit);
    let mut file_ends_with_newline: Option<bool> = None;
    let mut at_file_tail = true;
    while position > 0 && records.len() < limit {
        let chunk_len = position.min(READ_CHUNK_BYTES);
        position -= chunk_len;
        file.seek(SeekFrom::Start(position))
            .await
            .map_err(|error| {
                let diagnostic = format!("seek session artifact {}: {error}", path.display());
                TalosError::internal_with_source(
                    "Seek session artifact; technical details were withheld.",
                    error,
                )
                .context(diagnostic)
            })?;
        let mut data = vec![0; chunk_len as usize];
        file.read_exact(&mut data).await.map_err(|error| {
            let diagnostic = format!("read session artifact {}: {error}", path.display());
            TalosError::internal_with_source(
                "Read session artifact; technical details were withheld.",
                error,
            )
            .context(diagnostic)
        })?;
        if file_ends_with_newline.is_none() {
            file_ends_with_newline = Some(data.last() == Some(&b'\n'));
        }
        data.extend_from_slice(&carry);
        let complete_from = if position == 0 {
            0
        } else if let Some(index) = data.iter().position(|byte| *byte == b'\n') {
            carry = data[..index].to_vec();
            index.saturating_add(1)
        } else {
            carry = data;
            continue;
        };
        for raw_line in data[complete_from..].rsplit(|byte| *byte == b'\n') {
            if raw_line.iter().all(|byte| byte.is_ascii_whitespace()) {
                continue;
            }
            let is_file_tail = at_file_tail;
            at_file_tail = false;
            let line_is_newline_terminated =
                !is_file_tail || file_ends_with_newline.unwrap_or(true);
            let Some(record) = parse_artifact_bytes(
                path,
                "tail scan",
                raw_line,
                session_id,
                is_file_tail,
                line_is_newline_terminated,
            )?
            else {
                continue;
            };
            if matches(&record) {
                records.push(record);
                if records.len() == limit {
                    break;
                }
            }
        }
    }
    Ok(records)
}

/// Truncates a partial trailing JSONL record left by an interrupted append so
/// that retrying an append cannot concatenate onto corrupted tail bytes.
pub(super) async fn repair_partial_tail_before_append(
    file: &mut tokio::fs::File,
    path: &Path,
    session_id: &str,
) -> TalosResult<()> {
    let file_len = file
        .metadata()
        .await
        .map_err(|error| {
            let diagnostic = format!("read session artifact metadata {}: {error}", path.display());
            TalosError::internal_with_source(
                "Read session artifact metadata; technical details were withheld.",
                error,
            )
            .context(diagnostic)
        })?
        .len();
    if file_len == 0 {
        return Ok(());
    }

    let mut position = file_len;
    let mut suffix = Vec::new();
    let mut file_ends_with_newline: Option<bool> = None;

    let (tail_line_start, tail_line_bytes) = loop {
        let chunk_len = position.min(READ_CHUNK_BYTES);
        position -= chunk_len;
        file.seek(SeekFrom::Start(position))
            .await
            .map_err(|error| {
                let diagnostic = format!("seek session artifact {}: {error}", path.display());
                TalosError::internal_with_source(
                    "Seek session artifact; technical details were withheld.",
                    error,
                )
                .context(diagnostic)
            })?;
        let mut chunk = vec![0; chunk_len as usize];
        file.read_exact(&mut chunk).await.map_err(|error| {
            let diagnostic = format!("read session artifact {}: {error}", path.display());
            TalosError::internal_with_source(
                "Read session artifact; technical details were withheld.",
                error,
            )
            .context(diagnostic)
        })?;
        if file_ends_with_newline.is_none() {
            file_ends_with_newline = Some(chunk.last() == Some(&b'\n'));
        }
        chunk.extend_from_slice(&suffix);
        suffix = chunk;

        let trimmed_end = suffix
            .iter()
            .rposition(|byte| !byte.is_ascii_whitespace())
            .map(|index| index + 1);
        if let Some(end) = trimmed_end {
            if let Some(nl_index) = suffix[..end].iter().rposition(|byte| *byte == b'\n') {
                let line_start = position + (nl_index as u64) + 1;
                let line_bytes = suffix[nl_index + 1..end].to_vec();
                break (line_start, line_bytes);
            }
            if position == 0 {
                break (0, suffix[..end].to_vec());
            }
        } else if position == 0 {
            return Ok(());
        }
    };

    let ends_with_newline = file_ends_with_newline.unwrap_or(true);
    let parsed = parse_artifact_bytes(
        path,
        "append tail check",
        &tail_line_bytes,
        session_id,
        true,
        ends_with_newline,
    )?;
    if parsed.is_none() {
        file.set_len(tail_line_start).await.map_err(|error| {
            let diagnostic = format!(
                "truncate partial tail in session artifact {}: {error}",
                path.display()
            );
            TalosError::internal_with_source(
                "Truncate partial session artifact tail; technical details were withheld.",
                error,
            )
            .context(diagnostic)
        })?;
        file.sync_data().await.map_err(|error| {
            let diagnostic = format!(
                "sync truncated session artifact {}: {error}",
                path.display()
            );
            TalosError::internal_with_source(
                "Sync session artifact; technical details were withheld.",
                error,
            )
            .context(diagnostic)
        })?;
    } else if !ends_with_newline {
        file.seek(SeekFrom::End(0)).await.map_err(|error| {
            let diagnostic = format!("seek session artifact {}: {error}", path.display());
            TalosError::internal_with_source(
                "Seek session artifact; technical details were withheld.",
                error,
            )
            .context(diagnostic)
        })?;
        file.write_all(b"\n").await.map_err(|error| {
            let diagnostic = format!(
                "terminate trailing line in session artifact {}: {error}",
                path.display()
            );
            TalosError::internal_with_source(
                "Write session artifact; technical details were withheld.",
                error,
            )
            .context(diagnostic)
        })?;
    }
    Ok(())
}
