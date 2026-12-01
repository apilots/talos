use std::collections::{HashMap, HashSet};

use agent_client_protocol::schema::MaybeUndefined;
use agent_client_protocol::{v1, v2};
use talos_agent::{AgentEventSink, AgentMessageBlockHandle, AgentMessageHandle, AgentResult};
use talos_agent_api::{
    AgentMessageBlockContent, AgentMessageBlockStatus as Status, AgentMessageRole,
    AgentMessageStatus, AgentToolCall, AgentToolCallArguments, AgentToolResult,
};
use talos_tools::runtimes::fs_diff::{build_file_diff_item, FileDiffInput};
use talos_types::talos::{TalosContentItem, TalosToolFileDiff};

#[derive(Default)]
pub(crate) struct Tools {
    open: HashMap<String, Tool>,
    finished: HashSet<String>,
}

struct Tool {
    call: AgentMessageBlockHandle,
    name: String,
    content: Vec<TalosContentItem>,
}

pub(crate) struct ToolUpdate {
    id: String,
    name: Option<String>,
    input: Option<serde_json::Value>,
    status: Option<Status>,
    content: Option<Vec<TalosContentItem>>,
}

impl Tools {
    pub(crate) async fn update(
        &mut self,
        sink: &AgentEventSink,
        parent: &AgentMessageHandle,
        update: ToolUpdate,
    ) -> AgentResult<()> {
        if self.finished.contains(&update.id) {
            return Ok(());
        }
        let tool = match self.open.entry(update.id.clone()) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let name = update.name.unwrap_or_else(|| "External tool".to_owned());
                let call = sink
                    .start_block(
                        parent,
                        AgentMessageBlockContent::ToolCall(AgentToolCall {
                            call_id: update.id.clone(),
                            name: name.clone(),
                            arguments: AgentToolCallArguments::Complete {
                                value: update.input.unwrap_or_default().into(),
                            },
                            progress: Vec::new(),
                        }),
                    )
                    .await?;
                entry.insert(Tool {
                    call,
                    name,
                    content: Vec::new(),
                })
            }
        };
        if let Some(content) = update.content {
            tool.content = content;
        }
        if let Some(status) = update.status {
            self.finish_one(sink, update.id, status).await?;
        }
        Ok(())
    }

    pub(crate) fn chunk(&mut self, chunk: v2::schema::ToolCallContentChunk) {
        if let Some(tool) = self.open.get_mut(chunk.tool_call_id.0.as_ref()) {
            tool.content.extend(v2_content(chunk.content));
        }
    }

    pub(crate) async fn finish(
        &mut self,
        sink: &AgentEventSink,
        status: Status,
    ) -> AgentResult<()> {
        for id in self.open.keys().cloned().collect::<Vec<_>>() {
            self.finish_one(sink, id, status).await?;
        }
        Ok(())
    }

    async fn finish_one(
        &mut self,
        sink: &AgentEventSink,
        id: String,
        status: Status,
    ) -> AgentResult<()> {
        let tool = self.open.remove(&id).expect("open ACP tool");
        self.finished.insert(id.clone());
        sink.complete_block(&tool.call, status).await?;
        if tool.content.is_empty() {
            return Ok(());
        }
        let message = sink.start_message(AgentMessageRole::Tool).await?;
        let block = sink
            .start_block(
                &message,
                AgentMessageBlockContent::ToolResult(AgentToolResult {
                    metrics: None,
                    call_id: id,
                    tool_name: tool.name,
                    content: tool.content,
                    is_error: status == Status::Failed,
                }),
            )
            .await?;
        sink.complete_block(&block, status).await?;
        let status = match status {
            Status::Completed => AgentMessageStatus::Completed,
            Status::Failed => AgentMessageStatus::Failed,
            _ => AgentMessageStatus::Cancelled,
        };
        sink.complete_message(&message, status).await
    }
}

