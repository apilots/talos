//! Bounded HTTP and media transport envelopes for relay connections.
//! These messages carry existing product HTTP requests and isolated desktop media streams.
#[path = "relay_capabilities.rs"]
mod capabilities;
pub use capabilities::*;

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use talos_error::{ApiError, ErrorCode, TalosError, TalosResult};
use talos_types::ConnectionAuth;

pub const RELAY_FILE_TRANSFER_HEADER: &str = "x-talos-file-transfer";
pub const RELAY_CHUNK_BYTES: usize = 64 * 1024;
pub const RELAY_WINDOW_FRAMES: u64 = 8;
pub const RELAY_MAX_STREAMS: usize = 64;
pub const RELAY_MAX_FRAME_BYTES: usize = 128 * 1024;
pub const RELAY_MAX_HEADER_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RelayLane {
    Control,
    Interactive,
    File,
    Media,
}
impl RelayLane {
    pub fn index(self) -> usize {
        match self {
            Self::Control => 0,
            Self::Interactive => 1,
            Self::File => 2,
            Self::Media => 3,
        }
    }
    pub fn for_path(path: &str) -> Self {
        if path.contains("/media") || path.contains("/desktop/stream") {
            Self::Media
        } else if path.contains("/files") || path.contains("/file/") {
            Self::File
        } else {
            Self::Interactive
        }
    }
}
// Headers and payloads may contain credentials or private product data; no Debug.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RelayHeader {
    pub name: String,
    pub value: String,
}
#[derive(Clone)]
pub struct RelayCallbackOrigin(pub String);
#[derive(Clone)]
pub struct RelayPreviewOrigin(pub String);

/// Authentication delegated by the trusted Server, restricted to the attached lease owner.
/// Credentials and authentication bypass flags never cross this envelope.
#[derive(Clone, Serialize, Deserialize)]
pub struct RelayRequestIdentity(#[serde(with = "RelayActorWire")] pub talos_auth::Actor);
#[derive(Serialize, Deserialize)]
#[serde(
    remote = "talos_auth::Actor",
    rename_all = "camelCase",
    deny_unknown_fields
)]
struct RelayActorWire {
    #[serde(skip)]
    selected_computer: Option<String>,
    #[serde(skip, default = "remote_product_origin")]
    request_origin: talos_auth::ProductRequestOrigin,
    user_id: String,
    username: Option<String>,
    role: talos_auth::UserRole,
    user_type: talos_auth::UserType,
    #[serde(skip)]
    access_token: Option<String>,
    #[serde(skip)]
    auth_disabled: bool,
}

