//! Typed records in one append-only JSONL file per Session generation.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use talos_error::{TalosError, TalosResult};

mod checkpoint;
pub(super) mod events;
mod fork;
mod fork_history;
mod inherited;

pub use fork::{PreparedSessionFork, SessionFork};

#[derive(Clone)]
/// Execution Turn record storage, also used for offline Upgrade.
pub struct TurnLog {
    root: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// The byte range of a complete JSONL record, excluding its newline.
pub struct RecordRange {
    pub offset: i64,
    pub bytes: i64,
}

impl RecordRange {
    pub fn end(self) -> i64 {
        self.offset + self.bytes + 1
    }
}

impl TurnLog {
    pub fn new(database: &Path) -> Self {
        let root = if database.file_name().is_some_and(|name| name == "talos.db") {
            database.with_file_name("history")
        } else {
            let mut root = database.as_os_str().to_os_string();
            root.push(".history");
            root.into()
        };
        Self { root }
    }

    pub(super) fn path(&self, session: &str, generation: u64) -> PathBuf {
        let digest = Sha256::digest(session.as_bytes());
        self.root.join(format!("{digest:x}-{generation}.jsonl"))
    }

    /// A Session writer holds its lease until SQLite publishes these offsets.
    /// Bytes after the last committed offset belong to an interrupted write.
    pub fn append(
        &self,
        session: &str,
        generation: u64,
        committed_end: i64,
        records: &[Vec<u8>],
    ) -> TalosResult<Vec<RecordRange>> {
        if records.is_empty() {
            return Ok(Vec::new());
        }
        std::fs::create_dir_all(&self.root).map_err(log_error)?;
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.path(session, generation))
            .map_err(log_error)?;
        let position = u64::try_from(committed_end)
            .map_err(|_| TalosError::internal("Turn log offset is invalid."))?;
        let file_end = file.metadata().map_err(log_error)?.len();
        if file_end < position {
            return Err(TalosError::internal(
                "Turn log is shorter than its committed index.",
            ));
        }
        if file_end > position {
            file.set_len(position).map_err(log_error)?;
        }
        file.seek(SeekFrom::Start(position)).map_err(log_error)?;
        let mut writer = BufWriter::new(file);
        let mut offset = committed_end;
        let mut ranges = Vec::with_capacity(records.len());
        for record in records {
            let bytes = record.len() as i64;
            writer.write_all(record).map_err(log_error)?;
            writer.write_all(b"\n").map_err(log_error)?;
            ranges.push(RecordRange { offset, bytes });
            offset += bytes + 1;
        }
        writer.flush().map_err(log_error)?;
        writer.get_ref().sync_all().map_err(log_error)?;
        if committed_end == 0 {
            sync_directory(&self.root)?;
            let parent = self
                .root
                .parent()
                .filter(|path| !path.as_os_str().is_empty());
            sync_directory(parent.unwrap_or_else(|| Path::new(".")))?;
        }
        Ok(ranges)
    }

    pub(super) fn read<T: DeserializeOwned>(
        &self,
        session: &str,
        generation: u64,
        ranges: &[RecordRange],
    ) -> TalosResult<Vec<T>> {
        if ranges.is_empty() {
            return Ok(Vec::new());
        }
        let mut file = File::open(self.path(session, generation)).map_err(log_error)?;
        let length = file.metadata().map_err(log_error)?.len();
        let mut buffer = Vec::new();
        let mut values = Vec::with_capacity(ranges.len());
        for range in ranges {
            let offset = u64::try_from(range.offset)
                .map_err(|_| TalosError::internal("Turn log offset is invalid."))?;
            let bytes = usize::try_from(range.bytes)
                .map_err(|_| TalosError::internal("Turn log record length is invalid."))?;
            if bytes as u64 > length.saturating_sub(offset) {
                return Err(TalosError::internal(
                    "Execution Turn range exceeds the retained log.",
                ));
            }
            file.seek(SeekFrom::Start(offset)).map_err(log_error)?;
            buffer.resize(bytes, 0);
            file.read_exact(&mut buffer).map_err(log_error)?;
            require_newline(&mut file)?;
            values.push(serde_json::from_slice(&buffer).map_err(|error| {
                TalosError::internal_with_source("Decode Turn log record.", error)
            })?);
        }
        Ok(values)
    }

