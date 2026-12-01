use super::{
    AgentBackgroundWork, AgentSessionActivity, AgentSessionMessage, AgentSessionMessageKind,
    AgentSessionTerminal, AgentSessionTool, MAX_SESSION_ACTIVITY_ENTITIES,
    MAX_SESSION_TERMINAL_OUTPUT_BYTES,
};
use std::collections::{HashMap, HashSet};
use talos_error::{ErrorCode, TalosError, TalosResult};

impl AgentSessionActivity {
    /// Validate bounded, session-local entities and immutable parent associations.
    pub fn validate(&self) -> TalosResult<()> {
        let mut entities = self.presentation.validate()?
            + validate_messages(&self.messages)?
            + self.tools.len()
            + self
                .tools
                .iter()
                .map(|tool| tool.references.len() + tool.locations.len())
                .sum::<usize>()
            + self.terminals.len()
            + self.children.len()
            + self.pending_actions.len();
        for child in &self.children {
            entities += child.presentation.validate()?
                + validate_messages(&child.messages)?
                + child.tools.len()
                + child
                    .tools
                    .iter()
                    .map(|tool| tool.references.len() + tool.locations.len())
                    .sum::<usize>()
                + child.terminals.len();
        }
        if entities > MAX_SESSION_ACTIVITY_ENTITIES {
            return Err(TalosError::new(
                ErrorCode::SessionBudgetExceeded,
                "Session activity exceeds its entity limit.",
            ));
        }
        let tools = validate_tools(&self.tools)?;
        let terminals = validate_terminals(&self.terminals)?;
        let mut children = HashMap::new();
        for child in &self.children {
            if child.session_id.trim().is_empty()
                || children
                    .insert(
                        child.session_id.as_str(),
                        child.parent_session_id.as_deref(),
                    )
                    .is_some()
            {
                return Err(invalid_activity());
            }
        }
        let direct_children = self
            .children
            .iter()
            .filter(|child| child.parent_session_id.is_none())
            .map(|child| child.session_id.as_str())
            .collect();
        validate_background(
            self.background.as_deref(),
            &tools,
            &terminals,
            &direct_children,
        )?;
        for child in &self.children {
            let mut ancestors = HashSet::from([child.session_id.as_str()]);
            let mut parent = child.parent_session_id.as_deref();
            while let Some(id) = parent {
                if !ancestors.insert(id) {
                    return Err(invalid_activity());
                }
                parent = *children.get(id).ok_or_else(invalid_activity)?;
            }
            let tools = validate_tools(&child.tools)?;
            let terminals = validate_terminals(&child.terminals)?;
            let descendants = self
                .children
                .iter()
                .filter(|candidate| {
                    candidate.parent_session_id.as_deref() == Some(&child.session_id)
                })
                .map(|candidate| candidate.session_id.as_str())
                .collect();
            validate_background(
                child.background.as_deref(),
                &tools,
                &terminals,
                &descendants,
            )?;
            if child
                .background
                .as_ref()
                .is_some_and(|work| child.background_running != Some(!work.is_empty()))
            {
                return Err(invalid_activity());
            }
        }
        let mut actions = HashSet::new();
        for action in &self.pending_actions {
            if action.action_id.trim().is_empty() || !actions.insert(action.action_id.as_str()) {
                return Err(invalid_activity());
            }
        }
        Ok(())
    }
}

fn validate_tools(tools: &[AgentSessionTool]) -> TalosResult<HashSet<&str>> {
    let mut ids = HashSet::new();
    for tool in tools {
        for reference in &tool.references {
            let id = match reference {
                super::AgentToolReference::Terminal { terminal_id } => terminal_id,
                super::AgentToolReference::Child { session_id } => session_id,
            };
            if id.trim().is_empty() {
                return Err(invalid_activity());
            }
        }
        if tool
            .locations
            .iter()
            .any(|location| location.path.trim().is_empty())
        {
            return Err(invalid_activity());
        }
        if tool.tool_call_id.trim().is_empty()
            || !ids.insert(tool.tool_call_id.as_str())
            || tool
                .result
                .as_ref()
                .is_some_and(|result| result.call_id != tool.tool_call_id)
        {
            return Err(invalid_activity());
        }
    }
    Ok(ids)
}

