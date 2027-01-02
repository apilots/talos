//! A request handle belongs to exactly one authenticated credential generation.
//! Changing identity retires all of its selections, including those made by peers.
use std::sync::{Arc, Mutex, Weak};

use talos_auth::Actor;
use talos_error::{TalosError, TalosResult};
use talos_sdk::{AppServerClient, TimelineReaders};
use tokio::sync::watch;

pub(super) struct Remote {
    pub computer: String,
    pub client: tokio::sync::Mutex<AppServerClient>,
    invalidate: Box<dyn Fn() + Send + Sync>,
    notify_network_change: Box<dyn Fn() + Send + Sync>,
}

pub(super) struct Account {
    pub actor: Actor,
    pub subscriptions: TimelineReaders,
    revoked: watch::Sender<bool>,
    remotes: Mutex<Vec<Weak<Remote>>>,
}

impl Account {
    pub fn new(actor: Actor) -> Arc<Self> {
        Arc::new(Self {
            actor,
            subscriptions: Default::default(),
            revoked: watch::channel(false).0,
            remotes: Mutex::new(Vec::new()),
        })
    }

    pub fn check(&self) -> TalosResult<()> {
        if *self.revoked.borrow() {
            return Err(TalosError::authorization_denied());
        }
        Ok(())
    }

    pub fn bind(&self, computer: &str, client: AppServerClient) -> TalosResult<Arc<Remote>> {
        let remote = Arc::new(Remote {
            computer: computer.into(),
            invalidate: Box::new(client.computer_session_invalidator()),
            notify_network_change: Box::new(client.computer_network_invalidator()),
            client: tokio::sync::Mutex::new(client),
        });
        let mut remotes = self.remotes.lock().expect("account selections");
        self.check()?;
        remotes.retain(|item| item.strong_count() != 0);
        remotes.push(Arc::downgrade(&remote));
        Ok(remote)
    }

    pub fn on_network_change(&self) {
        let remotes = {
            let mut remotes = self.remotes.lock().expect("account selections");
            remotes.retain(|item| item.strong_count() != 0);
            remotes
                .iter()
                .filter_map(|item| item.upgrade())
                .collect::<Vec<_>>()
        };
        // Never wait for the client mutex. It may be held by a blocked request or stream.
        for remote in remotes {
            (remote.notify_network_change)();
        }
    }

    pub fn revoke(&self) -> TalosResult<()> {
        let remotes = {
            let mut remotes = self.remotes.lock().expect("account selections");
            if self.revoked.send_replace(true) {
                return Err(TalosError::authorization_denied());
            }
            remotes
                .drain(..)
                .filter_map(|item| item.upgrade())
                .collect::<Vec<_>>()
        };
        self.cleanup_revoked(remotes);
        Ok(())
    }

    pub fn teardown(&self) {
        let remotes = {
            let mut remotes = self.remotes.lock().expect("account selections");
            self.revoked.send_replace(true);
            remotes
                .drain(..)
                .filter_map(|item| item.upgrade())
                .collect::<Vec<_>>()
        };
        self.cleanup_revoked(remotes);
    }

    fn cleanup_revoked(&self, remotes: Vec<Arc<Remote>>) {
        self.subscriptions.abort();
        // Never wait for the client mutex. It may be held by a blocked request.
        for remote in remotes {
            (remote.invalidate)();
        }
    }

    pub async fn run<T>(
        &self,
        operation: impl std::future::Future<Output = TalosResult<T>>,
    ) -> TalosResult<T> {
        let mut revoked = self.revoked.subscribe();
        self.check()?;
        tokio::select! {
            biased;
            _ = revoked.changed() => Err(TalosError::authorization_denied()),
            result = operation => {
                self.check()?;
                result
            }
        }
    }
}
