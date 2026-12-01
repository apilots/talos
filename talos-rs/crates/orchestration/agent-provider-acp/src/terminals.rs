use std::collections::BTreeMap;

use agent_client_protocol::schema::MaybeUndefined;
use agent_client_protocol::v2::schema::{TerminalOutputChunk, TerminalUpdate};
use base64::Engine;
use talos_agent::AgentResult;
use talos_agent_api::{
    AgentSessionTerminal, AgentTerminalExitStatus, AgentTerminalSize,
    MAX_SESSION_TERMINAL_OUTPUT_BYTES,
};
use talos_error::{ErrorCode, TalosError};

/// Session-owned terminal state, independent of prompt and Turn lifecycles.
#[derive(Default)]
pub(crate) struct Terminals {
    terminals: BTreeMap<String, Terminal>,
}

struct Terminal {
    state: TerminalUpdate,
    output: Vec<u8>,
    output_truncated: bool,
}

impl Terminals {
    pub(crate) fn update(
        &mut self,
        mut update: TerminalUpdate,
    ) -> AgentResult<AgentSessionTerminal> {
        // Decode before admitting any patch so malformed output cannot partially change state.
        let output = match std::mem::take(&mut update.output) {
            MaybeUndefined::Value(output) => Some(decode(&output.data)?),
            MaybeUndefined::Null => Some(Vec::new()),
            MaybeUndefined::Undefined => None,
        };
        let terminal = self
            .terminals
            .entry(update.terminal_id.0.to_string())
            .or_insert_with(|| Terminal::new(TerminalUpdate::new(update.terminal_id.clone())));
        terminal.state.apply_update(update);
        if let Some(output) = output {
            terminal.output = output;
            terminal.output_truncated = false;
            terminal.limit_output();
        }
        Ok(terminal.snapshot())
    }

    pub(crate) fn chunk(
        &mut self,
        chunk: TerminalOutputChunk,
    ) -> AgentResult<AgentSessionTerminal> {
        let output = decode(&chunk.data)?;
        let terminal = self
            .terminals
            .entry(chunk.terminal_id.0.to_string())
            .or_insert_with(|| Terminal::new(TerminalUpdate::new(chunk.terminal_id)));
        // Preserve bytes, including split UTF-8 scalars and terminal escape sequences.
        terminal.output.extend(output);
        terminal.limit_output();
        Ok(terminal.snapshot())
    }

    pub(crate) fn retain(&mut self, ids: &std::collections::HashSet<String>) {
        self.terminals.retain(|id, _| ids.contains(id));
    }

    pub(crate) fn bound_snapshot_output(&mut self) {
        let per_terminal = MAX_SESSION_TERMINAL_OUTPUT_BYTES
            .min(MAX_SESSION_TERMINAL_OUTPUT_BYTES * 4 / self.terminals.len().max(1));
        for terminal in self.terminals.values_mut() {
            if terminal.output.len() > per_terminal {
                terminal
                    .output
                    .drain(..terminal.output.len() - per_terminal);
                terminal.output_truncated = true;
            }
        }
    }

    pub(crate) fn snapshots(&self) -> Vec<AgentSessionTerminal> {
        self.terminals.values().map(Terminal::snapshot).collect()
    }
}

impl Terminal {
    fn new(state: TerminalUpdate) -> Self {
        Self {
            state,
            output: Vec::new(),
            output_truncated: false,
        }
    }

    fn limit_output(&mut self) {
        if self.output.len() > MAX_SESSION_TERMINAL_OUTPUT_BYTES {
            let excess = self.output.len() - MAX_SESSION_TERMINAL_OUTPUT_BYTES;
            self.output.drain(..excess);
            self.output_truncated = true;
        }
    }

    fn snapshot(&self) -> AgentSessionTerminal {
        AgentSessionTerminal {
            terminal_id: self.state.terminal_id.0.to_string(),
            command: value(&self.state.command).cloned(),
            cwd: value(&self.state.cwd).map(|cwd| cwd.0.to_string_lossy().into_owned()),
            output: self.output.clone(),
            output_truncated: self.output_truncated,
            exit_status: value(&self.state.exit_status).map(|exit| AgentTerminalExitStatus {
                exit_code: exit.exit_code,
                signal: exit.signal.clone(),
            }),
            size: value(&self.state.size).map(|size| AgentTerminalSize {
                columns: u32::from(size.cols.get()),
                rows: u32::from(size.rows.get()),
            }),
            cancellable: value(&self.state.capabilities)
                .is_some_and(|capabilities| capabilities.cancel.is_some()),
        }
    }
}

fn decode(data: &str) -> AgentResult<Vec<u8>> {
    base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|source| {
            TalosError::from_source(
                ErrorCode::ProviderUnavailable,
                "External Agent terminal output contains invalid base64 data",
                source,
            )
        })
}

fn value<T>(patch: &MaybeUndefined<T>) -> Option<&T> {
    match patch {
        MaybeUndefined::Value(value) => Some(value),
        MaybeUndefined::Undefined | MaybeUndefined::Null => None,
    }
}

#[cfg(test)]
#[path = "terminals_tests.rs"]
mod tests;
