//! Bind queued work to the authenticated coordinator without retaining the Worker.
use super::*;

impl AgentHarnessRpcAdapter {
    pub(super) async fn serve_queue(
        &self,
        request: pb::MessageQueueRequest,
    ) -> TalosResult<agent_protocol::QueueReply> {
        let auth = node_pb::decode_auth(request.auth)?;
        self.execution.authorize(&auth)?;
        let context = harness_pb::decode_queue_context(
            request.context.ok_or_else(invalid_request)?,
            &self
                .execution
                .config
                .read()
                .expect("Worker config lock poisoned"),
        )?;
        let caller = request.caller.ok_or_else(invalid_request)?;
        let peer = self.coordinator_id(Some(&caller), &context.session)?;
        if caller.project_id != context.project_id || caller.turn_id.is_some() {
            return Err(invalid_request());
        }
        let command = agent_protocol::generated_pb_codecs::decode_queue_command(
            request.command.ok_or_else(invalid_request)?,
        )?;
        let binder = self.resource_binder.clone();
        let peer = peer.to_owned();
        let bind: QueueResourceBinder = Arc::new(move |auth, session, turn_id| {
            if let Some(binder) = &binder {
                let mut caller = caller.clone();
                caller.turn_id = Some(turn_id.to_owned());
                return binder(auth, session, Some(&caller));
            }
            Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) })
        });
        self.execution
            .message_queue(&auth, context, &peer, command, bind)
            .await
    }
}
