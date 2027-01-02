//! Enrolled Computer clients are scoped to their owning login and Computer.
//! A pending ticket, active stream or ordinary call pins its own selection.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use talos_config::ConnectionsConfig;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_sdk::{computer_routes::proof::sha256_bytes, AppServerClient};
use talos_service::Actor;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::connections_client::{Enrollment, EnrollmentError, EnrollmentScope};

const MAX_COMPUTERS: usize = 16;
const IDLE: Duration = Duration::from_secs(60);

#[derive(Default, Clone)]
pub(crate) struct ComputerClients {
    state: Arc<Mutex<State>>,
    // Serialize snapshots so a late file read cannot restore older trust.
    snapshots: Arc<tokio::sync::Mutex<()>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct LoginKey {
    user_id: String,
    token_digest: [u8; 32],
}

impl LoginKey {
    fn from_actor(actor: &Actor) -> TalosResult<Self> {
        let token = actor
            .access_token
            .as_deref()
            .filter(|token| !token.trim().is_empty())
            .ok_or_else(TalosError::authorization_denied)?;
        if actor.auth_disabled || actor.user_id.trim().is_empty() {
            return Err(TalosError::authorization_denied());
        }
        Ok(Self {
            user_id: actor.user_id.clone(),
            token_digest: sha256_bytes(token.as_bytes()),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct OwnerKey {
    login: LoginKey,
    computer: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RequestFence {
    global_generation: u64,
    account_generation: u64,
}

#[derive(Default)]
struct State {
    global_generation: u64,
    account_generations: HashMap<String, u64>,
    owners: HashMap<OwnerKey, Owner>,
    sweeping: bool,
}

struct Owner {
    client: AppServerClient,
    scope: EnrollmentScope,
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
        self.global_generation += 1;
        self.owners.clear();
    }

    fn invalidate_account(&mut self, user_id: &str) {
        *self
            .account_generations
            .entry(user_id.to_owned())
            .or_default() += 1;
        self.owners.retain(|key, _| key.login.user_id != user_id);
    }

    fn clear_login(&mut self, login: &LoginKey) {
        self.owners.retain(|key, _| &key.login != login);
    }

    fn remove_owner(&mut self, login: &LoginKey, target: &str) {
        self.owners.remove(&OwnerKey {
            login: login.clone(),
            computer: target.to_owned(),
        });
    }

    fn fence_for(&self, user_id: &str) -> RequestFence {
        RequestFence {
            global_generation: self.global_generation,
            account_generation: self.account_generations.get(user_id).copied().unwrap_or(0),
        }
    }

    fn fence_matches(&self, user_id: &str, fence: RequestFence) -> bool {
        self.fence_for(user_id) == fence
    }

    fn checkout(
        &mut self,
        login: &LoginKey,
        target: &str,
        enrollment: Enrollment,
    ) -> TalosResult<Selection> {
        self.owners
            .retain(|key, owner| &key.login != login || owner.scope == enrollment.scope);
        let key = OwnerKey {
            login: login.clone(),
            computer: target.to_owned(),
        };
        if self
            .owners
            .get(&key)
            .is_some_and(|owner| owner.direct_trust != enrollment.direct_trust)
        {
            self.owners.remove(&key);
        }
        if !self.owners.contains_key(&key) {
            let scope = enrollment.scope.clone();
            let direct_trust = enrollment.direct_trust;
            if self.owners.len() >= MAX_COMPUTERS {
                let idle = self
                    .owners
                    .iter()
                    .filter(|(_, owner)| Arc::strong_count(&owner.active) == 1)
                    .min_by_key(|(_, owner)| owner.last_used)
                    .map(|(owner_key, _)| owner_key.clone())
                    .ok_or_else(|| {
                        TalosError::new(ErrorCode::UsageLimitExceeded, "Too many active Computers.")
                    })?;
                let client = enrollment.connect()?;
                self.owners.remove(&idle);
                self.owners.insert(
                    key.clone(),
                    Owner {
                        scope,
                        direct_trust,
                        client,
                        active: Arc::default(),
                        last_used: Instant::now(),
                    },
                );
            } else {
                let client = enrollment.connect()?;
                self.owners.insert(
                    key.clone(),
                    Owner {
                        scope,
                        direct_trust,
                        client,
                        active: Arc::default(),
                        last_used: Instant::now(),
                    },
                );
            }
        }
        let owner = self.owners.get_mut(&key).expect("Selected Computer");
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

    pub(crate) fn invalidate_account(&self, user_id: &str) {
        self.state
            .lock()
            .expect("Computer clients")
            .invalidate_account(user_id);
    }

    /// Snapshot the revocation fence for this actor without disturbing other logins.
    pub(crate) fn request_fence(&self, actor: &Actor) -> TalosResult<RequestFence> {
        let login = LoginKey::from_actor(actor)?;
        Ok(self
            .state
            .lock()
            .expect("Computer clients")
            .fence_for(&login.user_id))
    }

    pub(super) async fn select(
        &self,
        config: &ConnectionsConfig,
        actor: &Actor,
        target: &str,
        host: Option<&crate::application_host::ApplicationHost>,
    ) -> TalosResult<Selection> {
        Enrollment::validate_target(target)?;
        let login = LoginKey::from_actor(actor)?;
        let fence = if let Some(host) = host {
            host.begin_computer_request(actor)?
        } else {
            self.request_fence(actor)?
        };
        let _guard = self.snapshots.lock().await;
        let snapshot = {
            let config = config.clone();
            let actor = actor.clone();
            let target = target.to_owned();
            let home = host
                .map(|host| host.config.talos_paths().talos_home)
                .unwrap_or_else(talos_config::resolve_talos_home);
            tokio::task::spawn_blocking(move || {
                Enrollment::load_classified(&config, &actor, &target, &home)
            })
            .await
            .map_err(|error| TalosError::internal_with_source("Read Computer enrollment.", error))?
        };
        let mut state = self.state.lock().expect("Computer clients");
        if !state.fence_matches(&login.user_id, fence) {
            return Err(TalosError::authorization_denied());
        }
        let enrollment = match snapshot {
            Ok(Some(enrollment)) => enrollment,
            Ok(None) => {
                // An unknown Computer is not evidence against another selection.
                state.remove_owner(&login, target);
                return Err(TalosError::authorization_denied());
            }
            Err(EnrollmentError::Target(error)) => {
                state.remove_owner(&login, target);
                return Err(error);
            }
            Err(EnrollmentError::LoginTrust(error)) => {
                state.clear_login(&login);
                return Err(error);
            }
        };
        let selection = state.checkout(&login, target, enrollment)?;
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
                        break;
                    }
                }
            });
        }
        Ok(selection)
    }
}
