use std::sync::{Arc, Mutex};

use crate::{ServiceResult, TalosService};
use talos_config::DreamMemoryMaintenanceConfig;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::session::{SessionPageCursor, SessionQuery};

/// Result of one bounded global Dream Memory maintenance run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DreamMemoryMaintenanceReport {
    pub processed_sessions: u64,
    pub failed_sessions: u64,
}

/// Selects bounded Sessions and delegates formation to their concrete Provider.
#[derive(Clone)]
pub struct DreamMemoryMaintenance {
    service: Arc<TalosService>,
    config: DreamMemoryMaintenanceConfig,
    memory: Option<crate::workspace::MemoryService>,
    // Resume bounded scans across scheduler invocations. Dream progress lives in the execution store.
    after: Arc<Mutex<Option<SessionPageCursor>>>,
}

impl DreamMemoryMaintenance {
    pub fn new(service: Arc<TalosService>, config: DreamMemoryMaintenanceConfig) -> Self {
        Self {
            service,
            config,
            memory: None,
            after: Arc::default(),
        }
    }

    #[must_use]
    pub fn with_memory_service(mut self, memory: crate::workspace::MemoryService) -> Self {
        self.memory = Some(memory);
        self
    }

    pub async fn run(&self) -> TalosResult<DreamMemoryMaintenanceReport> {
        let mut sessions = Vec::new();
        let mut report = DreamMemoryMaintenanceReport::default();
        let mut after = self.after.lock().expect("Dream scan cursor").clone();
        for _ in 0..self.config.max_batches {
            let mut records = self
                .service
                .sessions
                .session_store
                .list_session_records(&SessionQuery {
                    exclude_read_only: true,
                    limit: Some(self.config.batch_size.saturating_add(1)),
                    after,
                    ..SessionQuery::default()
                })
                .await?;
            let more = records.len() > self.config.batch_size;
            records.truncate(self.config.batch_size);
            after = records
                .last()
                .filter(|_| more)
                .map(|record| SessionPageCursor {
                    timestamp: record.created_at,
                    session_id: record.id.clone(),
                });
            for record in records {
                if record.provider_kind != talos_types::AgentProviderKind::Kernel
                    || record.tree_root_session_id.is_some()
                {
                    continue;
                }
                let session_id = record.id;
                match self.form_session(&session_id).await {
                    Ok(Some((processed, session))) => {
                        report.processed_sessions += u64::from(processed);
                        sessions.push(session);
                    }
                    Ok(None) => {}
                    Err(error)
                        if error.is_code(ErrorCode::ResourceNotFound)
                            || error.is_code(ErrorCode::SessionNotFound) =>
                    {
                        continue
                    }
                    Err(error) => {
                        report.failed_sessions += 1;
                        tracing::warn!(session_id, error = %error, "Dream Memory session processing failed");
                    }
                }
            }
            if after.is_none() {
                break;
            }
        }
        *self.after.lock().expect("Dream scan cursor") = after;
        if let Some(memory) = &self.memory {
            let mut visited = std::collections::HashSet::new();
            for session in sessions {
                if let Err(error) = memory
                    .consolidate(&session, self.service.agent_runtime.as_ref(), &mut visited)
                    .await
                {
                    report.failed_sessions += 1;
                    tracing::warn!(session_id = session.session_id, error = %error, "Dream Memory consolidation failed");
                }
            }
        }
        Ok(report)
    }

    /// Consume one eligible Session. Always resolve the binding from the Service's own Store.
    pub async fn process_session(&self, session_id: &str) -> TalosResult<bool> {
        Ok(self
            .form_session(session_id)
            .await?
            .is_some_and(|(processed, _)| processed))
    }

    async fn form_session(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<(bool, agent_protocol::AgentSessionContext)>> {
        self.service
            .run_idle_execution_maintenance(session_id, |session| async move {
                let result = self
                    .service
                    .form_dream_memory(agent_protocol::DreamMemoryParams {
                        session: session.clone(),
                        after_cursor: None,
                        managed: true,
                        acknowledge: false,
                    })
                    .await?;
                // A retained receipt must be charged before reporting even a failed formation.
                // With no receipt, only acknowledge already committed source progress.
                if result.formation.is_some() || result.processed_until_seq > 0 {
                    self.service
                        .form_dream_memory(agent_protocol::DreamMemoryParams {
                            session: session.clone(),
                            after_cursor: Some(result.next_cursor),
                            managed: true,
                            acknowledge: true,
                        })
                        .await?;
                }
                let Some(formation) = result.formation else {
                    return Ok((false, session));
                };
                if let Some(error) = formation.failure {
                    return Err(TalosError::from(error));
                }
                Ok((formation.covers_until_seq.is_some(), session))
            })
            .await
    }
}

impl TalosService {
    /// Exclude local admissions before wake, then verify idleness on the execution runtime.
    /// Retain admission through settlement on an idle local runtime.
    /// Resolve the saved Workspace and namespace through the execution environment before the
    /// operation; product-host filesystem configuration never supplies execution paths.
    pub(crate) async fn run_idle_execution_maintenance<T, F, Fut>(
        &self,
        session_id: &str,
        operation: F,
    ) -> ServiceResult<Option<T>>
    where
        F: FnOnce(agent_protocol::AgentSessionContext) -> Fut,
        Fut: std::future::Future<Output = ServiceResult<T>>,
    {
        self.turns
            .run_when_session_idle(session_id, || async {
                // Keep the same OS lease across receipt lookup, formation and acknowledgement.
                let _owner = self.turns.pin_session(session_id)?;
                let current = self
                    .sessions
                    .load_binding(session_id)
                    .await?
                    .ok_or_else(|| {
                        TalosError::new(
                            ErrorCode::SessionNotFound,
                            "Dream Memory Session no longer exists.",
                        )
                    })?;
                if current.provider_kind != talos_types::AgentProviderKind::Kernel
                    || current.session_kind != talos_types::SessionKind::Standard
                    || current.tree_root_session_id.is_some()
                {
                    return Ok(None);
                }
                self.sessions.ensure_execution_supported(session_id).await?;
                let context = match self.turns.ensure_session_idle(&current).await {
                    Ok((context, _)) => context,
                    Err(error) if error.is_code(talos_error::ErrorCode::ActiveTurnRunning) => {
                        return Ok(None)
                    }
                    Err(error) => return Err(error),
                };
                let result = operation(context).await;
                result.map(Some)
            })
            .await
            .map(Option::flatten)
    }
}
