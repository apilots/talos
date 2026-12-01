use agent_client_protocol::{schema::MaybeUndefined, v1, v2};
use std::collections::{HashMap, HashSet};
use talos_agent::{AgentEventSink, AgentMessageHandle, AgentResult};
use talos_agent_api::{
    AgentMessageBlockContent, AgentMessageBlockStatus as Status, AgentMessageRole,
    AgentMessageStatus, AgentToolCall, AgentToolCallArguments, AgentToolResult,
};
use talos_tools::runtimes::fs_diff::{build_file_diff_item, FileDiffInput};
use talos_types::talos::{TalosContentItem, TalosToolFileDiff};

#[derive(Default)]
pub(crate) struct Tools {
    finished: HashSet<String>,
    pending: HashMap<String, v2::schema::ToolCallUpdate>,
}

pub(crate) struct ToolUpdate {
    id: String,
    name: Option<String>,
    input: Option<serde_json::Value>,
    status: Status,
    content: Vec<TalosContentItem>,
}

impl Tools {
    pub(crate) async fn buffer(
        &mut self,
        update: v2::schema::ToolCallUpdate,
        output: &crate::output::Output,
    ) -> AgentResult<Option<ToolUpdate>> {
        let id = update.tool_call_id.0.to_string();
        if self.finished.contains(&id) {
            return Ok(None);
        }
        let pending = self
            .pending
            .entry(id.clone())
            .or_insert_with(|| v2::schema::ToolCallUpdate::new(id.clone()));
        pending.apply_update(update);
        let status = match &pending.status {
            MaybeUndefined::Value(v2::schema::ToolCallStatus::Completed) => Status::Completed,
            MaybeUndefined::Value(v2::schema::ToolCallStatus::Failed) => Status::Failed,
            MaybeUndefined::Value(v2::schema::ToolCallStatus::Cancelled) => Status::Cancelled,
            _ => return Ok(None),
        };
        let stored = self.pending.remove(&id).expect("final ACP tool state");
        let content = output.result_content(&stored).await?.unwrap_or_default();
        Ok(Some(ToolUpdate {
            id,
            name: value(stored.name).or_else(|| value(stored.title)),
            input: value(stored.raw_input),
            status,
            content,
        }))
    }

    pub(crate) async fn v1(
        &mut self,
        call: v1::schema::ToolCall,
        output: &crate::output::Output,
    ) -> AgentResult<Option<ToolUpdate>> {
        let Some(status) = v1_status(call.status) else {
            return Ok(None);
        };
        let id = call.tool_call_id.0.to_string();
        if self.finished.contains(&id) {
            return Ok(None);
        }
        let mut content = Vec::new();
        for block in call.content {
            content.extend(output.v1_tool(block).await?);
        }
        if let Some(raw) = call.raw_output {
            content.push(TalosContentItem::Json { value: raw.into() });
        }
        Ok(Some(ToolUpdate {
            id,
            name: call
                .name
                .or_else(|| (!call.title.is_empty()).then_some(call.title)),
            input: call.raw_input,
            status,
            content,
        }))
    }

    pub(crate) fn chunk(&mut self, chunk: v2::schema::ToolCallContentChunk) {
        if self.finished.contains(chunk.tool_call_id.0.as_ref()) {
            return;
        }
        let pending = self
            .pending
            .entry(chunk.tool_call_id.0.to_string())
            .or_insert_with(|| v2::schema::ToolCallUpdate::new(chunk.tool_call_id));
        match &mut pending.content {
            MaybeUndefined::Value(content) => content.push(chunk.content),
            content => *content = MaybeUndefined::Value(vec![chunk.content]),
        }
    }

    pub(crate) async fn update(
        &mut self,
        sink: &AgentEventSink,
        parent: &AgentMessageHandle,
        update: ToolUpdate,
    ) -> AgentResult<()> {
        if !self.finished.insert(update.id.clone()) {
            return Ok(());
        }
        let name = update.name.unwrap_or_else(|| "External tool".into());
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
        sink.complete_block(&call, update.status).await?;
        if update.content.is_empty() {
            return Ok(());
        }
        let message = sink.start_message(AgentMessageRole::Tool).await?;
        let result = sink
            .start_block(
                &message,
                AgentMessageBlockContent::ToolResult(AgentToolResult {
                    metrics: None,
                    call_id: update.id,
                    tool_name: name,
                    content: update.content,
                    is_error: update.status == Status::Failed,
                }),
            )
            .await?;
        sink.complete_block(&result, update.status).await?;
        let status = match update.status {
            Status::Completed => AgentMessageStatus::Completed,
            Status::Failed => AgentMessageStatus::Failed,
            _ => AgentMessageStatus::Cancelled,
        };
        sink.complete_message(&message, status).await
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

pub(crate) fn v1_diff(diff: v1::schema::Diff) -> TalosContentItem {
    build_file_diff_item(FileDiffInput {
        path: &diff.path.to_string_lossy(),
        old_path: None,
        original: diff.old_text.as_deref().unwrap_or_default(),
        updated: &diff.new_text,
    })
}

pub(crate) fn v2_content(content: v2::schema::ToolCallContent) -> Vec<TalosContentItem> {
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
                    use talos_types::TalosFileChangeOperation as Operation;
                    let (path, old_path, operation) = match change.operation {
                        Add(change) => (change.path, None, Operation::Add),
                        Delete(change) => (change.path, None, Operation::Delete),
                        Modify(change) => (change.path, None, Operation::Modify),
                        Move(change) => (
                            change.path,
                            Some(change.old_path.0.to_string_lossy().into_owned()),
                            Operation::Move,
                        ),
                        Copy(change) => (
                            change.path,
                            Some(change.old_path.0.to_string_lossy().into_owned()),
                            Operation::Copy,
                        ),
                        _ => return None,
                    };
                    Some(TalosToolFileDiff {
                        path: path.0.to_string_lossy().into_owned(),
                        old_path,
                        operation: Some(operation),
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
