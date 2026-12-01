use crate::{activity::patch, terminals::Terminals};
use agent_client_protocol::{schema::MaybeUndefined, v2::schema::*};
use talos_agent::AgentResult;
use talos_agent_api::*;

#[derive(Default)]
pub(crate) struct Entities {
    tools: std::collections::HashMap<String, ToolCallUpdate>,
    terminals: Terminals,
}
impl Entities {
    pub(crate) async fn update(
        &mut self,
        update: &SessionUpdate,
        tools: &mut Vec<AgentSessionTool>,
        terminals: &mut Vec<AgentSessionTerminal>,
        output: &crate::output::Output,
    ) -> AgentResult<bool> {
        let synthesized;
        let update = if let SessionUpdate::ToolCallContentChunk(chunk) = update {
            let stored = self
                .tools
                .entry(chunk.tool_call_id.0.to_string())
                .or_insert_with(|| ToolCallUpdate::new(chunk.tool_call_id.clone()));
            match &mut stored.content {
                MaybeUndefined::Value(content) => content.push(chunk.content.clone()),
                content => *content = MaybeUndefined::Value(vec![chunk.content.clone()]),
            }
            synthesized = SessionUpdate::ToolCallUpdate(stored.clone());
            &synthesized
        } else {
            update
        };
        match update {
            SessionUpdate::ToolCallUpdate(update) => {
                let id = update.tool_call_id.0.to_string();
                let stored = self
                    .tools
                    .entry(id.clone())
                    .or_insert_with(|| ToolCallUpdate::new(id.clone()));
                stored.apply_update(update.clone());
                let update = stored.clone();
                let index = match tools.iter().position(|tool| tool.tool_call_id == id) {
                    Some(index) => index,
                    None => {
                        tools.push(AgentSessionTool {
                            tool_call_id: id,
                            title: None,
                            status: AgentSessionToolStatus::Pending,
                            cancellable: false,
                            arguments: None,
                            result: None,
                            references: Vec::new(),
                            locations: Vec::new(),
                        });
                        tools.len() - 1
                    }
                };
                let tool = &mut tools[index];
                patch(&mut tool.title, &update.title);
                match &update.status {
                    MaybeUndefined::Value(status) => {
                        tool.status = match status {
                            ToolCallStatus::Pending => AgentSessionToolStatus::Pending,
                            ToolCallStatus::InProgress => AgentSessionToolStatus::Running,
                            ToolCallStatus::Paused => AgentSessionToolStatus::Paused,
                            ToolCallStatus::Completed => AgentSessionToolStatus::Completed,
                            ToolCallStatus::Failed => AgentSessionToolStatus::Failed,
                            ToolCallStatus::Cancelled => AgentSessionToolStatus::Cancelled,
                            _ => AgentSessionToolStatus::Running,
                        }
                    }
                    MaybeUndefined::Null => tool.status = AgentSessionToolStatus::Pending,
                    MaybeUndefined::Undefined => {}
                }
                match &update.capabilities {
                    MaybeUndefined::Value(capabilities) => {
                        tool.cancellable = capabilities.cancel.is_some()
                    }
                    MaybeUndefined::Null => tool.cancellable = false,
                    MaybeUndefined::Undefined => {}
                }
                patch(
                    &mut tool.arguments,
                    &update
                        .raw_input
                        .clone()
                        .map_value(talos_types::ToolArguments::from),
                );
                let content = output.result_content(&update).await?;
                match &update.locations {
                    MaybeUndefined::Value(locations) => {
                        tool.locations = locations
                            .iter()
                            .map(|location| AgentToolLocation {
                                path: location.path.0.to_string_lossy().into_owned(),
                                line: location.line.map(std::num::NonZeroU32::get),
                            })
                            .collect()
                    }
                    MaybeUndefined::Null => tool.locations.clear(),
                    MaybeUndefined::Undefined => {}
                }
                if !update.content.is_undefined() {
                    tool.references = match &update.content {
                        MaybeUndefined::Value(blocks) => blocks
                            .iter()
                            .filter_map(|block| match block {
                                ToolCallContent::Terminal(terminal) => {
                                    Some(AgentToolReference::Terminal {
                                        terminal_id: terminal.terminal_id.0.to_string(),
                                    })
                                }
                                ToolCallContent::Session(session) => {
                                    Some(AgentToolReference::Child {
                                        session_id: session.session_id.0.to_string(),
                                    })
                                }
                                _ => None,
                            })
                            .collect(),
                        _ => Vec::new(),
                    };
                }
                if let Some(content) = content {
                    tool.result = Some(AgentToolResult {
                        metrics: None,
                        call_id: tool.tool_call_id.clone(),
                        tool_name: crate::tools::value(update.name.clone())
                            .or_else(|| tool.title.clone())
                            .unwrap_or_else(|| "External tool".into()),
                        content,
                        is_error: tool.status == AgentSessionToolStatus::Failed,
                    });
                }
            }
            SessionUpdate::TerminalUpdate(update) => {
                self.terminals.update(update.clone())?;
                self.terminals.bound_snapshot_output();
                *terminals = self.terminals.snapshots();
            }
            SessionUpdate::TerminalOutputChunk(chunk) => {
                self.terminals.chunk(chunk.clone())?;
                self.terminals.bound_snapshot_output();
                *terminals = self.terminals.snapshots();
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
    pub(crate) fn retain(
        &mut self,
        tools: &[AgentSessionTool],
        terminals: &[AgentSessionTerminal],
    ) {
        self.tools
            .retain(|id, _| tools.iter().any(|tool| tool.tool_call_id == *id));
        self.terminals.retain(
            &terminals
                .iter()
                .map(|terminal| terminal.terminal_id.clone())
                .collect(),
        );
    }
}
