use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{
    require_non_empty, validate_https_origin, AuthorityBinding, RouteContractError, RouteKind,
    RouteOperation, MAX_ROUTE_GRANT_TTL_SECS, MAX_ROUTE_SESSION_TTL_SECS,
};

/// Request for `POST /v1/computers/{id}/grants`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct IssueRouteGrantRequest {
    pub route_id: String,
    pub kind: RouteKind,
    pub origin: String,
    pub host_incarnation: String,
    pub authority_epoch: String,
    #[ts(type = "number")]
    pub binding_revision: u64,
    #[ts(type = "number")]
    pub deployment_revision: u64,
    pub device_key_id: String,
    pub target_session_id: String,
    pub operations: Vec<RouteOperation>,
}

impl IssueRouteGrantRequest {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        if self.kind == RouteKind::Native {
            return Err(RouteContractError::ConflictingMode(
                "Alternate-route grants cannot be issued for Native routes.",
            ));
        }
        require_non_empty(&self.route_id, "grant.routeId must not be empty.")?;
        validate_https_origin(&self.origin, self.kind)?;
        require_non_empty(
            &self.host_incarnation,
            "grant.hostIncarnation must not be empty.",
        )?;
        require_non_empty(
            &self.authority_epoch,
            "grant.authorityEpoch must not be empty.",
        )?;
        if self.binding_revision == 0 || self.deployment_revision == 0 {
            return Err(RouteContractError::InvalidV1Shape(
                "grant revisions must be greater than zero.",
            ));
        }
        require_non_empty(&self.device_key_id, "grant.deviceKeyId must not be empty.")?;
        require_non_empty(
            &self.target_session_id,
            "grant.targetSessionId must not be empty.",
        )?;
        super::validate_product_scope(&self.target_session_id, &self.operations)?;
        Ok(())
    }
}

/// Bound claims for a single-use alternate-route grant.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct RouteGrantClaims {
    pub grant_id: String,
    pub issuer: String,
    pub account_id: String,
    pub actor_id: String,
    pub device_key_id: String,
    pub allowed_operations: Vec<RouteOperation>,
    pub target_session_id: String,
    pub audience: String,
    pub binding: AuthorityBinding,
    pub route_kind: RouteKind,
    pub route_id: String,
    pub origin: String,
    #[ts(type = "number")]
    pub authorization_generation: u64,
    #[ts(type = "number")]
    pub issued_at: i64,
    #[ts(type = "number")]
    pub expires_at: i64,
}

impl RouteGrantClaims {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        if self.route_kind == RouteKind::Native {
            return Err(RouteContractError::ConflictingMode(
                "RouteGrantClaims cannot bind a Native route.",
            ));
        }
        require_non_empty(&self.grant_id, "grant.grantId must not be empty.")?;
        require_non_empty(&self.issuer, "grant.issuer must not be empty.")?;
        require_non_empty(&self.account_id, "grant.accountId must not be empty.")?;
        require_non_empty(&self.actor_id, "grant.actorId must not be empty.")?;
        require_non_empty(&self.device_key_id, "grant.deviceKeyId must not be empty.")?;
        require_non_empty(
            &self.target_session_id,
            "grant.targetSessionId must not be empty.",
        )?;
        require_non_empty(&self.audience, "grant.audience must not be empty.")?;
        require_non_empty(&self.route_id, "grant.routeId must not be empty.")?;
        self.binding.validate()?;
        validate_https_origin(&self.origin, self.route_kind)?;
        super::validate_product_scope(&self.target_session_id, &self.allowed_operations)?;
        if self.authorization_generation == 0 {
            return Err(RouteContractError::InvalidV1Shape(
                "grant.authorizationGeneration must be greater than zero.",
            ));
        }
        if self.issued_at <= 0 || self.expires_at <= self.issued_at {
            return Err(RouteContractError::InvalidV1Shape(
                "grant.expiresAt must be greater than issuedAt.",
            ));
        }
        if self.expires_at - self.issued_at > MAX_ROUTE_GRANT_TTL_SECS {
            return Err(RouteContractError::InvalidV1Shape(
                "grant TTL exceeds the v1 30-second maximum.",
            ));
        }
        Ok(())
    }
}

/// Response for `POST /v1/computers/{id}/grants`.
#[derive(Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct IssueRouteGrantResponse {
    pub grant_token: String,
    pub grant_id: String,
    pub authority_epoch: String,
    pub route_id: String,
    pub route_kind: RouteKind,
    #[ts(type = "number")]
    pub issued_at: i64,
    #[ts(type = "number")]
    pub expires_at: i64,
}

