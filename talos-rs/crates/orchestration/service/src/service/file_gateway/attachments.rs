use super::*;
use agent_protocol::{AgentFuture, AttachmentReader, ResolvedAttachment, TurnFileScope};

impl FileGateway {
    pub async fn read_attachments_from(
        &self,
        _source_node_id: &str,
        _scope: &TurnFileScope,
        ids: &[String],
    ) -> TalosResult<Vec<ResolvedAttachment>> {
        FileService::validate_attachment_ids(&self.limits, ids)?;
        Err(TalosError::new(
            ErrorCode::ResourceNotFound,
            "File unavailable.",
        ))
    }
}

impl AttachmentReader for FileGateway {
    fn read_from<'a>(
        &'a self,
        source_node_id: &'a str,
        scope: &'a TurnFileScope,
        ids: &'a [String],
    ) -> AgentFuture<'a, TalosResult<Vec<ResolvedAttachment>>> {
        Box::pin(self.read_attachments_from(source_node_id, scope, ids))
    }
    fn read<'a>(
        &'a self,
        scope: &'a TurnFileScope,
        ids: &'a [String],
    ) -> AgentFuture<'a, TalosResult<Vec<ResolvedAttachment>>> {
        Box::pin(self.read_attachments_from("embedded", scope, ids))
    }
}
