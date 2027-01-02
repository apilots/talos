use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::ErrorCode;

const MAX_MESSAGE_CHARS: usize = 4096;
const MAX_PARAMETER_CHARS: usize = 256;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

pub(super) fn truncate_message(message: &mut String, limit: usize) {
    const SUFFIX: &str = " [truncated]";
    let mut indices = message.char_indices();
    if let Some((cut, _)) = indices.nth(limit - SUFFIX.len()) {
        if indices.nth(SUFFIX.len() - 1).is_some() {
            message.truncate(cut);
            message.push_str(SUFFIX);
        }
    }
}

/// Public failure shared by requests, terminal events, SDKs, and history.
/// Message is a reviewed English explanation, never a diagnostic source dump.
#[derive(Debug, Clone, Serialize, TS, PartialEq, Eq)]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: String,
    pub localization: Option<ErrorLocalization>,
}

impl schemars::JsonSchema for ApiError {
    fn schema_name() -> String {
        "ApiError".to_string()
    }

    fn json_schema(generator: &mut schemars::gen::SchemaGenerator) -> schemars::schema::Schema {
        use schemars::schema::{InstanceType, ObjectValidation, Schema, SchemaObject};
        Schema::Object(SchemaObject {
            instance_type: Some(InstanceType::Object.into()),
            object: Some(Box::new(ObjectValidation {
                properties: [
                    ("code".to_string(), generator.subschema_for::<ErrorCode>()),
                    ("message".to_string(), generator.subschema_for::<String>()),
                    (
                        "localization".to_string(),
                        generator.subschema_for::<Option<ErrorLocalization>>(),
                    ),
                ]
                .into_iter()
                .collect(),
                required: ["code", "message", "localization"]
                    .map(str::to_string)
                    .into_iter()
                    .collect(),
                additional_properties: Some(Box::new(Schema::Bool(false))),
                ..Default::default()
            })),
            ..Default::default()
        })
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, schemars::JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum BrowserCapabilityOperation {
    RemoteDesktop,
    TakeControl,
    ReleaseControl,
    OpenLocal,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, schemars::JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum BrowserCapabilityReason {
    NativeHost,
    NotBundled,
    HostPolicy,
    UnsupportedVersion,
    ClientMismatch,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, schemars::JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum SessionOwnerKind {
    Tui,
    Exec,
    Cli,
    Server,
    Desktop,
    Unknown,
}

impl SessionOwnerKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tui => "tui",
            Self::Exec => "exec",
            Self::Cli => "cli",
            Self::Server => "server",
            Self::Desktop => "desktop",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, schemars::JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum AutomationRequestReason {
    SelectedModeManagementConflict,
    SelectedModeConflict,
    ComputerRequired,
    ChatRequired,
    TaskNotFound,
    GoalNotFound,
    SystemSkillUnavailable,
}

/// Exact business explanations with real localized consumers.
/// Extend only when a domain has a stable, parameterized message; never add
/// arbitrary translation keys, diagnostic data, or presentation policy here.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema, TS, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "camelCase")]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum ErrorLocalization {
    AutomationRequest {
        reason: AutomationRequestReason,
    },
    BrowserCapabilityUnavailable {
        operation: BrowserCapabilityOperation,
        reason: BrowserCapabilityReason,
    },
    CodexThreadActiveWriter,
    ComputerDeletionActive,
    ComputerRegistrationRemoved,
    ComputerDeletionUnverified,
    ModelNotConfigured {
        provider: String,
        model: String,
    },
    AttachmentCountExceeded {
        #[ts(type = "number")]
        limit: u64,
        #[ts(type = "number")]
        actual: u64,
    },
    SessionHeld {
        #[serde(rename = "sessionId")]
        #[ts(rename = "sessionId")]
        session_id: String,
        #[serde(rename = "ownerKind")]
        #[ts(rename = "ownerKind")]
        owner_kind: SessionOwnerKind,
        #[ts(type = "number")]
        pid: u64,
        host: String,
        since: String,
    },
}

impl ErrorLocalization {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::AutomationRequest { reason } => match reason {
                AutomationRequestReason::SelectedModeManagementConflict
                | AutomationRequestReason::SelectedModeConflict => ErrorCode::Conflict,
                AutomationRequestReason::ComputerRequired
                | AutomationRequestReason::ChatRequired => ErrorCode::InvalidRequest,
                AutomationRequestReason::TaskNotFound
                | AutomationRequestReason::GoalNotFound
                | AutomationRequestReason::SystemSkillUnavailable => ErrorCode::ResourceNotFound,
            },
            Self::BrowserCapabilityUnavailable { .. } => ErrorCode::InvalidRequest,
            Self::CodexThreadActiveWriter => ErrorCode::Conflict,
            Self::ComputerDeletionActive => ErrorCode::ActiveTurnRunning,
            Self::ComputerRegistrationRemoved => ErrorCode::ResourceExpired,
            Self::ComputerDeletionUnverified => ErrorCode::ServiceUnavailable,
            Self::ModelNotConfigured { .. } => ErrorCode::ProviderUnavailable,
            Self::AttachmentCountExceeded { .. } => ErrorCode::AttachmentLimitExceeded,
            Self::SessionHeld { .. } => ErrorCode::SessionHeld,
        }
    }

    pub fn english_message(&self) -> String {
        match self {
            Self::AutomationRequest { reason } => match reason {
                AutomationRequestReason::SelectedModeManagementConflict => "Clear the selected automation mode before sending a management command.",
                AutomationRequestReason::SelectedModeConflict => "The command conflicts with the selected automation mode.",
                AutomationRequestReason::ComputerRequired => "Select a Computer before using automation.",
                AutomationRequestReason::ChatRequired => "Automation management requires an existing chat.",
                AutomationRequestReason::TaskNotFound => "The requested automation task was not found.",
                AutomationRequestReason::GoalNotFound => "No Goal exists in this chat.",
                AutomationRequestReason::SystemSkillUnavailable => "The built-in automation Skill is unavailable on this Computer.",
            }.into(),
            Self::BrowserCapabilityUnavailable { operation, reason } => {
                let operation = match operation { BrowserCapabilityOperation::RemoteDesktop=>"Remote desktop", BrowserCapabilityOperation::TakeControl=>"Remote control", BrowserCapabilityOperation::ReleaseControl=>"Releasing remote control", BrowserCapabilityOperation::OpenLocal=>"Local browser presentation" };
                let reason = match reason { BrowserCapabilityReason::NativeHost=>"this Computer does not share its native desktop", BrowserCapabilityReason::NotBundled=>"the required runtime is not bundled on this Computer", BrowserCapabilityReason::HostPolicy=>"the host policy does not allow it", BrowserCapabilityReason::UnsupportedVersion=>"this runtime version does not support it", BrowserCapabilityReason::ClientMismatch=>"this client is not the browser's Desktop host" };
                format!("{operation} is unavailable: {reason}.")
            },
            Self::CodexThreadActiveWriter => "This conversation is open in another Codex client. Close it there, then retry manually.".into(),
            Self::ComputerDeletionActive => "Finish or stop this Computer's active Turns before removing its registration.".into(),
            Self::ComputerRegistrationRemoved => "This Computer registration was removed. Use Connect a computer to enroll again.".into(),
            Self::ComputerDeletionUnverified => "Computer admission cannot be verified yet. Retry after its connection is restored or its lease expires.".into(),
            Self::ModelNotConfigured { provider, model } => {
                format!("Model \"{model}\" is not configured for provider \"{provider}\".")
            }
            Self::AttachmentCountExceeded { limit, actual } => {
                format!("This request contains {actual} attachments; the limit is {limit}.")
            }
            Self::SessionHeld {
                session_id,
                owner_kind,
                pid,
                host,
                since,
            } => format!(
                "Session {session_id} is held by {} pid {pid} on {host} since {since}.",
                owner_kind.as_str()
            ),
        }
    }

    fn is_valid(&self) -> bool {
        match self {
            Self::AutomationRequest { .. } => true,
            Self::BrowserCapabilityUnavailable { .. } => true,
            Self::CodexThreadActiveWriter
            | Self::ComputerDeletionActive
            | Self::ComputerRegistrationRemoved
            | Self::ComputerDeletionUnverified => true,
            Self::ModelNotConfigured { provider, model } => [provider, model].iter().all(|value| {
                !value.trim().is_empty() && value.chars().count() <= MAX_PARAMETER_CHARS
            }),
            Self::AttachmentCountExceeded { limit, actual } => {
                *limit <= MAX_SAFE_INTEGER && *actual <= MAX_SAFE_INTEGER && actual > limit
            }
            Self::SessionHeld {
                session_id,
                pid,
                host,
                since,
                ..
            } => {
                !session_id.trim().is_empty()
                    && [session_id, host, since]
                        .iter()
                        .all(|value| value.chars().count() <= MAX_PARAMETER_CHARS)
                    && *pid <= MAX_SAFE_INTEGER
            }
        }
    }
}

impl ApiError {
    /// Validate a received public failure without repairing malformed wire data.
    pub fn from_wire_parts(
        code: ErrorCode,
        message: String,
        localization: Option<ErrorLocalization>,
    ) -> crate::TalosResult<Self> {
        if message.trim().is_empty() || message.chars().count() > MAX_MESSAGE_CHARS {
            return Err(crate::TalosError::internal(
                "Public error message is invalid",
            ));
        }
        if localization
            .as_ref()
            .is_some_and(|value| !value.is_valid() || value.code() != code)
        {
            return Err(crate::TalosError::internal(
                "Public error localization is invalid",
            ));
        }
        Ok(Self {
            code,
            message,
            localization,
        })
    }

