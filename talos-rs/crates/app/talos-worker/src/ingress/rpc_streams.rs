use super::*;

async fn first_frame<T>(inbound: &mut RpcStream<T>) -> Result<T, Status> {
    inbound.next().await.transpose()?.ok_or_else(|| {
        status_from_error(TalosError::new(
            ErrorCode::InvalidRequest,
            "missing Agent request",
        ))
    })
}

impl AgentHarnessRpcAdapter {
    pub(super) fn serve_run(
        &self,
        commit: CommitFuture,
        lease: Lease,
        execution: TalosResult<AgentRunExecution>,
    ) -> Response<RpcStream<pb::RunResponse>> {
        let (tx, rx) = mpsc::channel(32);
        tokio::spawn(async move {
            let mut execution = match execution {
                Ok(value) => value,
                Err(error) => {
                    let _ = tx.send(Ok(run_failure(error))).await;
                    return;
                }
            };
            let admission = match harness_pb::encode_admission_events(execution.admission.events) {
                Ok(events) => events,
                Err(error) => {
                    let _ = tx.send(Ok(run_failure(error))).await;
                    return;
                }
            };
            if lease
                .send(
                    &tx,
                    Ok(pb::RunResponse {
                        result: Some(pb::run_response::Result::Admission(Box::new(admission))),
                    }),
                )
                .await
                .is_err()
            {
                return;
            }
            if let Err(error) = commit.await {
                let _ = lease.send(&tx, Ok(run_failure(error))).await;
                return;
            }
            let consumed = tokio::select! {
                biased;
                _ = lease.ended() => return,
                result = execution.admission.permit.consume() => result,
            };
            if let Err(error) = consumed {
                let _ = lease.send(&tx, Ok(run_failure(error))).await;
                return;
            }
            if lease
                .send(
                    &tx,
                    Ok(pb::RunResponse {
                        result: Some(pb::run_response::Result::Accepted(Box::new(pb::Empty {}))),
                    }),
                )
                .await
                .is_err()
            {
                return;
            }
            while let Some(event) = tokio::select! {
                biased;
                _ = lease.ended() => return,
                _ = tx.closed() => return,
                event = execution.events.recv() => event,
            } {
                let frame = harness_pb::encode_event(event).map(|event| pb::RunResponse {
                    result: Some(pb::run_response::Result::Progress(Box::new(event))),
                });
                match frame {
                    Ok(frame) => {
                        if lease.send(&tx, Ok(frame)).await.is_err() {
                            return;
                        }
                    }
                    Err(error) => {
                        let _ = lease.send(&tx, Ok(run_failure(error))).await;
                        return;
                    }
                }
            }
            let result = execution.settlement.recv().await.and_then(|settlement| {
                if let agent_protocol::AgentRunSettlement::Finished {
                    result: Err(error), ..
                } = &settlement
                {
                    talos_logging::report_error(error);
                }
                harness_pb::encode_settlement(settlement)
            });
            let frame = match result {
                Ok(value) => pb::RunResponse {
                    result: Some(pb::run_response::Result::Settlement(Box::new(value))),
                },
                Err(error) => run_failure(error),
            };
            let _ = lease.send(&tx, Ok(frame)).await;
        });
        Response::new(Box::pin(ReceiverStream::new(rx)))
    }

    pub(super) async fn serve_start(
        &self,
        request: RpcStream<pb::StartRequest>,
    ) -> Result<Response<RpcStream<pb::RunResponse>>, Status> {
        let mut inbound = request;
        let first = first_frame(&mut inbound).await?;
        let auth = node_pb::decode_auth(first.auth).map_err(status_from_error)?;
        let lease = self.execution.authorize(&auth).map_err(status_from_error)?;
        let Some(pb::start_params::Body::Run(params)) = first.params.and_then(|value| value.body)
        else {
            return Err(status_from_error(TalosError::new(
                ErrorCode::InvalidRequest,
                "missing run params",
            )));
        };
        let params = harness_pb::decode_run_params(
            *params,
            &self
                .execution
                .config
                .read()
                .expect("Worker config lock poisoned"),
        )
        .map_err(status_from_error)?;
        let callback = first.caller.as_ref();
        let coordinator = self
            .coordinator_id(callback, &params.context.session)
            .map_err(status_from_error)?;
        let execution = self
            .execution
            .admit_start(&auth, params, coordinator, None, |auth, session| {
                self.bind_resources(auth, session, callback)
            })
            .await
            .map_err(status_from_error)?;
        let commit = Box::pin(read_commit(
            inbound,
            start_commit,
            self.clone(),
            lease.clone(),
        ));
        Ok(self.serve_run(commit, lease, execution))
    }