impl IssueRouteGrantResponse {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        if self.route_kind == RouteKind::Native {
            return Err(RouteContractError::ConflictingMode(
                "Alternate-route grant response cannot bind a Native route.",
            ));
        }
        require_non_empty(&self.grant_token, "grant.grantToken must not be empty.")?;
        require_non_empty(&self.grant_id, "grant.grantId must not be empty.")?;
        require_non_empty(
            &self.authority_epoch,
            "grant.authorityEpoch must not be empty.",
        )?;
        require_non_empty(&self.route_id, "grant.routeId must not be empty.")?;
        if self.issued_at <= 0
            || self.expires_at <= self.issued_at
            || self.expires_at - self.issued_at > MAX_ROUTE_GRANT_TTL_SECS
        {
            return Err(RouteContractError::InvalidV1Shape(
                "grant response TTL violates the v1 30-second bound.",
            ));
        }
        Ok(())
    }
}

impl fmt::Debug for IssueRouteGrantResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IssueRouteGrantResponse")
            .field("grant_token", &"[REDACTED]")
            .field("grant_id", &self.grant_id)
            .field("authority_epoch", &self.authority_epoch)
            .field("route_id", &self.route_id)
            .field("route_kind", &self.route_kind)
            .field("issued_at", &self.issued_at)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// Request for `POST /v1/route-sessions/challenge`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct RouteSessionChallengeRequest {
    pub client_nonce: String,
    pub intended_origin: String,
    pub computer_id: String,
    pub host_incarnation: String,
    pub route_id: String,
    #[ts(type = "number")]
    pub binding_revision: u64,
}

impl RouteSessionChallengeRequest {
    pub fn validate(&self, route_kind: RouteKind) -> Result<(), RouteContractError> {
        if route_kind == RouteKind::Native {
            return Err(RouteContractError::ConflictingMode(
                "Route session challenge applies only to Direct or Tunnel routes.",
            ));
        }
        require_non_empty(
            &self.client_nonce,
            "challenge.clientNonce must not be empty.",
        )?;
        validate_https_origin(&self.intended_origin, route_kind)?;
        require_non_empty(&self.computer_id, "challenge.computerId must not be empty.")?;
        require_non_empty(
            &self.host_incarnation,
            "challenge.hostIncarnation must not be empty.",
        )?;
        require_non_empty(&self.route_id, "challenge.routeId must not be empty.")?;
        if self.binding_revision == 0 {
            return Err(RouteContractError::InvalidV1Shape(
                "challenge.bindingRevision must be greater than zero.",
            ));
        }
        Ok(())
    }
}

/// Response for `POST /v1/route-sessions/challenge`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct RouteSessionChallengeResponse {
    pub challenge_id: String,
    pub client_nonce: String,
    pub computer_id: String,
    pub host_incarnation: String,
    pub route_id: String,
    #[ts(type = "number")]
    pub binding_revision: u64,
    pub host_key_ref: String,
    pub host_proof: String,
    #[ts(type = "number")]
    pub expires_at: i64,
}

/// Request for `POST /v1/route-sessions`.
#[derive(Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct CreateRouteSessionRequest {
    pub challenge_id: String,
    pub grant_token: String,
    pub device_key_id: String,
    pub device_proof: String,
}

impl CreateRouteSessionRequest {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        require_non_empty(&self.challenge_id, "session.challengeId must not be empty.")?;
        require_non_empty(&self.grant_token, "session.grantToken must not be empty.")?;
        require_non_empty(
            &self.device_key_id,
            "session.deviceKeyId must not be empty.",
        )?;
        require_non_empty(&self.device_proof, "session.deviceProof must not be empty.")?;
        Ok(())
    }
}

impl fmt::Debug for CreateRouteSessionRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreateRouteSessionRequest")
            .field("challenge_id", &self.challenge_id)
            .field("grant_token", &"[REDACTED]")
            .field("device_key_id", &self.device_key_id)
            .field("device_proof", &"[REDACTED]")
            .finish()
    }
}

/// Response for `POST /v1/route-sessions`.
#[derive(Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct CreateRouteSessionResponse {
    pub route_session_id: String,
    pub session_token: String,
    pub decision_id: String,
    pub route_id: String,
    pub route_kind: RouteKind,
    pub allowed_operations: Vec<RouteOperation>,
    #[ts(type = "number")]
    pub expires_at: i64,
}

impl fmt::Debug for CreateRouteSessionResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreateRouteSessionResponse")
            .field("route_session_id", &self.route_session_id)
            .field("session_token", &"[REDACTED]")
            .field("decision_id", &self.decision_id)
            .field("route_id", &self.route_id)
            .field("route_kind", &self.route_kind)
            .field("allowed_operations", &self.allowed_operations)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// Request for `POST /v1/connections/redeem`.
#[derive(Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct RedeemRouteGrantRequest {
    pub grant_token: String,
    pub pending_id: String,
    pub host_incarnation: String,
    pub authority_epoch: String,
    pub route_id: String,
    pub route_kind: RouteKind,
    pub origin: String,
    #[ts(type = "number")]
    pub binding_revision: u64,
    #[ts(type = "number")]
    pub deployment_revision: u64,
    pub device_key_id: String,
}

