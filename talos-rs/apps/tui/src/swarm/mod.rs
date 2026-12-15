//! Modular Swarm TUI state, `/swarm` command execution, and card/panel formatting.

use talos_sdk::{SwarmCardNotice, SwarmGetResponse, SwarmSummary};

mod board_render;
pub(crate) mod commands;
mod labels;
pub(crate) mod parser;
pub(crate) mod render;

#[cfg(test)]
mod tests;

/// Active filter and cursor parameters for `/swarm board`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SwarmBoardFilter {
    pub(crate) after_seq: Option<u64>,
    pub(crate) before_seq: Option<u64>,
    pub(crate) limit: Option<u32>,
    pub(crate) sender: Option<String>,
    pub(crate) recipient: Option<String>,
}

/// Session-scoped Swarm UI state tracked by the TUI.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SwarmPanelState {
    pub(crate) active_swarm_id: Option<String>,
    pub(crate) latest_card: Option<SwarmCardNotice>,
    pub(crate) last_board_filter: SwarmBoardFilter,
    pub(crate) last_board_seq: Option<u64>,
    pub(crate) pending_approval_count: u32,
}

impl SwarmPanelState {
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn observe_summary(&mut self, summary: &SwarmSummary) {
        if summary.status.is_active_or_pending() || self.active_swarm_id.is_none() {
            self.active_swarm_id = Some(summary.swarm_id.clone());
        }
        self.last_board_seq = Some(summary.latest_seq);
    }

    pub(crate) fn observe_snapshot(&mut self, snapshot: &SwarmGetResponse) {
        self.observe_summary(&snapshot.swarm);
        self.pending_approval_count = snapshot.pending_approval_count;
    }

    pub(crate) fn observe_card(&mut self, card: &SwarmCardNotice) {
        if card.status.is_active_or_pending() || self.active_swarm_id.is_none() {
            self.active_swarm_id = Some(card.swarm_id.clone());
        }
        self.latest_card = Some(card.clone());
        self.last_board_seq = Some(card.latest_seq);
        self.pending_approval_count = card.paused_approval_count;
    }
}
