//! Bridge sequential SubmitRequest frames to one bounded Manager upload stream.
use super::*;
use crate::worker::manager::files::FileService;
use bytes::Bytes;
use futures_util::future::{BoxFuture, FutureExt, Shared};
use std::{collections::HashMap, sync::Mutex, time::Duration};
use tokio::sync::{mpsc, oneshot};

tokio::task_local! {
    // The RPC carrier may disconnect without revoking the Computer lease.
    pub(crate) static UPLOAD_END: Shared<BoxFuture<'static, ()>>;
}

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
pub(in crate::worker::manager) struct Uploads(Mutex<HashMap<String, Arc<Upload>>>);

struct Upload {
    owner: String,
    stream: tokio::sync::Mutex<State>,
}

struct State {
    offset: u64,
    sender: Option<mpsc::Sender<Option<Bytes>>>,
    result: tokio::task::JoinHandle<TalosResult<FileUploadResponse>>,
}

impl Uploads {
    pub(super) async fn begin(
        &self,
        files: Arc<FileService>,
        actor: Actor,
        request: FileUploadRequest,
    ) -> TalosResult<ManagedFileTicket> {
        let upload_id = uuid::Uuid::new_v4().to_string();
        let owner = actor.user_id.clone();
        let (sender, receiver) = mpsc::channel(1);
        // Only an explicit finish is EOF. Dropped callers and idle streams are
        // errors, so FileService removes the partial object and its record.
        let (ready, admitted) = oneshot::channel();
        let ended = UPLOAD_END
            .try_with(Clone::clone)
            .unwrap_or_else(|_| futures_util::future::pending().boxed().shared());
        let body = futures_util::stream::unfold(
            (receiver, Some(ready), ended),
            |(mut receiver, ready, mut ended)| async move {
                // FileService polls the body only after it has created the record and writer.
                if let Some(ready) = ready {
                    let _ = ready.send(());
                }
                let chunk = tokio::select! {
                    biased;
                    _ = &mut ended => None,
                    chunk = tokio::time::timeout(Duration::from_secs(60), receiver.recv()) => chunk.ok().flatten(),
                };
                let data = match chunk {
                    Some(Some(chunk)) => Ok(chunk),
                    Some(None) => return None,
                    None => Err(std::io::ErrorKind::UnexpectedEof.into()),
                };
                Some((data, (receiver, None, ended)))
            },
        );
        let upload = {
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
            let result =
                tokio::spawn(async move { files.upload(&actor, request, Box::pin(body)).await });
            let upload = Arc::new(Upload {
                owner,
                stream: tokio::sync::Mutex::new(State {
                    offset: 0,
                    sender: None,
                    result,
                }),
            });
            pending.insert(upload_id.clone(), upload.clone());
            upload
        };
        // Keep the only sender on this stack until admission. Cancelling begin
        // then closes the stream even while the storage writer is still opening.
        if admitted.await.is_err() {
            self.0.lock().expect("upload map").remove(&upload_id);
            let mut state = upload.stream.lock().await;
            (&mut state.result).await.map_err(|_| invalid())??;
            return Err(invalid());
        }
        upload.stream.lock().await.sender = Some(sender);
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
        if state
            .sender
            .as_ref()
            .ok_or_else(invalid)?
            .send(Some(chunk.data))
            .await
            .is_err()
        {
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
        let sender = state.sender.take().ok_or_else(invalid)?;
        if finish.abort || state.offset != finish.size {
            drop(sender);
            // EOF without a commit intentionally makes FileService fail and clean up.
            let _ = tokio::time::timeout(Duration::from_secs(10), &mut state.result)
                .await
                .map_err(|_| TalosError::new(ErrorCode::Timeout, "Upload cleanup timed out."))?
                .map_err(|_| invalid())?;
            return if finish.abort {
                Ok(ManagedFileFinished { file: None })
            } else {
                Err(invalid())
            };
        }
        let _ = sender.send(None).await;
        let response = (&mut state.result).await.map_err(|_| invalid())??;
        Ok(ManagedFileFinished {
            file: Some(response.file),
        })
    }
}