    /// Use the code's standard explanation only when it fully describes the failure.
    pub fn new(code: ErrorCode) -> Self {
        Self::with_message(code, code.default_message())
    }

    /// Construct an unlocalized explanation reviewed by the owning domain adapter.
    pub fn with_message(code: ErrorCode, message: impl Into<String>) -> Self {
        let mut message = message.into();
        if message.trim().is_empty() {
            message = format!(
                "{}; no further explanation was available.",
                code.default_message()
            );
        }
        truncate_message(&mut message, MAX_MESSAGE_CHARS);
        Self {
            code,
            message,
            localization: None,
        }
    }

    /// Derive code and English together; oversized parameters never change the cause.
    pub fn localized(localization: ErrorLocalization) -> Self {
        let mut error = Self::with_message(localization.code(), localization.english_message());
        if localization.is_valid() {
            error.localization = Some(localization);
        }
        error
    }
}

impl From<ErrorCode> for ApiError {
    fn from(code: ErrorCode) -> Self {
        Self::new(code)
    }
}

impl<'de> Deserialize<'de> for ApiError {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Decode-only shape: all validation belongs to this public boundary.
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            code: ErrorCode,
            message: String,
            #[serde(deserialize_with = "Option::deserialize")]
            localization: Option<ErrorLocalization>,
        }
        let wire = Wire::deserialize(deserializer)?;
        Self::from_wire_parts(wire.code, wire.message, wire.localization)
            .map_err(|error| serde::de::Error::custom(error.to_api_error().message))
    }
}

#[cfg(test)]
#[path = "api_error_tests.rs"]
mod tests;
