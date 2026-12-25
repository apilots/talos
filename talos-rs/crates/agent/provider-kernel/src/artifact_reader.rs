use super::*;
use std::io::ErrorKind;
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};

const READ_CHUNK_BYTES: u64 = 8 * 1024;

async fn read_chunk_at(
    file: &mut tokio::fs::File,
    path: &Path,
    offset: u64,
    len: usize,
) -> TalosResult<Vec<u8>> {
    file.seek(SeekFrom::Start(offset)).await.map_err(|error| {
        let diagnostic = format!("seek session artifact {}: {error}", path.display());
        TalosError::internal_with_source(
            "Seek session artifact; technical details were withheld.",
            error,
        )
        .context(diagnostic)
    })?;
    let mut data = vec![0; len];
    file.read_exact(&mut data).await.map_err(|error| {
        let diagnostic = format!("read session artifact {}: {error}", path.display());
        TalosError::internal_with_source(
            "Read session artifact; technical details were withheld.",
            error,
        )
        .context(diagnostic)
    })?;
    Ok(data)
}

async fn find_last_newline_start(
    file: &mut tokio::fs::File,
    path: &Path,
    file_len: u64,
) -> TalosResult<u64> {
    let mut position = file_len;
    while position > 0 {
        let chunk_len = position.min(READ_CHUNK_BYTES);
        position -= chunk_len;
        let chunk = read_chunk_at(file, path, position, chunk_len as usize).await?;
        if let Some(index) = chunk.iter().rposition(|byte| *byte == b'\n') {
            return Ok(position + (index as u64) + 1);
        }
    }
    Ok(0)
}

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
        let mut data = read_chunk_at(&mut file, path, position, chunk_len as usize).await?;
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

/// Repairs a proven truncated trailing JSONL record (no newline terminator and
/// unexpected EOF / incomplete trailing UTF-8) before appending.
///
/// Normal files ending with `\n` return `Ok(false)` in O(1) without scanning or
/// deserializing. Returns `Ok(true)` when a complete unterminated record needs
/// a leading `\n` before the next append. Non-truncation corruption returns an
/// error without modifying the file.
pub(super) async fn repair_partial_tail_before_append(
    path: &Path,
    session_id: &str,
) -> TalosResult<bool> {
    let mut file = match tokio::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .await
    {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            let diagnostic = format!(
                "open session artifact {} for tail check: {error}",
                path.display()
            );
            return Err(TalosError::internal_with_source(
                "Open session artifact for tail check; technical details were withheld.",
                error,
            )
            .context(diagnostic));
        }
    };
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
        return Ok(false);
    }

    let last_byte = read_chunk_at(&mut file, path, file_len - 1, 1).await?;
    if last_byte[0] == b'\n' {
        return Ok(false);
    }

    let tail_line_start = find_last_newline_start(&mut file, path, file_len).await?;
    let tail_len = usize::try_from(file_len - tail_line_start).map_err(|_| {
        TalosError::internal("session artifact trailing line exceeds memory bounds")
    })?;
    let tail_line_bytes = read_chunk_at(&mut file, path, tail_line_start, tail_len).await?;
    let is_truncated = tail_line_bytes
        .iter()
        .all(|byte| byte.is_ascii_whitespace())
        || parse_artifact_bytes(
            path,
            "append tail check",
            &tail_line_bytes,
            session_id,
            true,
            false,
        )?
        .is_none();

    if is_truncated {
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
        Ok(false)
    } else {
        Ok(true)
    }
}
