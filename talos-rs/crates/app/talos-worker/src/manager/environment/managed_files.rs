//! Bridge sequential SubmitRequest frames to one bounded Manager upload stream.
use super::*;
use crate::manager::files::FileService;
use bytes::Bytes;
use std::{collections::HashMap, sync::Mutex, time::Duration};
use tokio::sync::mpsc;

pub(super) async fn read(
    files: &FileService,
    actor: &Actor,
    range: ManagedFileRange,
) -> TalosResult<ManagedFileBytes> {
    let end = range.offset.checked_add(range.limit).ok_or_else(invalid)?;
    let content = files
        .read_preview_range(actor, &range.file_id, range.offset..end)
        .await?;
    if range.attachment
        && content.file.size_bytes
            > files
                .limits()
                .max_turn_file_bytes
                .min(files.limits().max_upload_bytes)
    {
        return Err(TalosError::new(
            ErrorCode::AttachmentLimitExceeded,
            "File exceeds the attachment byte limit.",
        ));
    }
    Ok(ManagedFileBytes {
        file: content.file,
        data: content.bytes,
    })
}

fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Invalid or expired file transfer.",
    )
}

#[derive(Default)]
pub(in crate::manager) struct Uploads(Mutex<HashMap<String, Arc<Upload>>>);

struct Upload {
    owner: String,
    stream: tokio::sync::Mutex<State>,
}

struct State {
    offset: u64,
    sender: mpsc::Sender<Option<Bytes>>,
    result: tokio::task::JoinHandle<TalosResult<FileUploadResponse>>,
}

impl Uploads {
    pub(super) fn begin(
        &self,
        files: Arc<FileService>,
        actor: Actor,
        request: FileUploadRequest,
    ) -> TalosResult<ManagedFileTicket> {
        let mut pending = self.0.lock().expect("upload map");
        pending.retain(|_, upload| {
            upload
                .stream
                .try_lock()
                .map_or(true, |s| !s.result.is_finished())
        });
        if pending.len() >= 64 {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Too many active uploads.",
            ));
        }
        let upload_id = uuid::Uuid::new_v4().to_string();
        let owner = actor.user_id.clone();
        let (sender, receiver) = mpsc::channel(1);
        // Only an explicit finish is EOF. Dropped callers and idle streams are
        // errors, so FileService removes the partial object and its record.
        let body = futures_util::stream::unfold(receiver, |mut receiver| async move {
            match tokio::time::timeout(Duration::from_secs(60), receiver.recv()).await {
                Ok(Some(Some(chunk))) => Some((Ok(chunk), receiver)),
                Ok(Some(None)) => None,
                _ => Some((Err(std::io::ErrorKind::UnexpectedEof.into()), receiver)),
            }
        });
        let result =
            tokio::spawn(async move { files.upload(&actor, request, Box::pin(body)).await });
        pending.insert(
            upload_id.clone(),
            Arc::new(Upload {
                owner,
                stream: tokio::sync::Mutex::new(State {
                    offset: 0,
                    sender,
                    result,
                }),
            }),
        );
        Ok(ManagedFileTicket { upload_id })
    }

    fn get(&self, actor: &Actor, id: &str, take: bool) -> TalosResult<Arc<Upload>> {
        let mut pending = self.0.lock().expect("upload map");
        let upload = pending
            .get(id)
            .filter(|u| u.owner == actor.user_id)
            .cloned()
            .ok_or_else(invalid)?;
        if take {
            pending.remove(id);
        }
        Ok(upload)
    }

    pub(super) async fn write(&self, actor: &Actor, chunk: ManagedFileChunk) -> TalosResult<()> {
        let upload = self.get(actor, &chunk.upload_id, false)?;
        let mut state = upload.stream.lock().await;
        if chunk.offset != state.offset
            || chunk.data.is_empty()
            || chunk.data.len() > FILE_CHUNK_BYTES
        {
            return Err(invalid());
        }
        let size = chunk.data.len() as u64;
        if state.sender.send(Some(chunk.data)).await.is_err() {
            self.get(actor, &chunk.upload_id, true)?;
            return (&mut state.result)
                .await
                .map_err(|_| invalid())?
                .map(|_| ());
        }
        state.offset += size;
        Ok(())
    }

    pub(super) async fn finish(
        &self,
        actor: &Actor,
        finish: ManagedFileFinish,
    ) -> TalosResult<ManagedFileFinished> {
        let upload = self.get(actor, &finish.upload_id, true)?;
        let mut state = upload.stream.lock().await;
        if finish.abort {
            return Ok(ManagedFileFinished { file: None });
        }
        if state.offset != finish.size {
            return Err(invalid());
        }
        let _ = state.sender.send(None).await;
        let response = (&mut state.result).await.map_err(|_| invalid())??;
        Ok(ManagedFileFinished {
            file: Some(response.file),
        })
    }
}
