//! Bounded ASCII header encoding/decoding and non-secret lease tag hashing
//! for the negotiated connector command-fence protocol.

use super::super::RouteContractError;
use super::{
    ConnectorCommand, ConnectorCommandAck, ConnectorCommandAckOutcome, ConnectorCommandAction,
    ConnectorReportedHealth, ConnectorRuntimeState, RouteStateRequestFenceHeaders,
    RouteStateResponseFenceHeaders, CONNECTOR_COMMAND_FENCE_PROTOCOL_V1, HEADER_ROUTE_COMMAND,
    HEADER_ROUTE_COMMAND_FENCE_VERSION, LEASE_TAG_HEX_LEN, MAX_COMMAND_FENCE_HEADER_BYTES,
};

impl RouteStateResponseFenceHeaders {
    pub fn encode_header_pairs(&self) -> Result<Vec<(&'static str, String)>, RouteContractError> {
        let mut out = Vec::new();
        if let Some(version) = self.protocol_version {
            out.push((HEADER_ROUTE_COMMAND_FENCE_VERSION, version.to_string()));
        }
        if let Some(cmd) = &self.command {
            out.push((HEADER_ROUTE_COMMAND, cmd.encode_header()?));
        }
        Ok(out)
    }
}

impl RouteStateRequestFenceHeaders {
    pub fn from_raw_headers(
        version: Option<&str>,
        ack: Option<&str>,
        state: Option<&str>,
    ) -> Result<Self, RouteContractError> {
        let protocol_version = version
            .map(parse_command_fence_version_header)
            .transpose()?;
        let command_ack = ack.map(ConnectorCommandAck::decode_header).transpose()?;
        let connector_state = state
            .map(ConnectorRuntimeState::decode_header)
            .transpose()?;
        if protocol_version.is_none() && (command_ack.is_some() || connector_state.is_some()) {
            return Err(RouteContractError::InvalidV1Shape(
                "Command fence ACK or connector state requires negotiated command-fence version header.",
            ));
        }
        Ok(Self {
            protocol_version,
            command_ack,
            connector_state,
        })
    }
}

impl ConnectorCommand {
    pub fn encode_header(&self) -> Result<String, RouteContractError> {
        self.validate()?;
        let encoded = format!(
            "v={};action={};epoch={};alloc={};gen={};rev={};inc={};lease={}",
            self.protocol_version,
            self.action.as_str(),
            self.command_epoch,
            self.allocation_id,
            self.allocation_generation,
            self.binding_revision,
            self.host_incarnation,
            self.lease_tag,
        );
        if encoded.len() > MAX_COMMAND_FENCE_HEADER_BYTES {
            return Err(RouteContractError::InvalidV1Shape(
                "Encoded connector command header exceeds maximum bounded length.",
            ));
        }
        Ok(encoded)
    }

    pub fn decode_header(raw: &str) -> Result<Self, RouteContractError> {
        let pairs = parse_header_pairs(raw)?;
        let mut protocol_version = None;
        let mut action = None;
        let mut command_epoch = None;
        let mut allocation_id = None;
        let mut allocation_generation = None;
        let mut binding_revision = None;
        let mut host_incarnation = None;
        let mut lease_tag = None;

        for (key, value) in pairs {
            match key {
                "v" => set_once(&mut protocol_version, parse_u32(value)?)?,
                "action" => set_once(&mut action, ConnectorCommandAction::parse(value)?)?,
                "epoch" => set_once(&mut command_epoch, parse_u64(value)?)?,
                "alloc" => set_once(&mut allocation_id, value.to_owned())?,
                "gen" => set_once(&mut allocation_generation, parse_u64(value)?)?,
                "rev" => set_once(&mut binding_revision, parse_u64(value)?)?,
                "inc" => set_once(&mut host_incarnation, value.to_owned())?,
                "lease" => set_once(&mut lease_tag, value.to_owned())?,
                _ => {
                    return Err(RouteContractError::InvalidV1Shape(
                        "Unknown field in connector command header.",
                    ));
                }
            }
        }

        let cmd = Self {
            protocol_version: require_field(protocol_version, "Missing v in command header.")?,
            action: require_field(action, "Missing action in command header.")?,
            command_epoch: require_field(command_epoch, "Missing epoch in command header.")?,
            allocation_id: require_field(allocation_id, "Missing alloc in command header.")?,
            allocation_generation: require_field(
                allocation_generation,
                "Missing gen in command header.",
            )?,
            binding_revision: require_field(binding_revision, "Missing rev in command header.")?,
            host_incarnation: require_field(host_incarnation, "Missing inc in command header.")?,
            lease_tag: require_field(lease_tag, "Missing lease in command header.")?,
        };
        cmd.validate()?;
        Ok(cmd)
    }
}

