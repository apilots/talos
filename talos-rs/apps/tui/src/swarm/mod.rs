//! Modular Swarm TUI state, `/swarm` command execution, and card/panel formatting.

use talos_sdk::SwarmStatus;

mod board_render;
pub(crate) mod commands;
mod labels;
pub(crate) mod parser;
pub(crate) mod render;

#[cfg(test)]
mod tests;

/// Session-scoped Swarm UI state tracked by the TUI.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SwarmPanelState {
    pub(crate) active_swarm_id: Option<String>,
}

impl SwarmPanelState {
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn observe_swarm(&mut self, swarm_id: &str, status: SwarmStatus) {
        if status.is_active_or_pending() || self.active_swarm_id.is_none() {
            self.active_swarm_id = Some(swarm_id.to_owned());
        }
    }
}
