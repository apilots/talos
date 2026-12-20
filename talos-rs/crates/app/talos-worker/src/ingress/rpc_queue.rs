//! Bind Session commands to the authenticated coordinator without retaining the Worker.
use super::*;

impl AgentHarnessRpcAdapter {
    pub(super) async fn serve_delivery(
        &self,
        request: pb::SessionDeliveryRequest,
    ) -> TalosResult<agent_protocol::DeliveryReply> {
        use agent_protocol::DeliveryScope;
        use pb::session_delivery_request::Scope;
        let auth = node_pb::decode_auth(request.auth)?;
        self.execution.authorize(&auth)?;
        let (scope, peer) = match request.scope.ok_or_else(invalid_request)? {
            Scope::Saved(session) => {
                let session = harness_pb::decode_session_context(
                    Some(*session),
                    &self.execution.config.read().expect("Worker config lock"),
                )?;
                let caller = request.caller.ok_or_else(invalid_request)?;
                if caller.turn_id.is_some() || caller.project_id.is_some() {
                    return Err(invalid_request());
                }
                let peer = self.coordinator_id(Some(&caller), &session)?.to_owned();
                (DeliveryScope::Saved(Box::new(session)), peer)
            }
            Scope::Prepared(context) => {
                let (context, peer, _) = self.session_command(Some(*context), request.caller)?;
                (DeliveryScope::Prepared(Box::new(context)), peer)
            }
        };
        let command = agent_protocol::generated_pb_codecs::decode_delivery_command(
            request.command.ok_or_else(invalid_request)?,
        )?;
        self.execution
            .session_delivery(&auth, scope, &peer, &request.owner, command)
            .await
    }

    pub(super) async fn serve_queue(
        &self,
        request: pb::MessageQueueRequest,
    ) -> TalosResult<agent_protocol::QueueReply> {
        let auth = node_pb::decode_auth(request.auth)?;
        self.execution.authorize(&auth)?;
        let (context, peer, bind) = self.session_command(request.context, request.caller)?;
        let command = agent_protocol::generated_pb_codecs::decode_queue_command(
            request.command.ok_or_else(invalid_request)?,
        )?;
        self.execution
            .message_queue(&auth, context, &peer, command, bind)
            .await
    }

    pub(super) async fn serve_automation(
        &self,
        request: pb::AutomationRequest,
    ) -> TalosResult<agent_protocol::WorkerAutomationReply> {
        let auth = node_pb::decode_auth(request.auth)?;
        let lease = self.execution.authorize(&auth)?;
        let command = agent_protocol::generated_pb_codecs::decode_worker_automation_command(
            request.command.ok_or_else(invalid_request)?,
        )?;
        if command.owner.is_empty() || lease.account().is_some_and(|owner| owner != command.owner) {
            return Err(TalosError::authorization_denied());
        }
        let (context, peer, bind) = self.session_command(request.context, request.caller)?;
        self.execution
            .automation(&auth, context, &peer, bind, command)
            .await
    }

    fn session_command(
        &self,
        context: Option<pb::AgentContext>,
        caller: Option<pb::CoordinatorCallContext>,
    ) -> TalosResult<(agent_protocol::AgentContext, String, QueueResourceBinder)> {
        let context = harness_pb::decode_queue_context(
            context.ok_or_else(invalid_request)?,
            &self
                .execution
                .config
                .read()
                .expect("Worker config lock poisoned"),
        )?;
        let caller = caller.ok_or_else(invalid_request)?;
        let peer = self.coordinator_id(Some(&caller), &context.session)?;
        if caller.project_id != context.project_id || caller.turn_id.is_some() {
            return Err(invalid_request());
        }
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
        Ok((context, peer, bind))
    }
}
