//! Release idle process resources, retaining the lightweight Session handle.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use talos_agent::{AgentProvider, AgentResult, AgentSession};
use talos_run_control::RunTaskCompletion;
use tokio::time::Instant;

use super::{settlement::spawn_error, DefaultAgentHarness};

impl<P: AgentProvider> DefaultAgentHarness<P> {
    pub(super) fn start_idle_maintenance(&self) -> AgentResult<()> {
        let Some((timeout, limit)) = self.inner.provider.idle_process_limits() else {
            return Ok(());
        };
        let weak = Arc::downgrade(&self.inner);
        let stop = self.inner.idle_stop.clone();
        self.inner
            .provider_control
            .tasks()
            .spawn(move |cancel| async move {
                let period = (timeout / 60).clamp(Duration::from_secs(1), Duration::from_secs(30));
                let mut ticks = tokio::time::interval_at(Instant::now() + period, period);
                ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tokio::select! {
                        biased;
                        _ = stop.cancelled() => break,
                        _ = cancel.requested() => break,
                        _ = ticks.tick() => {}
                    }
                    let Some(inner) = weak.upgrade() else { break };
                    if !inner.accepting.load(Ordering::Acquire) {
                        break;
                    }
                    Self { inner }.release_idle(timeout, limit).await;
                }
                RunTaskCompletion::Confirmed(())
            })
            .map_err(spawn_error)?;
        Ok(())
    }

    async fn release_idle(&self, timeout: Duration, limit: usize) {
        // Never access active while holding a sessions shard: Turn settlement
        // acquires those maps in the opposite order.
        let mut candidates = self
            .inner
            .sessions
            .iter()
            .filter_map(|entry| {
                let since = entry.session.idle_since()?;
                Some((
                    since.max(entry.last_turn),
                    since,
                    entry.key().clone(),
                    entry.session.clone(),
                ))
            })
            .collect::<Vec<_>>();
        candidates.retain(|(_, _, key, _)| !self.inner.active.contains_key(key));
        candidates.sort_unstable_by_key(|(idle, ..)| *idle);
        let excess = candidates.len().saturating_sub(limit);
        let now = Instant::now();
        for (index, (idle, since, key, session)) in candidates.into_iter().enumerate() {
            if index >= excess && now.duration_since(idle) < timeout {
                break;
            }
            if !self.inner.accepting.load(Ordering::Acquire) {
                break;
            }
            if self.inner.active.contains_key(&key)
                || !self.inner.sessions.get(&key).is_some_and(|current| {
                    Arc::ptr_eq(&current.session, &session) && current.last_turn <= idle
                })
            {
                continue;
            }
            if let Err(error) = session.release_idle(since).await {
                talos_logging::report_error(&error);
            }
        }
    }
}
