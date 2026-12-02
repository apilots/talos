//! Bounded cursor announcements owned by the active native root, without a second registry.

use super::*;

#[derive(Default)]
pub(super) struct NativeCursors {
    entries: Vec<StoredCursor>,
}

struct StoredCursor {
    id: CursorId,
    anchor: CursorAnchor,
    capabilities: Option<CursorCapabilities>,
}

impl NativeCursors {
    pub(super) fn update(&mut self, update: &CursorUpdate) -> AgentResult<()> {
        let existing = self
            .entries
            .iter()
            .position(|cursor| cursor.id == update.cursor_id);
        let index = match existing {
            Some(index) => {
                if update
                    .anchor
                    .as_ref()
                    .is_some_and(|anchor| anchor != &self.entries[index].anchor)
                {
                    return Err(invalid("The external Agent changed a native cursor anchor"));
                }
                index
            }
            None => {
                // Patches for an evicted cursor cannot reconstruct its fixed anchor. Keep
                // observation alive and leave that cursor unavailable until reannounced.
                let Some(anchor) = update.anchor.clone() else {
                    return Ok(());
                };
                if self.entries.len() >= MAX_SESSION_ACTIVITY_ENTITIES {
                    self.entries.remove(0);
                }
                self.entries.push(StoredCursor {
                    id: update.cursor_id.clone(),
                    anchor,
                    capabilities: None,
                });
                self.entries.len() - 1
            }
        };
        patch(&mut self.entries[index].capabilities, &update.capabilities);
        Ok(())
    }

    fn snapshot(&self) -> Vec<AgentNativeCursor> {
        self.entries
            .iter()
            .map(|cursor| AgentNativeCursor {
                cursor_id: cursor.id.0.to_string(),
                anchor: anchor(&cursor.anchor),
                capabilities: AgentNativeCursorCapabilities {
                    fork: cursor
                        .capabilities
                        .as_ref()
                        .is_some_and(|caps| caps.fork.is_some()),
                },
            })
            .collect()
    }

    fn require_fork(&self, id: &str) -> AgentResult<()> {
        let cursor = self
            .entries
            .iter()
            .find(|cursor| cursor.id.0.as_ref() == id)
            .ok_or_else(|| {
                invalid("Native fork cursor was not announced on this source session")
            })?;
        if cursor
            .capabilities
            .as_ref()
            .is_none_or(|caps| caps.fork.is_none())
        {
            return Err(invalid("Native source cursor does not permit forking"));
        }
        Ok(())
    }
}

impl Activity {
    pub(crate) async fn native_cursors(&self) -> Vec<AgentNativeCursor> {
        self.state.lock().await.native_cursors.snapshot()
    }

    pub(crate) async fn require_fork_cursor(
        &self,
        source: &SessionId,
        id: &str,
    ) -> AgentResult<()> {
        if !self.is_root(source) {
            return Err(invalid(
                "Open the native source before selecting one of its announced fork cursors",
            ));
        }
        self.state.lock().await.native_cursors.require_fork(id)
    }
}

fn invalid(message: &'static str) -> talos_error::TalosError {
    talos_error::TalosError::new(talos_error::ErrorCode::InvalidRequest, message)
}

fn position(position: &CursorAnchorPosition) -> AgentNativeCursorPosition {
    match position {
        CursorAnchorPosition::Before => AgentNativeCursorPosition::Before,
        CursorAnchorPosition::After => AgentNativeCursorPosition::After,
        CursorAnchorPosition::Other(kind) => {
            AgentNativeCursorPosition::Unsupported { kind: kind.clone() }
        }
        _ => AgentNativeCursorPosition::Unsupported {
            kind: "unknown".into(),
        },
    }
}

fn anchor(anchor: &CursorAnchor) -> AgentNativeCursorAnchor {
    match anchor {
        CursorAnchor::UserMessage(value) => AgentNativeCursorAnchor::UserMessage {
            message_id: value.message_id.0.to_string(),
            position: position(&value.position),
        },
        CursorAnchor::AgentMessage(value) => AgentNativeCursorAnchor::AgentMessage {
            message_id: value.message_id.0.to_string(),
            position: position(&value.position),
        },
        CursorAnchor::AgentThought(value) => AgentNativeCursorAnchor::AgentThought {
            message_id: value.message_id.0.to_string(),
            position: position(&value.position),
        },
        CursorAnchor::SessionMessage(value) => AgentNativeCursorAnchor::SessionMessage {
            message_id: value.message_id.0.to_string(),
            position: position(&value.position),
        },
        CursorAnchor::ToolCall(value) => AgentNativeCursorAnchor::ToolCall {
            tool_call_id: value.tool_call_id.0.to_string(),
            position: position(&value.position),
        },
        CursorAnchor::Compaction(value) => AgentNativeCursorAnchor::Compaction {
            compaction_id: value.compaction_id.0.to_string(),
            position: position(&value.position),
        },
        CursorAnchor::Other(value) => AgentNativeCursorAnchor::Unsupported {
            kind: value.type_.clone(),
        },
        _ => AgentNativeCursorAnchor::Unsupported {
            kind: "unknown".into(),
        },
    }
}

#[cfg(test)]
#[path = "native_cursors_tests.rs"]
mod tests;
