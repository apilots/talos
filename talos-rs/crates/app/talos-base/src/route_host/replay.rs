//! Bounded replay-protection cache for restricted Host ingress challenges and
//! signed device proof nonces.

use std::collections::HashMap;

use talos_error::{ErrorCode, TalosError, TalosResult};

/// Share of `max_entries` usable by anonymous session creation before failing
/// closed. The remainder is reserved for authenticated product requests.
const SESSION_CREATE_BUDGET_DIVISOR: usize = 4;

fn session_create_budget(max_entries: usize) -> usize {
    if max_entries < 2 {
        0
    } else if max_entries == 2 {
        2
    } else {
        (max_entries / SESSION_CREATE_BUDGET_DIVISOR)
            .max(2)
            .min(max_entries - 1)
    }
}

#[derive(Default)]
pub(super) struct ReplayState {
    consumed_challenges: HashMap<String, i64>,
    consumed_create_nonces: HashMap<(String, String), i64>,
    consumed_request_nonces: HashMap<(String, String, String), i64>,
}

impl ReplayState {
    fn evict_expired(&mut self, now_unix: i64) {
        self.consumed_challenges
            .retain(|_, retain_until| *retain_until > now_unix);
        self.consumed_create_nonces
            .retain(|_, retain_until| *retain_until > now_unix);
        self.consumed_request_nonces
            .retain(|_, retain_until| *retain_until > now_unix);
    }

    fn session_create_entries(&self) -> usize {
        self.consumed_challenges.len() + self.consumed_create_nonces.len()
    }

    fn total_entries(&self) -> usize {
        self.session_create_entries() + self.consumed_request_nonces.len()
    }

    pub(super) fn consume_session_create(
        &mut self,
        challenge_nonce_id: &str,
        device_key_id: &str,
        proof_nonce: &str,
        retain_until: i64,
        now_unix: i64,
        max_entries: usize,
    ) -> TalosResult<()> {
        self.evict_expired(now_unix);
        let nonce_key = (device_key_id.to_owned(), proof_nonce.to_owned());
        if self.consumed_challenges.contains_key(challenge_nonce_id) {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Route session challenge has already been consumed.",
            ));
        }
        if self.consumed_create_nonces.contains_key(&nonce_key) {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Device session creation proof nonce has already been used.",
            ));
        }
        let create_cap = session_create_budget(max_entries);
        if self.session_create_entries().saturating_add(2) > create_cap
            || self.total_entries().saturating_add(2) > max_entries
        {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Host replay protection capacity reached.",
            ));
        }
        self.consumed_challenges
            .insert(challenge_nonce_id.to_owned(), retain_until);
        self.consumed_create_nonces.insert(nonce_key, retain_until);
        Ok(())
    }

    pub(super) fn check_request_not_replayed(
        &mut self,
        route_session_id: &str,
        device_key_id: &str,
        proof_nonce: &str,
        now_unix: i64,
    ) -> TalosResult<()> {
        self.evict_expired(now_unix);
        let nonce_key = (
            route_session_id.to_owned(),
            device_key_id.to_owned(),
            proof_nonce.to_owned(),
        );
        if self.consumed_request_nonces.contains_key(&nonce_key) {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Per-request device proof nonce has already been used.",
            ));
        }
        Ok(())
    }

    pub(super) fn consume_request(
        &mut self,
        route_session_id: &str,
        device_key_id: &str,
        proof_nonce: &str,
        retain_until: i64,
        now_unix: i64,
        max_entries: usize,
    ) -> TalosResult<()> {
        self.evict_expired(now_unix);
        let nonce_key = (
            route_session_id.to_owned(),
            device_key_id.to_owned(),
            proof_nonce.to_owned(),
        );
        if self.consumed_request_nonces.contains_key(&nonce_key) {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Per-request device proof nonce has already been used.",
            ));
        }
        if self.total_entries().saturating_add(1) > max_entries {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Host replay protection capacity reached.",
            ));
        }
        self.consumed_request_nonces.insert(nonce_key, retain_until);
        Ok(())
    }
}
