//! One personal account owns a bounded set of enrolled Computer clients.
//! A pending ticket, active stream or ordinary call pins its own selection.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use talos_config::ConnectionsConfig;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_sdk::AppServerClient;
use talos_service::Actor;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::connections_client::{Enrollment, EnrollmentScope};

const MAX_COMPUTERS: usize = 16;
const IDLE: Duration = Duration::from_secs(60);

#[derive(Default, Clone)]
pub(crate) struct ComputerClients {
    state: Arc<Mutex<State>>,
    // Serialize snapshots so a late file read cannot restore older trust.
    snapshots: Arc<tokio::sync::Mutex<()>>,
}

#[derive(Default)]
struct State {
    generation: u64,
    account: Option<(String, [u8; 32])>,
    scope: Option<EnrollmentScope>,
    owners: HashMap<String, Owner>,
    sweeping: bool,
}

struct Owner {
    client: AppServerClient,
    direct_trust: Option<[u8; 32]>,
    active: Arc<CancellationToken>,
    last_used: Instant,
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.active.cancel();
        self.client.computer_session_invalidator()();
    }
}

pub(crate) struct Selection {
    pub client: AppServerClient,
    pub computer: String,
    active: Arc<CancellationToken>,
}

impl Selection {
    pub fn standalone(client: AppServerClient, computer: String) -> Self {
        Self {
            client,
            computer,
            active: Arc::default(),
        }
    }

    pub fn cancellation(&self) -> CancellationToken {
        self.active.as_ref().clone()
    }

    pub fn same_owner(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.active, &other.active)
    }
}

impl State {
    fn clear(&mut self) {
        self.generation += 1;
        self.owners.clear();
        self.scope = None;
        self.account = None;
    }

    fn checkout(&mut self, target: &str, enrollment: Enrollment) -> TalosResult<Selection> {
        if self.scope.as_ref() != Some(&enrollment.scope) {
            self.owners.clear();
            self.scope = Some(enrollment.scope.clone());
        }
        if self
            .owners
            .get(target)
            .is_some_and(|owner| owner.direct_trust != enrollment.direct_trust)
        {
            self.owners.remove(target);
        }
        if !self.owners.contains_key(target) {
            if self.owners.len() >= MAX_COMPUTERS {
                let idle = self
                    .owners
                    .iter()
                    .filter(|(_, owner)| Arc::strong_count(&owner.active) == 1)
                    .min_by_key(|(_, owner)| owner.last_used)
                    .map(|(id, _)| id.clone())
                    .ok_or_else(|| {
                        TalosError::new(ErrorCode::UsageLimitExceeded, "Too many active Computers.")
                    })?;
                self.owners.remove(&idle);
            }
            self.owners.insert(
                target.to_owned(),
                Owner {
                    direct_trust: enrollment.direct_trust,
                    client: enrollment.connect()?,
                    active: Arc::default(),
                    last_used: Instant::now(),
                },
            );
        }
        let owner = self.owners.get_mut(target).expect("Selected Computer");
        owner.last_used = Instant::now();
        Ok(Selection {
            client: owner.client.try_clone_http()?,
            computer: target.to_owned(),
            active: owner.active.clone(),
        })
    }
}

impl ComputerClients {
    pub(crate) fn invalidate(&self) {
        self.state.lock().expect("Computer clients").clear();
    }

    /// Fence a previous credential even if its first snapshot is still loading.
    pub(crate) fn refresh_actor(&self, actor: &Actor) -> u64 {
        use talos_sdk::computer_routes::proof::sha256_bytes;
        let mut state = self.state.lock().expect("Computer clients");
        let account = actor
            .access_token
            .as_deref()
            .map(|token| (actor.user_id.clone(), sha256_bytes(token.as_bytes())));
        if state.account != account {
            state.clear();
            state.account = account;
        }
        state.generation
    }

    pub(super) async fn select(
        &self,
        config: &ConnectionsConfig,
        actor: &Actor,
        target: &str,
        host: Option<&crate::application_host::ApplicationHost>,
    ) -> TalosResult<Selection> {
        let generation = if let Some(host) = host {
            host.begin_computer_request(actor)?
        } else {
            self.refresh_actor(actor)
        };
        let _guard = self.snapshots.lock().await;
        let snapshot = {
            let config = config.clone();
            let actor = actor.clone();
            let target = target.to_owned();
            let home = host
                .map(|host| host.config.talos_paths().talos_home)
                .unwrap_or_else(talos_config::resolve_talos_home);
            tokio::task::spawn_blocking(move || Enrollment::load(&config, &actor, &target, &home))
                .await
                .map_err(|error| {
                    TalosError::internal_with_source("Read Computer enrollment.", error)
                })?
        };
        let mut state = self.state.lock().expect("Computer clients");
        if state.generation != generation {
            return Err(TalosError::authorization_denied());
        }
        let Some(enrollment) = snapshot.inspect_err(|_| state.clear())? else {
            // An unknown Computer is not evidence against another selection.
            state.owners.remove(target);
            return Err(TalosError::authorization_denied());
        };
        let selection = state.checkout(target, enrollment)?;
        if !state.sweeping {
            state.sweeping = true;
            let weak = Arc::downgrade(&self.state);
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(IDLE).await;
                    let Some(state) = weak.upgrade() else { break };
                    let mut state = state.lock().expect("Computer clients");
                    state.owners.retain(|_, owner| {
                        Arc::strong_count(&owner.active) > 1 || owner.last_used.elapsed() < IDLE
                    });
                    if state.owners.is_empty() {
                        state.sweeping = false;
                        state.scope = None;
                        break;
                    }
                }
            });
        }
        Ok(selection)
    }
}
