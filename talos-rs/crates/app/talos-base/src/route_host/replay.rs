//! Bounded replay-protection cache for restricted Host ingress challenges and
//! signed device proof nonces.

use std::collections::HashMap;

use talos_error::{ErrorCode, TalosError, TalosResult};

#[derive(Default)]
pub(super) struct ReplayState {
    consumed_challenges: HashMap<String, i64>,
    consumed_nonces: HashMap<(String, String), i64>,
}

impl ReplayState {
    fn evict_expired(&mut self, now_unix: i64) {
        self.consumed_challenges
            .retain(|_, retain_until| *retain_until > now_unix);
        self.consumed_nonces
            .retain(|_, retain_until| *retain_until > now_unix);
    }

    fn total_entries(&self) -> usize {
        self.consumed_challenges.len() + self.consumed_nonces.len()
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
        let nonce_key = (format!("create:{device_key_id}"), proof_nonce.to_owned());
        if self.consumed_challenges.contains_key(challenge_nonce_id) {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Route session challenge has already been consumed.",
            ));
        }
        if self.consumed_nonces.contains_key(&nonce_key) {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Device session creation proof nonce has already been used.",
            ));
        }
        if self.total_entries() + 2 > max_entries {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Host replay protection capacity reached.",
            ));
        }
        self.consumed_challenges
            .insert(challenge_nonce_id.to_owned(), retain_until);
        self.consumed_nonces.insert(nonce_key, retain_until);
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
            format!("req:{route_session_id}:{device_key_id}"),
            proof_nonce.to_owned(),
        );
        if self.consumed_nonces.contains_key(&nonce_key) {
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
            format!("req:{route_session_id}:{device_key_id}"),
            proof_nonce.to_owned(),
        );
        if self.consumed_nonces.contains_key(&nonce_key) {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Per-request device proof nonce has already been used.",
            ));
        }
        if self.total_entries() + 1 > max_entries {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Host replay protection capacity reached.",
            ));
        }
        self.consumed_nonces.insert(nonce_key, retain_until);
        Ok(())
    }
}