impl ConnectorCommandAck {
    pub fn encode_header(&self) -> Result<String, RouteContractError> {
        self.validate()?;
        let mut encoded = format!(
            "v={};action={};epoch={};alloc={};gen={};rev={};inc={};lease={};outcome={}",
            self.protocol_version,
            self.action.as_str(),
            self.command_epoch,
            self.allocation_id,
            self.allocation_generation,
            self.binding_revision,
            self.host_incarnation,
            self.lease_tag,
            self.outcome.as_str(),
        );
        if self.action == ConnectorCommandAction::Drain {
            let fenced = usize::from(self.admission_fenced.unwrap_or(false));
            let act_gen = self.activity_generation.unwrap_or(0);
            let pending = self.pending_count.unwrap_or(0);
            let active = self.active_count.unwrap_or(0);
            encoded.push_str(&format!(
                ";fenced={fenced};act_gen={act_gen};pending={pending};active={active}"
            ));
        }
        if encoded.len() > MAX_COMMAND_FENCE_HEADER_BYTES {
            return Err(RouteContractError::InvalidV1Shape(
                "Encoded connector command ACK header exceeds maximum bounded length.",
            ));
        }
        Ok(encoded)
    }

    pub fn decode_header(raw: &str) -> Result<Self, RouteContractError> {
        let pairs = parse_header_pairs(raw)?;
        let mut protocol_version = None;
        let mut action = None;
        let mut command_epoch = None;
        let mut allocation_id = None;
        let mut allocation_generation = None;
        let mut binding_revision = None;
        let mut host_incarnation = None;
        let mut lease_tag = None;
        let mut outcome = None;
        let mut admission_fenced = None;
        let mut activity_generation = None;
        let mut pending_count = None;
        let mut active_count = None;

        for (key, value) in pairs {
            match key {
                "v" => set_once(&mut protocol_version, parse_u32(value)?)?,
                "action" => set_once(&mut action, ConnectorCommandAction::parse(value)?)?,
                "epoch" => set_once(&mut command_epoch, parse_u64(value)?)?,
                "alloc" => set_once(&mut allocation_id, value.to_owned())?,
                "gen" => set_once(&mut allocation_generation, parse_u64(value)?)?,
                "rev" => set_once(&mut binding_revision, parse_u64(value)?)?,
                "inc" => set_once(&mut host_incarnation, value.to_owned())?,
                "lease" => set_once(&mut lease_tag, value.to_owned())?,
                "outcome" => set_once(&mut outcome, ConnectorCommandAckOutcome::parse(value)?)?,
                "fenced" => set_once(&mut admission_fenced, parse_bool_flag(value)?)?,
                "act_gen" => set_once(&mut activity_generation, parse_u64(value)?)?,
                "pending" => set_once(&mut pending_count, parse_u32(value)?)?,
                "active" => set_once(&mut active_count, parse_u32(value)?)?,
                _ => {
                    return Err(RouteContractError::InvalidV1Shape(
                        "Unknown field in connector command ACK header.",
                    ));
                }
            }
        }

        let ack = Self {
            protocol_version: require_field(protocol_version, "Missing v in ACK header.")?,
            action: require_field(action, "Missing action in ACK header.")?,
            command_epoch: require_field(command_epoch, "Missing epoch in ACK header.")?,
            allocation_id: require_field(allocation_id, "Missing alloc in ACK header.")?,
            allocation_generation: require_field(
                allocation_generation,
                "Missing gen in ACK header.",
            )?,
            binding_revision: require_field(binding_revision, "Missing rev in ACK header.")?,
            host_incarnation: require_field(host_incarnation, "Missing inc in ACK header.")?,
            lease_tag: require_field(lease_tag, "Missing lease in ACK header.")?,
            outcome: require_field(outcome, "Missing outcome in ACK header.")?,
            admission_fenced,
            activity_generation,
            pending_count,
            active_count,
        };
        ack.validate()?;
        Ok(ack)
    }
}

impl ConnectorRuntimeState {
    pub fn encode_header(&self) -> Result<String, RouteContractError> {
        self.validate()?;
        let encoded = format!(
            "v={};alloc={};gen={};rev={};inc={};cred={};health={}",
            self.protocol_version,
            self.allocation_id,
            self.allocation_generation,
            self.binding_revision,
            self.host_incarnation,
            usize::from(self.has_credential),
            self.health.as_str(),
        );
        if encoded.len() > MAX_COMMAND_FENCE_HEADER_BYTES {
            return Err(RouteContractError::InvalidV1Shape(
                "Encoded connector runtime state header exceeds maximum bounded length.",
            ));
        }
        Ok(encoded)
    }