    fn copy_prefix(
        &self,
        source: &str,
        generation: u64,
        events: &[RecordRange],
        anchors: &[RecordRange],
        target: &str,
    ) -> TalosResult<(Vec<RecordRange>, Vec<RecordRange>)> {
        let mut source_file = File::open(self.path(source, generation)).map_err(log_error)?;
        let source_end = source_file.metadata().map_err(log_error)?.len();
        let final_path = self.path(target, 0);
        let staged_path = final_path.with_extension("forking");
        let file = File::create(&staged_path).map_err(log_error)?;
        let result = (|| {
            let mut child = BufWriter::new(file);
            let mut input = Vec::new();
            let mut output = Vec::new();
            let mut target_offset = 0;
            let mut copied_events = Vec::with_capacity(events.len());
            for range in events {
                let bytes = usize::try_from(range.bytes).map_err(|_| invalid_range())?;
                if bytes > agent_protocol::MAX_EXECUTION_EVENT_BYTES {
                    return Err(invalid_range());
                }
                source_file
                    .seek(SeekFrom::Start(
                        u64::try_from(range.offset).map_err(|_| invalid_range())?,
                    ))
                    .map_err(log_error)?;
                input.resize(bytes, 0);
                source_file.read_exact(&mut input).map_err(log_error)?;
                require_newline(&mut source_file)?;
                let mut event: talos_agent_api::AgentEvent = serde_json::from_slice(&input)
                    .map_err(|error| {
                        TalosError::internal_with_source("Decode source Fork record.", error)
                    })?;
                if event.identity.session_id != source {
                    return Err(TalosError::internal(
                        "Fork record belongs to another Session.",
                    ));
                }
                event.identity.session_id = target.into();
                output.clear();
                serde_json::to_writer(&mut output, &event).map_err(|error| {
                    TalosError::internal_with_source("Encode child Fork record.", error)
                })?;
                if output.len() > agent_protocol::MAX_EXECUTION_EVENT_BYTES {
                    return Err(invalid_range());
                }
                child.write_all(&output).map_err(log_error)?;
                child.write_all(b"\n").map_err(log_error)?;
                let range = RecordRange {
                    offset: target_offset,
                    bytes: output.len() as i64,
                };
                target_offset = range.end();
                copied_events.push(range);
            }
            let mut copied_anchors = Vec::with_capacity(anchors.len());
            for range in anchors {
                let offset = u64::try_from(range.offset).map_err(|_| invalid_range())?;
                let bytes = u64::try_from(range.bytes).map_err(|_| invalid_range())?;
                if bytes > source_end.saturating_sub(offset) {
                    return Err(invalid_range());
                }
                source_file
                    .seek(SeekFrom::Start(offset))
                    .map_err(log_error)?;
                if std::io::copy(&mut (&mut source_file).take(bytes), &mut child)
                    .map_err(log_error)?
                    != bytes
                {
                    return Err(invalid_range());
                }
                require_newline(&mut source_file)?;
                child.write_all(b"\n").map_err(log_error)?;
                let range = RecordRange {
                    offset: target_offset,
                    bytes: range.bytes,
                };
                target_offset = range.end();
                copied_anchors.push(range);
            }
            child.flush().map_err(log_error)?;
            child.get_ref().sync_all().map_err(log_error)?;
            drop(child);
            std::fs::rename(&staged_path, final_path).map_err(log_error)?;
            sync_directory(&self.root)?;
            Ok((copied_events, copied_anchors))
        })();
        result.map_err(
            |error: TalosError| match std::fs::remove_file(&staged_path) {
                Ok(()) => error,
                Err(cleanup) if cleanup.kind() == std::io::ErrorKind::NotFound => error,
                Err(cleanup) => error.context(format!("Remove incomplete Fork file: {cleanup}")),
            },
        )
    }

    fn recover(&self, sessions: Vec<(String, i64, i64)>) -> TalosResult<()> {
        let mut retained: HashMap<_, _> = sessions
            .into_iter()
            .map(|(id, generation, end)| (self.path(&id, generation as u64), end as u64))
            .collect();
        let entries = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && retained.is_empty() => {
                return Ok(())
            }
            Err(error) => return Err(log_error(error)),
        };
        let mut removed = false;
        for entry in entries {
            let path = entry.map_err(log_error)?.path();
            if let Some(end) = retained.remove(&path) {
                let file = OpenOptions::new()
                    .write(true)
                    .open(&path)
                    .map_err(log_error)?;
                let length = file.metadata().map_err(log_error)?.len();
                if length < end {
                    return Err(invalid_range());
                }
                if length > end {
                    file.set_len(end).map_err(log_error)?;
                    file.sync_all().map_err(log_error)?;
                }
            } else if is_turn_log_path(&path) {
                std::fs::remove_file(path).map_err(log_error)?;
                removed = true;
            }
        }
        if !retained.is_empty() {
            return Err(TalosError::internal(
                "A committed execution Turn log is missing.",
            ));
        }
        if removed {
            sync_directory(&self.root)?;
        }
        Ok(())
    }

    pub(super) fn remove(&self, session: &str, generation: u64) -> TalosResult<()> {
        match std::fs::remove_file(self.path(session, generation)) {
            Ok(()) => sync_directory(&self.root),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if self.root.try_exists().map_err(log_error)? {
                    sync_directory(&self.root)?;
                }
                Ok(())
            }
            Err(error) => Err(log_error(error)),
        }
    }
}

fn sync_directory(path: &Path) -> TalosResult<()> {
    #[cfg(unix)]
    File::open(path)
        .and_then(|file| file.sync_all())
        .map_err(log_error)?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn require_newline(file: &mut File) -> TalosResult<()> {
    let mut delimiter = [0];
    file.read_exact(&mut delimiter).map_err(log_error)?;
    if delimiter != *b"\n" {
        return Err(invalid_range());
    }
    Ok(())
}

fn is_turn_log_path(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|value| value.to_str()),
        Some("jsonl" | "forking")
    ) && path
        .file_stem()
        .and_then(|value| value.to_str())
        .and_then(|value| value.split_once('-'))
        .is_some_and(|(id, generation)| {
            id.len() == 64
                && id.bytes().all(|byte| byte.is_ascii_hexdigit())
                && generation.parse::<u64>().is_ok()
        })
}

fn invalid_range() -> TalosError {
    TalosError::internal("Execution Turn log has an invalid record range.")
}

fn log_error(error: std::io::Error) -> TalosError {
    TalosError::internal_with_source("Access execution Turn log.", error)
}

#[cfg(test)]
#[path = "turn_tests.rs"]
mod tests;
