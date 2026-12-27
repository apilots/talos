//! Product permissions are selected independently of model and reasoning options.

use talos_agent::AgentResult;
use talos_error::{ErrorCode, TalosError};
use talos_types::{AgentConfigOption, AgentConfigValue, UserPermissionMode};

use crate::{
    binding::{AcpBindingKey, AcpBindingStore, Binding},
    configuration,
    connection::NativeSession,
};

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
            .iter()
            .position(|o| o.id == "mode" && o.category.as_deref() == Some("mode"))
        else {
            return (vec![], None);
        };
        let option = options.remove(option);
        let AgentConfigValue::Id(current) = &option.current else {
            return (vec![], None);
        };
        let mut supported = Vec::new();
        let mut default = None;
        for &(mode, id) in mapping {
            if option.choices.iter().any(|c| c.value == id) {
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
        context: &agent_protocol::AgentContext,
        provider: &crate::ProviderInner,
        binding: &mut Binding,
        bindings: &dyn AcpBindingStore,
        binding_key: &AcpBindingKey,
    ) -> AgentResult<()> {
        let selection = &context.model_selection;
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
                    binding.save(bindings, binding_key).await?;
                }
                Some(*id)
            }
            (Self::Modes(_), None) => binding.restore_mode.as_deref(),
            (Self::FixedFullAccess, Some(UserPermissionMode::FullAccess)) | (_, None) => None,
            _ => return Err(unsupported()),
        };
        configuration::apply(
            native,
            selection,
            provider,
            &context.session.workspace,
            target,
        )
        .await?;
        if permission.is_none() && binding.restore_mode.take().is_some() {
            binding.save(bindings, binding_key).await?;
        }
        Ok(())
    }
}

/// Select the most restrictive advertised session mode for a Primary Session.
pub(crate) fn select_primary_mode(
    native: &NativeSession,
    preferred_modes: &[&str],
) -> Option<String> {
    if preferred_modes.is_empty() {
        return None;
    }
    let options = native.config_options.lock().unwrap();
    let projected = configuration::project(&options).ok()?;
    let mode_option = projected
        .into_iter()
        .find(|o| o.id == "mode" && o.category.as_deref() == Some("mode"))?;
    preferred_modes.iter().find_map(|candidate| {
        mode_option
            .choices
            .iter()
            .any(|choice| choice.value == *candidate)
            .then(|| (*candidate).to_owned())
    })
}

/// Apply model/reasoning selection and the fixed Primary restrictive mode
/// without honoring permissive user overrides or mutating `restore_mode`.
pub(crate) async fn apply_primary(
    native: &NativeSession,
    context: &agent_protocol::AgentContext,
    provider: &crate::ProviderInner,
    target_mode: Option<&str>,
) -> AgentResult<()> {
    configuration::apply(
        native,
        &context.model_selection,
        provider,
        &context.session.workspace,
        target_mode,
    )
    .await
}