    pub fn decode_header(raw: &str) -> Result<Self, RouteContractError> {
        let pairs = parse_header_pairs(raw)?;
        let mut protocol_version = None;
        let mut allocation_id = None;
        let mut allocation_generation = None;
        let mut binding_revision = None;
        let mut host_incarnation = None;
        let mut has_credential = None;
        let mut health = None;

        for (key, value) in pairs {
            match key {
                "v" => set_once(&mut protocol_version, parse_u32(value)?)?,
                "alloc" => set_once(&mut allocation_id, value.to_owned())?,
                "gen" => set_once(&mut allocation_generation, parse_u64(value)?)?,
                "rev" => set_once(&mut binding_revision, parse_u64(value)?)?,
                "inc" => set_once(&mut host_incarnation, value.to_owned())?,
                "cred" => set_once(&mut has_credential, parse_bool_flag(value)?)?,
                "health" => set_once(&mut health, ConnectorReportedHealth::parse(value)?)?,
                _ => {
                    return Err(RouteContractError::InvalidV1Shape(
                        "Unknown field in connector runtime state header.",
                    ));
                }
            }
        }

        let state = Self {
            protocol_version: require_field(protocol_version, "Missing v in state header.")?,
            allocation_id: require_field(allocation_id, "Missing alloc in state header.")?,
            allocation_generation: require_field(
                allocation_generation,
                "Missing gen in state header.",
            )?,
            binding_revision: require_field(binding_revision, "Missing rev in state header.")?,
            host_incarnation: require_field(host_incarnation, "Missing inc in state header.")?,
            has_credential: require_field(has_credential, "Missing cred in state header.")?,
            health: require_field(health, "Missing health in state header.")?,
        };
        state.validate()?;
        Ok(state)
    }
}

/// Parse and strictly validate the `x-talos-route-command-fence` version header.
pub fn parse_command_fence_version_header(raw: &str) -> Result<u32, RouteContractError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 16 {
        return Err(RouteContractError::InvalidV1Shape(
            "Invalid command fence version header.",
        ));
    }
    let version = parse_u32(trimmed)?;
    if version != CONNECTOR_COMMAND_FENCE_PROTOCOL_V1 {
        return Err(RouteContractError::IncompatibleVersion);
    }
    Ok(version)
}

/// Derive a deterministic, non-secret 16-hex-char lease tag from `(node_id, lease_token)`.
pub fn compute_lease_tag(node_id: &str, lease_token: &str) -> String {
    let mut input = Vec::with_capacity(24 + node_id.len() + lease_token.len());
    input.extend_from_slice(b"talos-route-lease-v1:");
    input.extend_from_slice(node_id.as_bytes());
    input.push(b':');
    input.extend_from_slice(lease_token.as_bytes());
    use sha2::Digest;
    let digest = sha2::Sha256::digest(&input);
    let mut out = String::with_capacity(LEASE_TAG_HEX_LEN);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for &byte in &digest[..8] {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn parse_header_pairs(raw: &str) -> Result<Vec<(&str, &str)>, RouteContractError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_COMMAND_FENCE_HEADER_BYTES {
        return Err(RouteContractError::InvalidV1Shape(
            "Command fence header is empty or exceeds maximum bounded length.",
        ));
    }
    if trimmed.bytes().any(|b| !(0x21..=0x7e).contains(&b)) {
        return Err(RouteContractError::InvalidV1Shape(
            "Command fence header must contain printable non-whitespace ASCII only.",
        ));
    }
    let mut pairs = Vec::new();
    for segment in trimmed.split(';') {
        let Some((key, value)) = segment.split_once('=') else {
            return Err(RouteContractError::InvalidV1Shape(
                "Malformed key=value segment in command fence header.",
            ));
        };
        if key.is_empty() || value.is_empty() {
            return Err(RouteContractError::InvalidV1Shape(
                "Empty key or value in command fence header.",
            ));
        }
        pairs.push((key, value));
    }
    if pairs.is_empty() {
        return Err(RouteContractError::InvalidV1Shape(
            "Command fence header must not be empty.",
        ));
    }
    Ok(pairs)
}

fn set_once<T>(slot: &mut Option<T>, value: T) -> Result<(), RouteContractError> {
    if slot.is_some() {
        return Err(RouteContractError::InvalidV1Shape(
            "Duplicate field in command fence header.",
        ));
    }
    *slot = Some(value);
    Ok(())
}

fn require_field<T>(slot: Option<T>, message: &'static str) -> Result<T, RouteContractError> {
    slot.ok_or(RouteContractError::InvalidV1Shape(message))
}

fn parse_u32(raw: &str) -> Result<u32, RouteContractError> {
    if !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(RouteContractError::InvalidV1Shape(
            "Expected unsigned integer in command fence header.",
        ));
    }
    raw.parse::<u32>().map_err(|_| {
        RouteContractError::InvalidV1Shape("Integer overflow in command fence header.")
    })
}

fn parse_u64(raw: &str) -> Result<u64, RouteContractError> {
    if !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(RouteContractError::InvalidV1Shape(
            "Expected unsigned integer in command fence header.",
        ));
    }
    raw.parse::<u64>().map_err(|_| {
        RouteContractError::InvalidV1Shape("Integer overflow in command fence header.")
    })
}

fn parse_bool_flag(raw: &str) -> Result<bool, RouteContractError> {
    match raw {
        "1" => Ok(true),
        "0" => Ok(false),
        _ => Err(RouteContractError::InvalidV1Shape(
            "Boolean flag in command fence header must be 0 or 1.",
        )),
    }
}