    pub(super) async fn serve_compact_session(
        &self,
        request: RpcStream<pb::CompactSessionRequest>,
    ) -> Result<Response<RpcStream<pb::RunResponse>>, Status> {
        let mut inbound = request;
        let first = first_frame(&mut inbound).await?;
        let auth = node_pb::decode_auth(first.auth).map_err(status_from_error)?;
        let lease = self.execution.authorize(&auth).map_err(status_from_error)?;
        let Some(pb::compact_session_params::Body::Context(context)) =
            first.params.and_then(|value| value.body)
        else {
            return Err(status_from_error(TalosError::new(
                ErrorCode::InvalidRequest,
                "missing compaction context",
            )));
        };
        let context = harness_pb::decode_context(
            Some(*context),
            &self
                .execution
                .config
                .read()
                .expect("Worker config lock poisoned"),
        )
        .map_err(status_from_error)?;
        let callback = first.caller.as_ref();
        let coordinator = self
            .coordinator_id(callback, &context.session)
            .map_err(status_from_error)?;
        let execution = self
            .execution
            .admit_compact(&auth, context, coordinator, |auth, session| {
                self.bind_resources(auth, session, callback)
            })
            .await
            .map_err(status_from_error)?;
        let commit = Box::pin(read_commit(
            inbound,
            compact_commit,
            self.clone(),
            lease.clone(),
        ));
        Ok(self.serve_run(commit, lease, execution))
    }

    pub(super) async fn serve_submit_input(
        &self,
        request: RpcStream<pb::SubmitInputRequest>,
    ) -> Result<Response<RpcStream<pb::InputResponse>>, Status> {
        let mut inbound = request;
        let first = first_frame(&mut inbound).await?;
        let auth = node_pb::decode_auth(first.auth).map_err(status_from_error)?;
        let lease = self.execution.authorize(&auth).map_err(status_from_error)?;
        let Some(pb::submit_input_params::Body::Input(params)) =
            first.params.and_then(|value| value.body)
        else {
            return Err(status_from_error(TalosError::new(
                ErrorCode::InvalidRequest,
                "missing input params",
            )));
        };
        let params = harness_pb::decode_input_params(*params).map_err(status_from_error)?;
        let peer = first
            .caller
            .as_ref()
            .map(|caller| caller.coordinator_id.as_str());
        let admission = self
            .execution
            .admit_input(&auth, params, peer)
            .await
            .map_err(status_from_error)?;
        let (tx, rx) = mpsc::channel(4);
        let adapter = self.clone();
        tokio::spawn(async move {
            let admission = match admission {
                Ok(value) => value,
                Err(error) => {
                    let _ = tx.send(Ok(input_failure(error))).await;
                    return;
                }
            };
            let events = match harness_pb::encode_admission_events(admission.events) {
                Ok(value) => value,
                Err(error) => {
                    let _ = tx.send(Ok(input_failure(error))).await;
                    return;
                }
            };
            if tx
                .send(Ok(pb::InputResponse {
                    result: Some(pb::input_response::Result::Admission(events)),
                }))
                .await
                .is_err()
            {
                return;
            }
            let commit = read_commit(inbound, input_commit, adapter, lease.clone()).await;
            if let Err(error) = commit {
                let _ = tx.send(Ok(input_failure(error))).await;
                return;
            }
            let accepted = tokio::select! {
                biased;
                _ = lease.ended() => return,
                _ = tx.closed() => return,
                result = admission.permit.consume() => result,
            };
            let frame = match accepted {
                Ok(()) => pb::InputResponse {
                    result: Some(pb::input_response::Result::Accepted(pb::Empty {})),
                },
                Err(error) => input_failure(error),
            };
            let _ = tx.send(Ok(frame)).await;
        });
        Ok(Response::new(Box::pin(ReceiverStream::new(rx))))
    }
}