impl RedeemRouteGrantRequest {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        if self.route_kind == RouteKind::Native {
            return Err(RouteContractError::ConflictingMode(
                "Grant redemption applies only to Direct or Tunnel routes.",
            ));
        }
        require_non_empty(&self.grant_token, "redeem.grantToken must not be empty.")?;
        require_non_empty(&self.pending_id, "redeem.pendingId must not be empty.")?;
        require_non_empty(
            &self.host_incarnation,
            "redeem.hostIncarnation must not be empty.",
        )?;
        require_non_empty(
            &self.authority_epoch,
            "redeem.authorityEpoch must not be empty.",
        )?;
        require_non_empty(&self.route_id, "redeem.routeId must not be empty.")?;
        validate_https_origin(&self.origin, self.route_kind)?;
        if self.binding_revision == 0 || self.deployment_revision == 0 {
            return Err(RouteContractError::InvalidV1Shape(
                "redeem revisions must be greater than zero.",
            ));
        }
        require_non_empty(&self.device_key_id, "redeem.deviceKeyId must not be empty.")?;
        Ok(())
    }
}

impl fmt::Debug for RedeemRouteGrantRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RedeemRouteGrantRequest")
            .field("grant_token", &"[REDACTED]")
            .field("pending_id", &self.pending_id)
            .field("host_incarnation", &self.host_incarnation)
            .field("authority_epoch", &self.authority_epoch)
            .field("route_id", &self.route_id)
            .field("route_kind", &self.route_kind)
            .field("origin", &self.origin)
            .field("binding_revision", &self.binding_revision)
            .field("deployment_revision", &self.deployment_revision)
            .field("device_key_id", &self.device_key_id)
            .finish()
    }
}

/// Derived by Control from the live access lease, never a client claim.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct RouteActorProfile {
    pub username: Option<String>,
    pub role: talos_auth::UserRole,
    pub user_type: talos_auth::UserType,
}

/// Response for `POST /v1/connections/redeem`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct RedeemRouteGrantResponse {
    /// Host-only opaque partition for resources issued under this authorization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub access_scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub actor_profile: Option<RouteActorProfile>,
    pub decision_id: String,
    pub issuer: String,
    pub account_id: String,
    pub actor_id: String,
    pub device_key_id: String,
    pub target_session_id: String,
    pub allowed_operations: Vec<RouteOperation>,
    pub binding: AuthorityBinding,
    pub route_kind: RouteKind,
    pub route_id: String,
    pub origin: String,
    #[ts(type = "number")]
    pub authorization_generation: u64,
    #[ts(type = "number")]
    pub decision_sequence: u64,
    #[ts(type = "number")]
    pub proof_expires_at: i64,
    #[ts(type = "number")]
    pub lease_expires_at: i64,
    #[ts(type = "number")]
    pub session_expires_at: i64,
}

impl RedeemRouteGrantResponse {
    pub fn validate(&self, now_secs: i64) -> Result<(), RouteContractError> {
        if self.route_kind == RouteKind::Native {
            return Err(RouteContractError::ConflictingMode(
                "Redemption response cannot bind a Native route.",
            ));
        }
        require_non_empty(&self.decision_id, "redeem.decisionId must not be empty.")?;
        require_non_empty(&self.issuer, "redeem.issuer must not be empty.")?;
        require_non_empty(&self.account_id, "redeem.accountId must not be empty.")?;
        require_non_empty(&self.actor_id, "redeem.actorId must not be empty.")?;
        require_non_empty(&self.device_key_id, "redeem.deviceKeyId must not be empty.")?;
        require_non_empty(
            &self.target_session_id,
            "redeem.targetSessionId must not be empty.",
        )?;
        require_non_empty(&self.route_id, "redeem.routeId must not be empty.")?;
        self.binding.validate()?;
        validate_https_origin(&self.origin, self.route_kind)?;
        super::validate_product_scope(&self.target_session_id, &self.allowed_operations)?;
        if self.authorization_generation == 0 || self.decision_sequence == 0 {
            return Err(RouteContractError::InvalidV1Shape(
                "redeem generation and decisionSequence must be greater than zero.",
            ));
        }
        if self.session_expires_at <= now_secs
            || self.session_expires_at > self.proof_expires_at
            || self.session_expires_at > self.lease_expires_at
            || self.session_expires_at - now_secs > MAX_ROUTE_SESSION_TTL_SECS
        {
            return Err(RouteContractError::InvalidV1Shape(
                "redeem.sessionExpiresAt violates proof, lease or 5-minute session cap.",
            ));
        }
        Ok(())
    }
}