fn validate_terminals(terminals: &[AgentSessionTerminal]) -> TalosResult<HashSet<&str>> {
    let mut ids = HashSet::new();
    for terminal in terminals {
        if terminal.terminal_id.trim().is_empty()
            || !ids.insert(terminal.terminal_id.as_str())
            || terminal
                .size
                .as_ref()
                .is_some_and(|size| size.columns == 0 || size.rows == 0)
        {
            return Err(invalid_activity());
        }
        if terminal.output.len() > MAX_SESSION_TERMINAL_OUTPUT_BYTES {
            return Err(TalosError::new(
                ErrorCode::SessionBudgetExceeded,
                "Terminal output exceeds its snapshot limit.",
            ));
        }
    }
    Ok(ids)
}

fn validate_background(
    background: Option<&[AgentBackgroundWork]>,
    tools: &HashSet<&str>,
    terminals: &HashSet<&str>,
    children: &HashSet<&str>,
) -> TalosResult<()> {
    let Some(background) = background else {
        return Ok(());
    };
    if background.len() > MAX_SESSION_ACTIVITY_ENTITIES {
        return Err(TalosError::new(
            ErrorCode::SessionBudgetExceeded,
            "Session activity exceeds its entity limit.",
        ));
    }
    let mut references = HashSet::new();
    for work in background {
        let (kind, id, announced) = match work {
            AgentBackgroundWork::ToolCall { tool_call_id } => {
                ("tool", tool_call_id, tools.contains(tool_call_id.as_str()))
            }
            AgentBackgroundWork::Terminal { terminal_id } => (
                "terminal",
                terminal_id,
                terminals.contains(terminal_id.as_str()),
            ),
            AgentBackgroundWork::Child { session_id } => {
                ("child", session_id, children.contains(session_id.as_str()))
            }
            AgentBackgroundWork::Other { kind } => {
                if kind.trim().is_empty() {
                    return Err(invalid_activity());
                }
                continue;
            }
        };
        if !announced || !references.insert((kind, id)) {
            return Err(invalid_activity());
        }
    }
    Ok(())
}

fn invalid_activity() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Session activity contains an invalid or duplicate entity reference.",
    )
}

fn validate_messages(messages: &[AgentSessionMessage]) -> TalosResult<usize> {
    let mut ids = HashSet::new();
    let mut count = messages.len();
    for message in messages {
        count += message.blocks.len();
        if message.message_id.trim().is_empty()
            || !ids.insert((message.kind, message.message_id.as_str()))
        {
            return Err(invalid_activity());
        }
        for block in &message.blocks {
            let valid = match (message.kind, block) {
                (
                    AgentSessionMessageKind::User,
                    crate::AgentMessageBlockContent::UserContent(_),
                )
                | (
                    AgentSessionMessageKind::Assistant,
                    crate::AgentMessageBlockContent::AssistantText(_),
                )
                | (
                    AgentSessionMessageKind::Reasoning,
                    crate::AgentMessageBlockContent::Reasoning(_),
                ) => true,
                (kind, crate::AgentMessageBlockContent::Attachment(attachment)) => {
                    role_matches(kind, attachment.role)
                        && !attachment.file_id.trim().is_empty()
                        && !attachment.mime_type.trim().is_empty()
                }
                (kind, crate::AgentMessageBlockContent::ResourceReference(reference)) => {
                    role_matches(kind, reference.role) && !reference.uri.trim().is_empty()
                }
                _ => false,
            };
            if !valid {
                return Err(invalid_activity());
            }
        }
    }
    Ok(count)
}

fn role_matches(kind: AgentSessionMessageKind, role: crate::AgentAttachmentRole) -> bool {
    matches!(
        (kind, role),
        (
            AgentSessionMessageKind::User,
            crate::AgentAttachmentRole::User
        ) | (
            AgentSessionMessageKind::Assistant,
            crate::AgentAttachmentRole::Assistant
        ) | (
            AgentSessionMessageKind::Reasoning,
            crate::AgentAttachmentRole::Reasoning
        )
    )
}
