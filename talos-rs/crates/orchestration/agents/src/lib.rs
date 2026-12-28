//! Agent decisions. Authority is supplied by Service and rechecked on commit.
use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use talos_error::{ErrorCode, TalosError, TalosResult};

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
pub enum Decision {
    Reply {
        text: String,
        #[serde(default, rename = "fileIds")]
        file_ids: Vec<String>,
        #[serde(rename = "goalEvidence")]
        goal_evidence: Option<String>,
        #[serde(rename = "loopDecision")]
        loop_decision: Option<talos_types::LoopWakeDecision>,
    },
    Message {
        requests: Vec<Message>,
    },
    Assign {
        tasks: Vec<Brief>,
    },
    Continue {
        tasks: Vec<Revision>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Message {
    #[serde(default)]
    pub file_ids: Vec<String>,
    pub agent_id: String,
    pub text: String,
    #[serde(default)]
    pub purpose: Purpose,
    pub review: Option<Review>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Review {
    pub work_id: String,
    pub revision: u64,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Purpose {
    #[default]
    Request,
    Clarification,
    Answer,
    Update,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Brief {
    pub title: Option<String>,
    #[serde(default)]
    pub file_ids: Vec<String>,
    pub objective: String,
    pub project_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Revision {
    #[serde(default)]
    pub file_ids: Vec<String>,
    pub work_id: String,
    pub revision: u64,
    pub objective: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionContext<'a> {
    pub agent_id: &'a str,
    pub question_from: Option<&'a str>,
    pub requester: Option<&'a str>,
    pub peers: Vec<Peer<'a>>,
    pub ancestors: &'a [String],
    pub recent_work: Vec<WorkSummary>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Peer<'a> {
    pub agent_id: &'a str,
    pub name: &'a str,
    pub role: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkSummary {
    pub work_id: String,
    pub revision: u64,
    pub objective: String,
    pub project_id: Option<String>,
    pub outcome: Option<String>,
}

fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "The Agent returned an invalid decision.",
    )
}

impl DecisionContext<'_> {
    /// Context is private and supplied only to the current Provider invocation.
    pub fn prompt(&self) -> TalosResult<String> {
        let context = serde_json::to_string(self).map_err(|_| invalid())?;
        Ok(format!(
            "{}\nVerified context: {context}\nInput:\n",
            include_str!("primary.txt")
        ))
    }

    pub fn decide(&self, output: &str) -> TalosResult<Decision> {
        // Remove at most one complete Markdown wrapper before validating the decision once.
        let output = output.trim_matches([' ', '\t', '\r', '\n']);
        let output = if let Some(fenced) = output.strip_prefix("```") {
            let (language, rest) = fenced.split_once('\n').ok_or_else(invalid)?;
            let (body, closing) = rest.rsplit_once('\n').ok_or_else(invalid)?;
            let language = language.trim();
            if closing != "```" || !(language.is_empty() || language.eq_ignore_ascii_case("json")) {
                return Err(invalid());
            }
            body
        } else {
            output
        };
        let mut value: serde_json::Value = serde_json::from_str(output).map_err(|_| invalid())?;
        if value
            .as_object_mut()
            .and_then(|obj| obj.remove("v"))
            .and_then(|v| v.as_u64())
            != Some(1)
        {
            return Err(invalid());
        }
        let action = serde_json::from_value(value).map_err(|_| invalid())?;
        if let Some(asking) = self.question_from {
            return match action {
                Decision::Reply { text, file_ids, .. } if !text.trim().is_empty() => {
                    Ok(Decision::Message {
                        requests: vec![Message {
                            agent_id: asking.to_owned(),
                            file_ids,
                            text,
                            purpose: Purpose::Answer,
                            review: None,
                        }],
                    })
                }
                Decision::Message { ref requests }
                    if requests.len() == 1
                        && requests[0].purpose == Purpose::Answer
                        && requests[0].review.is_none()
                        && requests[0].agent_id == asking
                        && !requests[0].text.trim().is_empty() =>
                {
                    Ok(action)
                }
                _ => Err(invalid()),
            };
        }
        let mut seen = HashSet::new();
        let valid = match &action {
            Decision::Reply { text, .. } => !text.trim().is_empty(),
            Decision::Assign { tasks } => {
                (1..=8).contains(&tasks.len())
                    && tasks.iter().all(|task| {
                        !task.objective.trim().is_empty()
                            && task
                                .project_id
                                .as_ref()
                                .is_none_or(|id| !id.trim().is_empty())
                    })
            }
            Decision::Message { requests } => {
                // An update alone would leave the caller waiting without a wake source.
                (1..=8).contains(&requests.len())
                    && requests.iter().any(|m| m.purpose != Purpose::Update)
                    && requests.iter().all(|request| {
                        let peer = &request.agent_id;
                        !request.text.trim().is_empty()
                            && self.peers.iter().any(|member| member.agent_id == peer)
                            && self.agent_id != peer
                            && seen.insert(peer)
                            && request.review.as_ref().is_none_or(|review| {
                                request.purpose == Purpose::Request
                                    && self.recent_work.iter().any(|work| {
                                        work.work_id == review.work_id
                                            && work.revision == review.revision
                                            && work.outcome.is_some()
                                    })
                            })
                            && match request.purpose {
                                Purpose::Request => {
                                    self.ancestors.len() < 8 && !self.ancestors.contains(peer)
                                }
                                Purpose::Clarification => {
                                    requests.len() == 1 && self.requester == Some(peer.as_str())
                                }
                                Purpose::Update => self.requester == Some(peer.as_str()),
                                Purpose::Answer => self.question_from == Some(peer.as_str()),
                            }
                    })
            }
            Decision::Continue { tasks } => {
                (1..=8).contains(&tasks.len())
                    && tasks.iter().all(|task| {
                        !task.objective.trim().is_empty()
                            && seen.insert(&task.work_id)
                            && self.recent_work.iter().any(|work| {
                                work.work_id == task.work_id && work.revision == task.revision
                            })
                    })
            }
        };
        if !valid {
            return Err(invalid());
        }
        Ok(action)
    }
}

impl Decision {
    /// Only references from this admission may leave the deciding Primary.
    pub fn files_allowed(&self, available: &[String]) -> bool {
        let allowed = |ids: &[String]| {
            let mut seen = HashSet::new();
            ids.iter()
                .all(|id| available.contains(id) && seen.insert(id))
        };
        match self {
            Self::Reply { file_ids, .. } => allowed(file_ids),
            Self::Assign { tasks } => tasks.iter().all(|task| allowed(&task.file_ids)),
            Self::Continue { tasks } => tasks.iter().all(|task| allowed(&task.file_ids)),
            Self::Message { requests } => requests.iter().all(|m| {
                allowed(&m.file_ids) && (m.file_ids.is_empty() || m.purpose != Purpose::Update)
            }),
        }
    }
}

#[cfg(test)]
#[path = "decision_tests.rs"]
mod tests;
