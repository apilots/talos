use bytes::Bytes;

use crate::{Attachment, AttachmentKind, ChatMessage, ChatRequest};

pub(super) fn attachment_request(model: &str) -> ChatRequest {
    let message = ChatMessage::user_with_attachments(
        "inspect",
        vec![
            Attachment {
                file_id: Some("local-observation-id".into()),
                kind: AttachmentKind::Image,
                filename: "pixel.png".to_string(),
                media_type: "image/png".to_string(),
                bytes: Bytes::from_static(&[1, 2, 3]),
            },
            Attachment {
                file_id: Some("local-observation-id".into()),
                kind: AttachmentKind::File,
                filename: "note.pdf".to_string(),
                media_type: "application/pdf".to_string(),
                bytes: Bytes::from_static(&[4, 5, 6]),
            },
        ],
    )
    .expect("attachments should be valid");
    ChatRequest::builder()
        .model(model)
        .messages(vec![message])
        .build()
}
