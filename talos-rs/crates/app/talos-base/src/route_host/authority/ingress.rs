use super::*;

#[async_trait]
impl RemoteIngressAuthority for HostRouteIngressAuthority {
    async fn challenge(
        &self,
        request: RouteSessionChallengeRequest,
    ) -> TalosResult<RouteSessionChallengeResponse> {
        let binding = self.current_admitting_binding()?;
        if request.client_nonce.trim().is_empty()
            || request.client_nonce.len() > MAX_CHALLENGE_NONCE_BYTES
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Challenge clientNonce is empty or exceeds size limit.",
            ));
        }
        if request.computer_id != binding.computer_id
            || request.host_incarnation != binding.host_incarnation
            || request.route_id != binding.route_id
            || request.intended_origin != binding.origin
            || request.binding_revision != binding.binding_revision
        {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Challenge target does not match active Host route binding.",
            ));
        }

        let now_unix = self.clock.now_unix_secs();
        let expires_at = now_unix.saturating_add(self.config.challenge_ttl.as_secs() as i64);
        let payload = ChallengeTokenPayload {
            challenge_nonce_id: Uuid::new_v4().to_string(),
            client_nonce: request.client_nonce.clone(),
            intended_origin: binding.origin.clone(),
            computer_id: binding.computer_id.clone(),
            host_incarnation: binding.host_incarnation.clone(),
            route_id: binding.route_id.clone(),
            route_kind: binding.route_kind,
            binding_revision: binding.binding_revision,
            expires_at,
        };
        let challenge_id = self.challenge_codec.seal(&payload)?;
        let host_key_ref = self.host_signer.host_key_ref().to_owned();

        let transcript = HostChallengeTranscript {
            challenge_id: challenge_id.clone(),
            client_nonce: request.client_nonce.clone(),
            intended_origin: binding.origin.clone(),
            computer_id: binding.computer_id.clone(),
            host_incarnation: binding.host_incarnation.clone(),
            route_id: binding.route_id.clone(),
            route_kind: binding.route_kind,
            binding_revision: binding.binding_revision,
            host_key_ref: host_key_ref.clone(),
            expires_at,
        };
        let host_proof = self.host_signer.sign_challenge(&transcript)?;

        Ok(RouteSessionChallengeResponse {
            challenge_id,
            client_nonce: request.client_nonce,
            computer_id: binding.computer_id.clone(),
            host_incarnation: binding.host_incarnation.clone(),
            route_id: binding.route_id.clone(),
            binding_revision: binding.binding_revision,
            host_key_ref,
            host_proof,
            expires_at,
        })
    }

    async fn create_session(
        &self,
        request: CreateRouteSessionRequest,
    ) -> TalosResult<CreateRouteSessionResponse> {
        let binding = self.current_admitting_binding()?;
        if request.challenge_id.trim().is_empty()
            || request.grant_token.trim().is_empty()
            || request.device_key_id.trim().is_empty()
            || request.device_proof.trim().is_empty()
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Route session request requires challengeId, grantToken, deviceKeyId and deviceProof.",
            ));
        }

        let now_unix = self.clock.now_unix_secs();
        let challenge = self.challenge_codec.open(&request.challenge_id)?;
        if challenge.expires_at <= now_unix {
            return Err(TalosError::new(
                ErrorCode::ResourceExpired,
                "Route session challenge has expired.",
            ));
        }
        if challenge.computer_id != binding.computer_id
            || challenge.host_incarnation != binding.host_incarnation
            || challenge.route_id != binding.route_id
            || challenge.route_kind != binding.route_kind
            || challenge.intended_origin != binding.origin
            || challenge.binding_revision != binding.binding_revision
        {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Challenge does not match the active Host route binding.",
            ));
        }

        let proof = SessionCreateDeviceProof::decode_wire(&request.device_proof)?;
        if proof.version != DEVICE_PROOF_VERSION_V1 {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Unsupported device proof version.",
            ));
        }
        if proof.nonce.trim().is_empty() || proof.nonce.len() > MAX_PROOF_NONCE_BYTES {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Device proof nonce is empty or exceeds size limit.",
            ));
        }
        if proof.target_session_id.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Device proof targetSessionId must not be empty.",
            ));
        }
        validate_requested_operations(&proof.requested_operations)?;
        self.validate_proof_timestamps(proof.issued_at, proof.expires_at, now_unix)?;

        let expected_grant_sha256 = sha256_base64url(request.grant_token.as_bytes());
        if proof.challenge_id != request.challenge_id
            || proof.client_nonce != challenge.client_nonce
            || proof.computer_id != binding.computer_id
            || proof.host_incarnation != binding.host_incarnation
            || proof.route_id != binding.route_id
            || proof.route_kind != binding.route_kind
            || proof.origin != binding.origin
            || proof.binding_revision != binding.binding_revision
            || proof.device_key_id != request.device_key_id
            || !constant_time_eq_bytes(
                proof.grant_sha256.as_bytes(),
                expected_grant_sha256.as_bytes(),
            )
        {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Device proof identity, grant digest or route binding mismatch.",
            ));
        }

        let signature_bytes = proof.signature_bytes()?;
        self.device_verifier.verify_device_signature(
            &request.device_key_id,
            &proof.canonical_bytes(),
            &signature_bytes,
        )?;

        let max_skew = self.config.max_clock_skew.as_secs() as i64;
        let retain_until = challenge
            .expires_at
            .max(proof.expires_at)
            .saturating_add(max_skew);

        // Hold the admission gate read lock across the short in-memory replay
        // check and pending reservation so a concurrent drain fence cannot
        // sample zero between checking the gate and registering the pending
        // session. Release the lock before any Control I/O.
        let reservation = {
            let gate = self.binding.read().expect("route ingress binding poisoned");
            if gate.admission_fenced {
                return Err(TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Restricted route ingress is draining; new admissions are fenced.",
                ));
            }
            if !gate
                .binding
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, &binding))
            {
                return Err(TalosError::new(
                    ErrorCode::PermissionDenied,
                    "Route ingress listener changed during admission.",
                ));
            }
            self.consume_session_create_replay(
                &challenge.challenge_nonce_id,
                &request.device_key_id,
                &proof.nonce,
                retain_until,
                now_unix,
            )?;
            self.registry
                .reserve_pending_admission(AdmitRemoteSessionRequest {
                    grant_token: request.grant_token,
                    route_id: binding.route_id.clone(),
                    route_kind: binding.route_kind,
                    origin: binding.origin.clone(),
                    binding_revision: binding.binding_revision,
                    device_key_id: request.device_key_id,
                    target_session_id: proof.target_session_id,
                    requested_operations: proof.requested_operations,
                })
                .map_err(TalosError::from)?
        };

        let admitted = self
            .registry
            .complete_pending_admission(reservation)
            .await
            .map_err(TalosError::from)?;

        let indexed = IndexedSession {
            route_session_id: admitted.route_session_id.clone(),
            device_key_id: admitted.principal.device_key_id.clone(),
            target_session_id: admitted.principal.target_session_id.clone(),
            expires_at: admitted.expires_at,
            cancel: admitted.cancel.clone(),
        };
        if let Err(error) = self.index_session(
            &binding,
            &admitted.session_token,
            indexed,
            self.clock.now_unix_secs(),
        ) {
            let _ = self.registry.close_session(&admitted.route_session_id);
            return Err(error);
        }

        Ok(CreateRouteSessionResponse {
            route_session_id: admitted.route_session_id,
            session_token: admitted.session_token,
            decision_id: admitted.decision_id,
            route_id: admitted.route_id,
            route_kind: admitted.route_kind,
            allowed_operations: admitted.allowed_operations,
            expires_at: admitted.expires_at,
        })
    }

    async fn precheck_session(
        &self,
        proof: &RemoteRequestProof,
        scope: &RemoteRequestScope,
    ) -> TalosResult<PrecheckedRemoteSession> {
        let binding = self.current_binding()?;
        let now_unix = self.clock.now_unix_secs();
        let (route_session_id, device_key_id, expires_at, device_proof) =
            self.verify_request_proof(&binding, None, proof, scope, now_unix)?;

        self.check_request_not_replayed(
            &route_session_id,
            &device_key_id,
            &device_proof.nonce,
            now_unix,
        )?;

        let authorized = self
            .registry
            .authorize_request(AuthorizeOperationRequest {
                route_session_id: &route_session_id,
                session_token: &proof.session_token,
                route_id: &binding.route_id,
                route_kind: binding.route_kind,
                origin: &binding.origin,
                device_key_id: &device_key_id,
                target_session_id: &scope.session_id,
                operation: scope.operation,
            })
            .map_err(TalosError::from)?;

        let remaining_secs = expires_at
            .min(device_proof.expires_at)
            .saturating_sub(now_unix);
        if remaining_secs <= 0 {
            return Err(TalosError::new(
                ErrorCode::ResourceExpired,
                "Route session or device proof has expired.",
            ));
        }

        Ok(PrecheckedRemoteSession {
            cancellation: authorized.cancel_token().clone(),
            max_body_read: Some(Duration::from_secs(remaining_secs as u64)),
        })
    }

    async fn authorize(
        &self,
        request_path: &str,
        proof: RemoteRequestProof,
        scope: RemoteRequestScope,
    ) -> TalosResult<AuthorizedRemoteRequest> {
        let binding = self.current_binding()?;
        let now_unix = self.clock.now_unix_secs();
        let (route_session_id, device_key_id, expires_at, device_proof) =
            self.verify_request_proof(&binding, Some(request_path), &proof, &scope, now_unix)?;

        let max_skew = self.config.max_clock_skew.as_secs() as i64;
        let retain_until = device_proof.expires_at.saturating_add(max_skew);
        self.consume_request_replay(
            &route_session_id,
            &device_key_id,
            &device_proof.nonce,
            retain_until,
            now_unix,
        )?;

        let authorized = self
            .registry
            .authorize_request(AuthorizeOperationRequest {
                route_session_id: &route_session_id,
                session_token: &proof.session_token,
                route_id: &binding.route_id,
                route_kind: binding.route_kind,
                origin: &binding.origin,
                device_key_id: &device_key_id,
                target_session_id: &scope.session_id,
                operation: scope.operation,
            })
            .map_err(TalosError::from)?;

        let reg_principal = authorized.principal();
        let principal = GatewayVerifiedRemotePrincipal::try_new(RemotePrincipalClaims {
            user_id: reg_principal.actor_id.clone(),
            access_scope: reg_principal.access_scope,
            username: reg_principal.actor_profile.username.clone(),
            role: reg_principal.actor_profile.role,
            user_type: reg_principal.actor_profile.user_type,
            computer_id: reg_principal.binding.computer_id.clone(),
            route_id: reg_principal.route_id.clone(),
            route_kind: reg_principal.route_kind,
            decision_id: reg_principal.decision_id.clone(),
            device_key_id: reg_principal.device_key_id.clone(),
            target_session_id: reg_principal.target_session_id.clone(),
            allowed_operations: reg_principal.allowed_operations.clone(),
            expires_at,
        })?;

        Ok(AuthorizedRemoteRequest {
            principal,
            cancellation: authorized.cancel_token().clone(),
        })
    }
}
