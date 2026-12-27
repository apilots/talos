use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct Binding {
    pub(super) session_kind: SessionKind,
    pub(super) provider_kind: AgentProviderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) bound_agent_id: Option<String>,
    pub(super) workspace_id: String,
    pub(super) user_id: String,
}

impl From<&AgentSessionContext> for Binding {
    fn from(context: &AgentSessionContext) -> Self {
        Self {
            session_kind: context.session_kind,
            provider_kind: context.provider_kind,
            bound_agent_id: context.bound_agent_id.clone(),
            workspace_id: context.workspace.workspace_id.clone(),
            user_id: context.workspace.user_id.clone(),
        }
    }
}

// Apply the same legacy rule to both a marker and its nested cleanup receipt.
// An explicit kind is authoritative, even when a Standard Session binds an Agent.
impl<'de> Deserialize<'de> for Binding {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Stored {
            #[serde(default, deserialize_with = "present_kind")]
            session_kind: Option<SessionKind>,
            provider_kind: AgentProviderKind,
            bound_agent_id: Option<String>,
            workspace_id: String,
            user_id: String,
        }
        fn present_kind<'de, D: serde::Deserializer<'de>>(
            d: D,
        ) -> Result<Option<SessionKind>, D::Error> {
            SessionKind::deserialize(d).map(Some)
        }
        let saved = Stored::deserialize(deserializer)?;
        Ok(Self {
            session_kind: saved
                .session_kind
                .unwrap_or(if saved.bound_agent_id.is_some() {
                    SessionKind::Primary
                } else {
                    SessionKind::Standard
                }),
            provider_kind: saved.provider_kind,
            bound_agent_id: saved.bound_agent_id,
            workspace_id: saved.workspace_id,
            user_id: saved.user_id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_missing_kinds_use_the_legacy_agent_binding() {
        let mut saved =
            serde_json::json!({"provider_kind":"kernel","workspace_id":"w","user_id":"u"});
        let decode = |value: &serde_json::Value| serde_json::from_value::<Binding>(value.clone());
        assert_eq!(decode(&saved).unwrap().session_kind, SessionKind::Standard);
        saved["bound_agent_id"] = "agent".into();
        assert_eq!(decode(&saved).unwrap().session_kind, SessionKind::Primary);
        for kind in [
            SessionKind::Standard,
            SessionKind::Primary,
            SessionKind::Work,
        ] {
            saved["session_kind"] = kind.as_str().into();
            assert_eq!(decode(&saved).unwrap().session_kind, kind);
        }
        saved["session_kind"] = serde_json::Value::Null;
        assert!(decode(&saved).is_err());
    }
}
