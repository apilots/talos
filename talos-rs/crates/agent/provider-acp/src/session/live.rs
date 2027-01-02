use super::*;

impl LiveSession {
    pub(super) fn new(
        connection: Handle,
        binding: Binding,
        mut native: NativeSession,
        delivered_instructions: Option<String>,
    ) -> Self {
        let mut context_window = crate::output::ContextWindowState::default();
        if let Some(usage) = native.initial_usage.take() {
            context_window.apply(&usage);
        }
        let available_commands = std::mem::take(&mut native.available_commands);
        let mut session = Self {
            connection,
            binding,
            native,
            idle_close: None,
            foreground: None,
            pending: None,
            prompt: Prompt::default(),
            context_window,
            available_commands: Vec::new(),
            delivered_instructions,
        };
        session.set_available_commands(available_commands);
        session
    }

    pub(crate) fn set_available_commands(&mut self, commands: Vec<schema::AvailableCommand>) {
        self.available_commands = commands;
    }

    pub(crate) fn observe_update(&mut self, update: &schema::SessionUpdate) {
        match update {
            schema::SessionUpdate::UsageUpdate(usage) => {
                self.context_window.apply(usage);
            }
            schema::SessionUpdate::AvailableCommandsUpdate(commands) => {
                self.available_commands = commands.available_commands.clone();
            }
            _ => {}
        }
    }
}
