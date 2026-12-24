use super::*;
use crate::permission_picker::permission_mode_label;

impl TuiApp {
    pub(crate) fn permission_label(&self, session: Option<&SessionInfo>) -> &'static str {
        if session.map_or(self.native_session, |info| {
            info.model_selection.agent_options.is_some()
        }) {
            return "Agent managed";
        }
        session
            .map_or(self.permission_override, |info| info.effective_mode)
            .or(self.default_permission_mode)
            .map_or("Unknown", permission_mode_label)
    }

    pub(crate) fn confirm_permission_picker(&mut self) {
        let Some(picker) = self.permission_picker.as_mut() else {
            return;
        };
        if !picker.confirm() {
            return;
        }
        let mode = picker.selected_mode();
        if mode == self.permission_override {
            self.permission_picker = None;
            return;
        }
        let (Some(client), Some(session_id)) =
            (self.gateway_client.clone(), self.session_id.clone())
        else {
            self.permission_picker = None;
            return;
        };
        let _ = self.spawn_command_task(
            format!(
                "updating permissions to {}",
                mode.map_or("Runtime default", permission_mode_label)
            ),
            async move {
                CommandUpdate::PermissionModeSwitched(
                    client
                        .update_session_permission_mode(&session_id, mode)
                        .await,
                )
            },
        );
        self.permission_picker = None;
    }
}