impl From<v1::schema::ToolCall> for ToolUpdate {
    fn from(call: v1::schema::ToolCall) -> Self {
        Self {
            id: call.tool_call_id.0.to_string(),
            name: call.name.or(Some(call.title)),
            input: call.raw_input,
            status: v1_status(call.status),
            content: Some(call.content.into_iter().filter_map(v1_content).collect()),
        }
    }
}

impl From<v1::schema::ToolCallUpdate> for ToolUpdate {
    fn from(update: v1::schema::ToolCallUpdate) -> Self {
        Self {
            id: update.tool_call_id.0.to_string(),
            name: update.fields.name.or(update.fields.title),
            input: update.fields.raw_input,
            status: update.fields.status.and_then(v1_status),
            content: update
                .fields
                .content
                .map(|blocks| blocks.into_iter().filter_map(v1_content).collect()),
        }
    }
}

impl From<v2::schema::ToolCallUpdate> for ToolUpdate {
    fn from(update: v2::schema::ToolCallUpdate) -> Self {
        use v2::schema::ToolCallStatus::*;
        Self {
            id: update.tool_call_id.0.to_string(),
            name: value(update.name).or_else(|| value(update.title)),
            input: value(update.raw_input),
            status: match update.status {
                MaybeUndefined::Value(Completed) => Some(Status::Completed),
                MaybeUndefined::Value(Failed) => Some(Status::Failed),
                MaybeUndefined::Value(Cancelled) => Some(Status::Cancelled),
                _ => None,
            },
            content: match update.content {
                MaybeUndefined::Value(blocks) => {
                    Some(blocks.into_iter().flat_map(v2_content).collect())
                }
                MaybeUndefined::Null => Some(Vec::new()),
                MaybeUndefined::Undefined => None,
            },
        }
    }
}

pub(crate) fn value<T>(patch: MaybeUndefined<T>) -> Option<T> {
    match patch {
        MaybeUndefined::Value(value) => Some(value),
        _ => None,
    }
}

fn v1_status(status: v1::schema::ToolCallStatus) -> Option<Status> {
    match status {
        v1::schema::ToolCallStatus::Completed => Some(Status::Completed),
        v1::schema::ToolCallStatus::Failed => Some(Status::Failed),
        _ => None,
    }
}

fn v1_content(content: v1::schema::ToolCallContent) -> Option<TalosContentItem> {
    use v1::schema::{ContentBlock, ToolCallContent};
    match content {
        ToolCallContent::Content(block) => match block.content {
            ContentBlock::Text(text) => Some(TalosContentItem::Text { text: text.text }),
            _ => None,
        },
        ToolCallContent::Diff(diff) => Some(build_file_diff_item(FileDiffInput {
            path: &diff.path.to_string_lossy(),
            old_path: None,
            original: diff.old_text.as_deref().unwrap_or_default(),
            updated: &diff.new_text,
        })),
        _ => None,
    }
}

fn v2_content(content: v2::schema::ToolCallContent) -> Vec<TalosContentItem> {
    use v2::schema::{ContentBlock, DiffChangeOperation::*, ToolCallContent};
    match content {
        ToolCallContent::Content(block) => match block.content {
            ContentBlock::Text(text) => vec![TalosContentItem::Text { text: text.text }],
            _ => Vec::new(),
        },
        ToolCallContent::Diff(diff) => {
            let files = diff
                .changes
                .into_iter()
                .filter_map(|change| {
                    let (path, old_path) = match change.operation {
                        Add(change) | Delete(change) | Modify(change) => (change.path, None),
                        Move(change) | Copy(change) => (
                            change.path,
                            Some(change.old_path.0.to_string_lossy().into_owned()),
                        ),
                        _ => return None,
                    };
                    Some(TalosToolFileDiff {
                        path: path.0.to_string_lossy().into_owned(),
                        old_path,
                        hunks: Vec::new(),
                        truncated: false,
                    })
                })
                .collect::<Vec<_>>();
            let mut items = Vec::new();
            if !files.is_empty() {
                items.push(TalosContentItem::Diff { files });
            }
            if let Some(patch) = diff.patch {
                items.push(TalosContentItem::Text { text: patch.text });
            }
            items
        }
        _ => Vec::new(),
    }
}
