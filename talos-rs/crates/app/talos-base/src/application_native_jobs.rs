//! Real host/instance authorization for the original database-wide callbacks.
use std::sync::{Arc, Weak};

use talos_automation::{Automation, AutomationPauseUpdate};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_service::{
    Actor, NativeJobFuture, NativeJobHost, NativeJobPauseUpdate, NativeJobRuntime,
    ResolvedNativeJobs,
};
use talos_storage::Storage;
use talos_types::{BuiltinJobAction, BuiltinJobId, BuiltinJobInfo, BuiltinJobOutcome};

use crate::application_host::ApplicationHost;

pub(crate) struct ApplicationNativeJobHost {
    pub host: Weak<ApplicationHost>,
    pub storage: Arc<dyn Storage>,
    pub automation: Automation,
    pub execution_instance_id: String,
}

impl NativeJobHost for ApplicationNativeJobHost {
    fn resolve_owned<'a>(
        &'a self,
        actor: &'a Actor,
        requested_computer: &'a str,
    ) -> NativeJobFuture<'a, ResolvedNativeJobs> {
        Box::pin(async move {
            let host = self.host.upgrade().ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Native job host is unavailable",
                )
            })?;
            let computer_id = if host.worker.is_none() {
                // A management-only Server has no execution Computer to enroll.
                // Its existing jobs remain owned by authenticated administrators.
                if actor.auth_disabled || actor.role != talos_auth::UserRole::Admin {
                    return Err(scope_denied());
                }
                self.execution_instance_id.clone()
            } else {
                if !actor.auth_disabled && !host.owns_local_computer(actor).await? {
                    return Err(scope_denied());
                }
                host.local_computer_for_client(actor)
                    .await?
                    .ok_or_else(scope_denied)?
            };
            // Local adapters normalize the current Computer to the embedded alias.
            // Resolve it only after checking ownership, and retain the public identity.
            if (requested_computer != "embedded" && computer_id != requested_computer)
                || actor.user_id.is_empty()
            {
                return Err(scope_denied());
            }
            // The verified owner manages the execution host's existing jobs.
            // Anonymous local access retains its original data boundary.
            if actor.auth_disabled {
                let execution = host.worker.as_ref().map(|worker| worker.execution_store());
                verify_anonymous_data(self.storage.as_ref(), execution.as_deref(), actor).await?;
            }
            let runtime = Arc::new(ApplicationNativeJobRuntime {
                automation: self.automation.clone(),
                computer_id: computer_id.clone(),
                execution_instance_id: self.execution_instance_id.clone(),
            });
            Ok(ResolvedNativeJobs {
                computer_id,
                execution_instance_id: self.execution_instance_id.clone(),
                runtime,
            })
        })
    }
}

/// Preserve the existing anonymous host boundary when no verified owner is present.
async fn verify_anonymous_data(
    storage: &dyn Storage,
    execution: Option<&talos_agent_store::WorkerExecutionStore>,
    actor: &Actor,
) -> TalosResult<()> {
    let predicate = "user_id NOT IN (?, 'anonymous', 'embedded')";
    let query = format!(
        "SELECT 1 AS foreign_owner FROM sessions WHERE user_id IS NULL OR {predicate} LIMIT 1"
    );
    if !storage.query(&query, &[&actor.user_id]).await?.is_empty() {
        return Err(scope_denied());
    }
    if let Some(execution) = execution {
        execution
            .verify_anonymous_profile_owner(&actor.user_id)
            .await?;
    }
    Ok(())
}

fn scope_denied() -> TalosError {
    TalosError::new(
        ErrorCode::PermissionDenied,
        "Native job controls require ownership of the execution Computer",
    )
}

struct ApplicationNativeJobRuntime {
    automation: Automation,
    computer_id: String,
    execution_instance_id: String,
}

impl NativeJobRuntime for ApplicationNativeJobRuntime {
    fn list(&self) -> NativeJobFuture<'_, Vec<BuiltinJobInfo>> {
        Box::pin(async move {
            self.automation
                .jobs()
                .await?
                .into_iter()
                .map(|job| {
                    let id = match job.name.as_str() {
                        "profile-usage-retention" => BuiltinJobId::ProfileUsageRetention,
                        "dream-memory-maintenance" => BuiltinJobId::DreamMemoryMaintenance,
                        _ => {
                            return Err(TalosError::internal(
                                "A managed native job has no public identity",
                            ))
                        }
                    };
                    let mut available_actions = vec![if job.paused {
                        BuiltinJobAction::Resume
                    } else {
                        BuiltinJobAction::Pause
                    }];
                    if job.run_once && !job.running {
                        available_actions.push(BuiltinJobAction::RunOnce);
                    }
                    let last_outcome = job.last_finished_at.map(|_| match job.last_error {
                        Some(error) => BuiltinJobOutcome::Failed { error },
                        None => BuiltinJobOutcome::Succeeded,
                    });
                    Ok(BuiltinJobInfo {
                        id,
                        name: job.name,
                        computer_id: self.computer_id.clone(),
                        execution_instance_id: self.execution_instance_id.clone(),
                        schedule: job.schedule,
                        timezone: job.timezone.to_string(),
                        paused: job.paused,
                        running: job.running,
                        next_due_at: job.next_due_at.map(|at| at.timestamp()),
                        last_finished_at: job.last_finished_at.map(|at| at.timestamp()),
                        last_outcome,
                        available_actions,
                    })
                })
                .collect()
        })
    }

    fn set_paused(&self, update: NativeJobPauseUpdate) -> NativeJobFuture<'_, ()> {
        Box::pin(self.automation.set_paused(AutomationPauseUpdate {
            name: update.job_id.as_str(),
            paused: update.paused,
        }))
    }

    fn run_once(&self, job_id: BuiltinJobId) -> NativeJobFuture<'_, ()> {
        Box::pin(self.automation.run_once(job_id.as_str()))
    }
}

#[cfg(test)]
#[path = "application_native_jobs_tests.rs"]
mod tests;
