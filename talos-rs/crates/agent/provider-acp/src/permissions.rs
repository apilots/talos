//! Product permissions are selected independently of model and reasoning options.

use std::path::Path;

use talos_agent::AgentResult;
use talos_error::{ErrorCode, TalosError};
use talos_types::{AgentConfigOption, AgentConfigValue, UserPermissionMode};

use crate::{binding::Binding, configuration, connection::NativeSession};

/// Session mode IDs are supplied by the launcher, never inferred from display names.
#[derive(Clone, Copy)]
pub enum PermissionMapping {
    FixedFullAccess,
    Modes(&'static [(UserPermissionMode, &'static str)]),
}

impl PermissionMapping {
    pub(crate) fn catalog(
        self,
        options: &mut Vec<AgentConfigOption>,
        original: Option<&str>,
    ) -> (Vec<UserPermissionMode>, Option<UserPermissionMode>) {
        let mapping = match self {
            Self::FixedFullAccess => {
                options.retain(|o| o.id != "mode" || o.category.as_deref() != Some("mode"));
                return (
                    vec![UserPermissionMode::FullAccess],
                    Some(UserPermissionMode::FullAccess),
                );
            }
            Self::Modes(mapping) => mapping,
        };
        let Some(option) = options
            .iter_mut()
            .find(|o| o.id == "mode" && o.category.as_deref() == Some("mode"))
        else {
            return (vec![], None);
        };
        let AgentConfigValue::Id(current) = &option.current else {
            return (vec![], None);
        };
        let mut supported = Vec::new();
        let mut default = None;
        for &(mode, id) in mapping {
            if let Some(choice) = option.choices.iter_mut().find(|c| c.value == id) {
                choice.permission_mode = Some(mode);
                supported.push(mode);
                if id == original.unwrap_or(current) {
                    default = Some(mode);
                }
            }
        }
        (supported, default)
    }

    pub(crate) async fn apply(
        self,
        native: &NativeSession,
        context: &mut agent_protocol::AgentContext,
        provider_id: &str,
        binding: &mut Binding,
        path: &Path,
    ) -> AgentResult<()> {
        let selection = &mut context.model_selection;
        let permission = context.permission_mode;
        let unsupported = || {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "Unsupported Agent permission mode",
            )
        };
        let target = match (self, permission) {
            (Self::Modes(mapping), Some(mode)) => {
                let (_, id) = mapping
                    .iter()
                    .find(|(m, _)| *m == mode)
                    .ok_or_else(unsupported)?;
                if binding.restore_mode.is_none() {
                    binding.restore_mode = Some(configuration::current_mode(native)?);
                    binding.save(path)?;
                }
                Some(*id)
            }
            (Self::Modes(_), None) => binding.restore_mode.as_deref(),
            (Self::FixedFullAccess, Some(UserPermissionMode::FullAccess)) | (_, None) => None,
            _ => return Err(unsupported()),
        };
        if let Some(values) = selection.agent_options.as_mut() {
            if let Some(id) = target {
                let mode = AgentConfigValue::Id(id.into());
                if permission.is_some() && values.get("mode").is_some_and(|v| v != &mode) {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Conflicting Agent permission modes",
                    ));
                }
                values.entry("mode".into()).or_insert(mode);
            } else if matches!(self, Self::FixedFullAccess)
                && values.contains_key("mode")
                && configuration::current_mode(native).is_ok()
            {
                return Err(unsupported());
            }
        }
        configuration::apply(native, selection, provider_id).await?;
        if permission.is_none() && binding.restore_mode.take().is_some() {
            binding.save(path)?;
        }
        Ok(())
    }
}