fn remote_product_origin() -> talos_auth::ProductRequestOrigin {
    talos_auth::ProductRequestOrigin::RemoteProduct
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RelayRequestHead {
    pub stream_id: u64,
    pub identity: RelayRequestIdentity,
    pub method: String,
    pub path_and_query: String,
    pub headers: Vec<RelayHeader>,
    pub lane: RelayLane,
    pub callback_origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_origin: Option<String>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RelayMediaKind {
    Desktop,
}

/// Opens a bidirectional media stream over the relay's isolated `RelayLane::Media`.
/// Intentionally omits `Debug` because `ticket` is a single-use secret capability.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RelayMediaOpen {
    pub stream_id: u64,
    pub identity: RelayRequestIdentity,
    pub media_stream_id: String,
    pub ticket: String,
    pub kind: RelayMediaKind,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RelayResponseHead {
    pub stream_id: u64,
    pub status: u16,
    pub headers: Vec<RelayHeader>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_registration: Option<RelayRouteRegistration>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "data",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum RelayToHost {
    Ready {
        version: u16,
        #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
        agreed_capabilities: BTreeSet<RelayCapability>,
    },
    Error {
        error: ApiError,
    },
    RequestHead {
        head: RelayRequestHead,
    },
    MediaOpen {
        open: RelayMediaOpen,
    },
    Data {
        stream_id: u64,
        sequence: u64,
        #[serde(with = "payload")]
        data: Vec<u8>,
    },
    End {
        stream_id: u64,
    },
    Window {
        stream_id: u64,
        acknowledged: u64,
    },
    Cancel {
        stream_id: u64,
    },
    Failure {
        stream_id: u64,
        error: ApiError,
    },
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "data",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum HostToRelay {
    Hello {
        version: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_version: Option<u16>,
        host_id: String,
        auth: ConnectionAuth,
        #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
        supported_capabilities: BTreeSet<RelayCapability>,
        #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
        required_capabilities: BTreeSet<RelayCapability>,
    },
    ResponseHead {
        head: RelayResponseHead,
    },
    MediaReady {
        stream_id: u64,
    },
    Data {
        stream_id: u64,
        sequence: u64,
        #[serde(with = "payload")]
        data: Vec<u8>,
    },
    End {
        stream_id: u64,
    },
    Window {
        stream_id: u64,
        acknowledged: u64,
    },
    Cancel {
        stream_id: u64,
    },
    Failure {
        stream_id: u64,
        error: ApiError,
    },
}
impl HostToRelay {
    pub fn hello(host_id: impl Into<String>, auth: ConnectionAuth) -> Self {
        Self::hello_with_policy(host_id, auth, &RelayHandshakePolicy::default())
    }

    pub fn hello_v1(host_id: impl Into<String>, auth: ConnectionAuth) -> Self {
        Self::hello_with_policy(host_id, auth, &RelayHandshakePolicy::v1())
    }

    pub fn hello_with_policy(
        host_id: impl Into<String>,
        auth: ConnectionAuth,
        policy: &RelayHandshakePolicy,
    ) -> Self {
        let legacy_v1 = policy.min_version == 1
            && policy.max_version == 1
            && policy.supported_capabilities.is_empty()
            && policy.required_capabilities.is_empty();
        Self::Hello {
            version: policy.max_version,
            min_version: (!legacy_v1).then_some(policy.min_version),
            host_id: host_id.into(),
            auth,
            supported_capabilities: policy.supported_capabilities.clone(),
            required_capabilities: policy.required_capabilities.clone(),
        }
    }
}

fn validate_identity(identity: &RelayRequestIdentity) -> TalosResult<()> {
    if identity.0.user_id.is_empty()
        || identity.0.user_id.len() > 256
        || identity
            .0
            .username
            .as_ref()
            .is_some_and(|value| value.len() > 512)
        || identity.0.access_token.is_some()
        || identity.0.auth_disabled
    {
        return Err(invalid("Product relay identity is invalid."));
    }
    Ok(())
}

impl RelayRequestHead {
    pub fn validate(&self) -> TalosResult<()> {
        validate_identity(&self.identity)?;
        if self
            .callback_origin
            .as_ref()
            .is_some_and(|value| value.len() > 2048)
        {
            return Err(invalid("Product callback origin exceeds its limit."));
        }
        if self
            .preview_origin
            .as_ref()
            .is_some_and(|value| value.len() > 2048)
        {
            return Err(invalid("Product preview origin exceeds its limit."));
        }
        if self.stream_id == 0
            || self.method.is_empty()
            || self.method.len() > 16
            || !self
                .method
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b == b'-')
            || !self.path_and_query.starts_with('/')
            || self.path_and_query.starts_with("//")
            || self.path_and_query.contains('#')
            || self.path_and_query.len() > 8192
        {
            return Err(invalid("Invalid product relay request head."));
        }
        validate_headers(&self.headers)
    }
}

impl RelayMediaOpen {
    pub fn validate(&self) -> TalosResult<()> {
        validate_identity(&self.identity)?;
        if self.stream_id == 0
            || self.media_stream_id.is_empty()
            || self.media_stream_id.len() > 128
            || self.ticket.is_empty()
            || self.ticket.len() > 512
        {
            return Err(invalid("Invalid product relay media stream open."));
        }
        Ok(())
    }
}
impl RelayResponseHead {
    pub fn validate(&self) -> TalosResult<()> {
        if self.stream_id == 0 || !(100..=599).contains(&self.status) {
            return Err(invalid("Invalid product relay response head."));
        }
        if let Some(registration) = &self.route_registration {
            registration.validate()?;
        }
        validate_headers(&self.headers)
    }
}
fn validate_headers(headers: &[RelayHeader]) -> TalosResult<()> {
    let total = headers.iter().try_fold(0usize, |size, h| {
        size.checked_add(h.name.len() + h.value.len())
    });
    if headers.len() > 128 || total.is_none_or(|size| size > RELAY_MAX_HEADER_BYTES) {
        return Err(invalid("Product relay headers exceed the transport limit."));
    }
    Ok(())
}
impl RelayToHost {
    pub fn validate(&self) -> TalosResult<()> {
        match self {
            Self::Ready {
                version,
                agreed_capabilities,
            } => {
                if *version >= RELAY_MIN_VERSION && *version <= RELAY_VERSION {
                    if *version < 2
                        && agreed_capabilities.contains(&RelayCapability::ResponseRouteRegistration)
                    {
                        return Err(invalid(
                            "Relay capability responseRouteRegistration requires protocol version 2 or newer.",
                        ));
                    }
                    Ok(())
                } else {
                    Err(invalid("Unsupported product relay version."))
                }
            }
            Self::Error { .. } => Ok(()),
            Self::RequestHead { head } => head.validate(),
            Self::MediaOpen { open } => open.validate(),
            Self::Data {
                stream_id,
                sequence,
                data,
            } => validate_data(*stream_id, *sequence, data),
            Self::End { stream_id }
            | Self::Window { stream_id, .. }
            | Self::Cancel { stream_id }
            | Self::Failure { stream_id, .. } => validate_stream(*stream_id),
        }
    }
}
impl HostToRelay {
    pub fn validate(&self) -> TalosResult<()> {
        match self {
            Self::Hello {
                version,
                min_version,
                auth,
                host_id,
                supported_capabilities,
                required_capabilities,
            } => {
                let effective_min = min_version.unwrap_or(*version);
                if host_id.is_empty()
                    || host_id.len() > 128
                    || *version < 1
                    || effective_min < 1
                    || effective_min > *version
                    || !required_capabilities.is_subset(supported_capabilities)
                    || auth.node_id.is_empty()
                    || auth.node_id.len() > 256
                    || auth.token.is_empty()
                    || auth.token.len() > 4096
                {
                    Err(invalid("Invalid product relay authentication envelope."))
                } else {
                    Ok(())
                }
            }
            Self::ResponseHead { head } => head.validate(),
            Self::MediaReady { stream_id } => validate_stream(*stream_id),
            Self::Data {
                stream_id,
                sequence,
                data,
            } => validate_data(*stream_id, *sequence, data),
            Self::End { stream_id }
            | Self::Window { stream_id, .. }
            | Self::Cancel { stream_id }
            | Self::Failure { stream_id, .. } => validate_stream(*stream_id),
        }
    }
}
fn validate_stream(stream_id: u64) -> TalosResult<()> {
    if stream_id == 0 {
        Err(invalid("Invalid product relay stream identity."))
    } else {
        Ok(())
    }
}
fn validate_data(id: u64, sequence: u64, data: &[u8]) -> TalosResult<()> {
    if id == 0 || sequence == 0 || data.is_empty() || data.len() > RELAY_CHUNK_BYTES {
        return Err(invalid("Invalid product relay data frame."));
    }
    Ok(())
}
fn invalid(message: &'static str) -> TalosError {
    TalosError::new(ErrorCode::InvalidRequest, message)
}

/// Sender credits are returned only after the receiver consumes contiguous data.
#[derive(Default)]
pub struct SendWindow {
    sent: u64,
    acknowledged: u64,
}
impl SendWindow {
    pub fn reserve(&mut self) -> Option<u64> {
        if self.sent - self.acknowledged >= RELAY_WINDOW_FRAMES {
            return None;
        }
        self.sent = self.sent.checked_add(1)?;
        Some(self.sent)
    }
    pub fn acknowledge(&mut self, acknowledged: u64) -> TalosResult<()> {
        if acknowledged < self.acknowledged || acknowledged > self.sent {
            return Err(invalid("Invalid product relay acknowledgement."));
        }
        self.acknowledged = acknowledged;
        Ok(())
    }
}
#[derive(Default)]
pub struct ReceiveWindow {
    received: u64,
    consumed: u64,
}
impl ReceiveWindow {
    pub fn receive(&mut self, sequence: u64) -> TalosResult<()> {
        if self.received.checked_add(1) != Some(sequence)
            || self.received - self.consumed >= RELAY_WINDOW_FRAMES
        {
            return Err(invalid("Product relay data exceeded its credit window."));
        }
        self.received = sequence;
        Ok(())
    }
    pub fn consume(&mut self, sequence: u64) -> TalosResult<u64> {
        if self.consumed.checked_add(1) != Some(sequence) || sequence > self.received {
            return Err(invalid("Invalid product relay consumption order."));
        }
        self.consumed = sequence;
        Ok(sequence)
    }
}
mod payload {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(data: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(data))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let raw = String::deserialize(d)?;
        if raw.len() > super::RELAY_CHUNK_BYTES.div_ceil(3) * 4 {
            return Err(serde::de::Error::custom(
                "Product relay chunk is too large.",
            ));
        }
        STANDARD.decode(raw).map_err(serde::de::Error::custom)
    }
}
#[cfg(test)]
#[path = "relay_tests.rs"]
mod tests;
