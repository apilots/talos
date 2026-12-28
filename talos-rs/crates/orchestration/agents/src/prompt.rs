//! Private Provider projection. Only admitted provenance selects a payload decoder.
use agent_protocol::AgentInputOrigin;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use talos_agent_api::{
    AgentMessage, AgentMessageBlock,
    AgentMessageBlockContent::UserContent,
    AgentMessageBlockStatus,
    AgentUserContent::{File, Text},
};
use talos_error::{TalosError, TalosResult};
use talos_types::{AutomationListEntry, LoopSchedule};

use crate::{DecisionContext, Review};

pub struct PrimaryInput<'a> {
    pub context: DecisionContext<'a>,
    pub source: PrimarySource<'a>,
    pub routine: Option<&'a AutomationListEntry>,
    pub message: AgentMessage,
}

pub enum PrimarySource<'a> {
    User,
    Agent(&'a AgentInputOrigin),
    Return(&'a AgentInputOrigin),
    Routine,
}

pub struct WorkInput<'a> {
    pub origin: &'a AgentInputOrigin,
    pub message: AgentMessage,
}

pub enum AgentPromptBuilder<'a> {
    Primary(PrimaryInput<'a>),
    Work(WorkInput<'a>),
}

impl<'a> AgentPromptBuilder<'a> {
    pub fn primary(input: PrimaryInput<'a>) -> Self {
        Self::Primary(input)
    }

    pub fn work(input: WorkInput<'a>) -> Self {
        Self::Work(input)
    }

    pub fn build(self) -> TalosResult<AgentMessage> {
        let (mut prefix, mut message) = match self {
            Self::Primary(input) => primary(input)?,
            Self::Work(WorkInput {
                origin,
                mut message,
            }) => {
                let mut prefix = include_str!("work.txt").to_owned();
                json_region(
                    &mut prefix,
                    "source",
                    &json!({
                        "kind": "agent", "origin": "assignment",
                        "sender": origin.sender, "revision": origin.revision,
                    }),
                )?;
                frame(&mut message, "agent-message");
                (prefix, message)
            }
        };
        let files: Vec<_> = message
            .blocks
            .iter()
            .filter_map(|block| match &block.content {
                UserContent(File { file_id }) => Some(file_id),
                _ => None,
            })
            .collect();
        if !files.is_empty() {
            json_region(&mut prefix, "attachments", &files)?;
        }

        // Never move a leading file or merge text across media.
        if let Some(text) = message.blocks.first_mut().and_then(text_mut) {
            text.insert_str(0, &prefix);
        } else {
            message.blocks.insert(
                0,
                AgentMessageBlock {
                    block_id: format!("{}_context", message.message_id),
                    status: AgentMessageBlockStatus::Completed,
                    content: UserContent(Text { text: prefix }),
                    started_at: message.created_at,
                    completed_at: message.completed_at,
                },
            );
        }
        Ok(message)
    }
}

fn primary(input: PrimaryInput<'_>) -> TalosResult<(String, AgentMessage)> {
    let PrimaryInput {
        context,
        source,
        routine,
        mut message,
    } = input;
    let mut prefix = include_str!("primary.txt").to_owned();
    json_region(
        &mut prefix,
        "team",
        &json!({
            "agentId": context.agent_id, "peers": context.peers,
        }),
    )?;
    json_region(&mut prefix, "recent-work", &context.recent_work)?;
    if let Some(routine) = routine {
        let wake_text = match (&source, message.blocks.as_slice()) {
            (
                PrimarySource::Routine,
                [AgentMessageBlock {
                    content: UserContent(Text { text }),
                    ..
                }],
            ) => Some(text.as_str()),
            _ => None,
        };
        json_region(&mut prefix, "routine", &routine_data(routine, wake_text))?;
    }
    let tag = match source {
        PrimarySource::User => "user-input",
        _ => "agent-message",
    };
    let mut source = match source {
        PrimarySource::User => json!({"kind": "user"}),
        PrimarySource::Routine => json!({"kind": "agent", "origin": "routine"}),
        PrimarySource::Agent(origin) => {
            let mut peer = json!({"kind": "agent", "origin": "peer", "sender": origin.sender, "requestId": origin.request_id});
            // Ordinary peer deliveries have revision zero, even for JSON-looking prose.
            if origin.revision != 0 {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Request {
                    review: Review,
                    text: String,
                }
                let text = delivery_text(&mut message)?;
                let request: Request = serde_json::from_str(text).map_err(|_| malformed())?;
                if request.review.revision != origin.revision {
                    return Err(malformed());
                }
                *text = request.text;
                peer["review"] = json!(request.review);
            }
            peer
        }
        PrimarySource::Return(origin) => {
            // Keep the Store's ordered, attributed join intact.
            let branches: Vec<serde::de::IgnoredAny> =
                serde_json::from_str(delivery_text(&mut message)?).map_err(|_| malformed())?;
            if branches.is_empty() {
                return Err(malformed());
            }
            json!({"kind": "agent", "origin": "return", "requestId": origin.request_id})
        }
    };
    if let Some(asking) = context.question_from {
        source["questionFrom"] = json!(asking);
    }
    if let Some(requester) = context.requester {
        source["requester"] = json!(requester);
    }
    if !context.ancestors.is_empty() {
        source["ancestors"] = json!(context.ancestors);
    }
    json_region(&mut prefix, "source", &source)?;
    frame(&mut message, tag);
    Ok((prefix, message))
}

fn routine_data(entry: &AutomationListEntry, wake_text: Option<&str>) -> Value {
    let (kind, objective, instruction) = match entry {
        AutomationListEntry::Goal { goal } => (
            "goal",
            goal.objective.as_str(),
            "On completion include a nonempty goalEvidence string in the final reply. If blocked, explain what is missing without claiming completion.",
        ),
        AutomationListEntry::Loop { loop_task } => {
            let instruction = match loop_task.schedule {
                LoopSchedule::FixedInterval { .. } => {
                    "The interval is fixed. Return a reply without scheduling fields."
                }
                LoopSchedule::ModelDecided {} => {
                    r#"In the final reply include loopDecision with {"type":"continue","delayMinutes":5,"reason":"..."} (choose a positive integer delay) or {"type":"stop","reason":"..."}."#
                }
            };
            ("loop", loop_task.prompt.as_str(), instruction)
        }
    };
    let mut data = json!({"kind": kind, "instruction": instruction});
    if wake_text != Some(objective) {
        data["objective"] = json!(objective);
    }
    data
}

fn malformed() -> TalosError {
    TalosError::internal("Malformed Agent delivery")
}

fn delivery_text(message: &mut AgentMessage) -> TalosResult<&mut String> {
    let mut texts = message.blocks.iter_mut().filter_map(text_mut);
    let text = texts.next().ok_or_else(malformed)?;
    if texts.next().is_some() {
        return Err(malformed());
    }
    Ok(text)
}

fn text_mut(block: &mut AgentMessageBlock) -> Option<&mut String> {
    match &mut block.content {
        UserContent(Text { text }) => Some(text),
        _ => None,
    }
}

fn frame(message: &mut AgentMessage, tag: &'static str) {
    for text in message.blocks.iter_mut().filter_map(text_mut) {
        *text = region(tag, text);
    }
}

fn json_region(output: &mut String, tag: &'static str, value: &impl Serialize) -> TalosResult<()> {
    let json = serde_json::to_string(value)
        .map_err(|_| TalosError::internal("Cannot encode Agent prompt"))?;
    output.push_str(&region(tag, &json));
    output.push('\n');
    Ok(())
}

fn region(tag: &'static str, text: &str) -> String {
    let escaped = text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!("<{tag}>{escaped}</{tag}>")
}

#[cfg(test)]
#[path = "prompt_tests.rs"]
mod tests;
