//! Lazy SDK connection ownership and safe idle release for a single Session.

use super::*;

impl AcpSession {
    pub(crate) fn work(&self) -> crate::connection::SessionWork {
        self.work.read().unwrap().clone()
    }

    pub(super) fn prewarm_enabled(&self) -> bool {
        if !self.provider.supports_prewarm {
            return false;
        }
        if self
            .cache_policy
            .as_ref()
            .is_some_and(|read| read().prewarm_ttl_secs == 0)
        {
            self.provider
                .prewarm
                .discard_workspace(&self.context.workspace);
            return false;
        }
        true
    }

    pub(crate) fn matches_binding(
        &self,
        provider: &Arc<ProviderInner>,
        key: &AcpBindingKey,
        root: &std::path::Path,
    ) -> bool {
        Arc::ptr_eq(&self.provider, provider)
            && self.binding_key == *key
            && self.context.workspace.root == root
    }

    pub(super) async fn handle(&self) -> AgentResult<Handle> {
        let mut slot = self.connection.lock().await;
        if let Some(handle) = slot
            .as_ref()
            .and_then(crate::connection::Connection::handle)
        {
            return Ok(handle);
        }
        if let Some(previous) = slot.take() {
            // The failed operation already surfaced the transport failure.
            let _ = previous.shutdown().await;
        }
        let connection = self
            .provider
            .connect(
                self.concurrent_prompts,
                Some((&self.control, self.context.session_kind)),
            )
            .await?;
        slot.insert(connection)
            .handle()
            .ok_or_else(crate::connection::disconnected)
    }

    pub(crate) async fn existing_handle(&self) -> Option<Handle> {
        self.connection
            .lock()
            .await
            .as_ref()
            .and_then(crate::connection::Connection::handle)
    }

    pub(super) fn process_idle_since(&self) -> Option<tokio::time::Instant> {
        let _exclusive = self.inspection.try_write().ok()?;
        let mut state = self.live.try_lock().ok()?;
        state.take_if(LiveSession::idle_close_completed);
        if let Some(live) = state.as_ref() {
            if !live.reclaimable() {
                return None;
            }
            return self.work().lock().unwrap().idle_since;
        }
        self.connection
            .try_lock()
            .ok()?
            .as_mut()?
            .unattached_since()
    }

    pub(super) async fn release_idle_process(
        &self,
        since: tokio::time::Instant,
    ) -> AgentResult<()> {
        let Ok(_exclusive) = self.inspection.try_write() else {
            return Ok(());
        };
        let Ok(mut state) = self.live.try_lock() else {
            return Ok(());
        };
        let Ok(mut slot) = self.connection.try_lock() else {
            return Ok(());
        };
        let Some(connection) = slot.as_mut() else {
            return Ok(());
        };
        let work = self.work();
        if let Some(live) = state.as_mut() {
            if !live.reclaimable()
                || !connection
                    .handle()
                    .is_some_and(|handle| handle.owns_work(&live.binding.session_id, &work))
            {
                return Ok(());
            }
            // Queue close under the work snapshot lock. Unlike explicit close,
            // automatic reclamation must never send a terminal cancellation.
            let Some(mut response) = live.native.session.begin_idle_close(&work, since)? else {
                return Ok(());
            };
            match tokio::time::timeout(std::time::Duration::from_secs(3), &mut response).await {
                Ok(Ok(Ok(()))) => {}
                Ok(reply) => {
                    work.lock().unwrap().idle_since = None;
                    return reply.unwrap_or_else(|_| Err(crate::connection::disconnected()));
                }
                Err(_) => {
                    let error =
                        TalosError::new(ErrorCode::Timeout, "ACP idle Session close timed out");
                    // New work must survive a timeout. Keep its attachment and
                    // fence new prompts until the delayed close reply arrives.
                    if work.lock().unwrap().idle_since != Some(since) {
                        live.idle_close = Some(response);
                        return Err(error);
                    }
                    talos_logging::report_error(&error);
                }
            }
            state.take();
        } else if connection.unattached_since() != Some(since) {
            return Ok(());
        }
        slot.take().expect("checked connection").shutdown().await
    }
}

impl LiveSession {
    pub(super) fn idle_close_completed(&mut self) -> bool {
        use tokio::sync::oneshot::error::TryRecvError;
        let Some(reply) = &mut self.idle_close else {
            return false;
        };
        match reply.try_recv() {
            Err(TryRecvError::Empty) => false,
            Ok(Err(error)) => {
                self.idle_close = None;
                talos_logging::report_error(&error);
                false
            }
            Ok(Ok(())) | Err(TryRecvError::Closed) => true,
        }
    }

    fn reclaimable(&self) -> bool {
        let capabilities = self.connection.capabilities();
        self.idle_close.is_none()
            && self.foreground.is_none()
            && self.pending.is_none()
            && self.prompt.is_idle()
            && !self.native.disconnected()
            && !self.connection.disconnected()
            && capabilities.background_work
            && capabilities.native_history
    }
}
