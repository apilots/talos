use super::*;
use agent_client_protocol::v1;

impl Activity {
    pub(crate) async fn legacy_tool(
        &self,
        session_id: &v1::schema::SessionId,
        update: &v1::schema::ToolCallUpdate,
    ) -> AgentResult<v1::schema::ToolCall> {
        self.bind(session_id.0.to_string())?;
        let id = update.tool_call_id.0.to_string();
        let mut state = self.state.lock().await;
        let stored = state
            .legacy_tools
            .entry(id.clone())
            .or_insert_with(|| v1::schema::ToolCall::new(id.clone(), String::new()));
        stored.update(update.fields.clone());
        let full = stored.clone();
        let mut mapped = ToolCallUpdate::new(id.clone());
        if !full.title.is_empty() {
            mapped.title = MaybeUndefined::Value(full.title.clone());
        }
        if let Some(name) = &full.name {
            mapped.name = MaybeUndefined::Value(name.clone());
        }
        if let Some(input) = &full.raw_input {
            mapped.raw_input = MaybeUndefined::Value(input.clone());
        }
        mapped.status = MaybeUndefined::Value(match &full.status {
            v1::schema::ToolCallStatus::Pending => ToolCallStatus::Pending,
            v1::schema::ToolCallStatus::InProgress => ToolCallStatus::InProgress,
            v1::schema::ToolCallStatus::Completed => ToolCallStatus::Completed,
            v1::schema::ToolCallStatus::Failed => ToolCallStatus::Failed,
            _ => {
                return Err(talos_error::TalosError::new(
                    talos_error::ErrorCode::ProviderUnavailable,
                    "External Agent returned an unsupported tool status",
                ))
            }
        });
        let notification = UpdateSessionNotification::new(
            session_id.0.to_string(),
            SessionUpdate::ToolCallUpdate(mapped),
        );
        state
            .ownership
            .observe(&notification, session_id.0.as_ref())?;
        let State {
            snapshot, entities, ..
        } = &mut *state;
        entities
            .update(
                &notification.update,
                &mut snapshot.tools,
                &mut snapshot.terminals,
                &self.output,
            )
            .await?;
        let tool = snapshot
            .tools
            .iter_mut()
            .find(|tool| tool.tool_call_id == id)
            .expect("applied legacy tool");
        tool.locations = full
            .locations
            .iter()
            .map(|location| AgentToolLocation {
                path: location.path.to_string_lossy().into_owned(),
                line: location.line,
            })
            .collect();
        let mut content = Vec::new();
        for block in &full.content {
            content.extend(self.output.v1_tool(block.clone()).await?);
        }
        if let Some(raw) = &full.raw_output {
            content.push(talos_types::TalosContentItem::Json {
                value: raw.clone().into(),
            });
        }
        if !content.is_empty() {
            tool.result = Some(AgentToolResult {
                call_id: id,
                tool_name: full
                    .name
                    .clone()
                    .or_else(|| tool.title.clone())
                    .unwrap_or_else(|| "External tool".into()),
                content,
                is_error: tool.status == AgentSessionToolStatus::Failed,
                metrics: None,
            });
        } else {
            tool.result = None;
        }
        state.trim_finished();
        self.sink.record(state.snapshot.clone()).await?;
        Ok(full)
    }
}
