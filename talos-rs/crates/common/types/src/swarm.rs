//! Swarm plan and private, single-turn board channel. Routing and sender identity belong to the host.
use serde::{Deserialize, Serialize};
use talos_error::{ErrorCode, TalosError, TalosResult};

pub const ROLE_SOCKET_ENV: &str = "TALOS_SWARM_SOCKET";
pub const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_PAGE_SIZE: u32 = 50;
pub const MAX_BODY_BYTES: usize = 4096;

pub const MAX_MEMBER_ID_BYTES: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SwarmPlan {
    pub members: Vec<PlanMember>,
    pub success_criteria: Vec<String>,
    pub cost_warning: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SwarmPlanMember")]
#[ts(rename = "SwarmPlanMember", rename_all = "camelCase")]
pub struct PlanMember {
    pub member_id: String,
    pub name: String,
    pub responsibility: String,
    pub role: MemberRole,
    pub depends_on: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SwarmMemberRole")]
#[ts(rename = "SwarmMemberRole", rename_all = "camelCase")]
pub enum MemberRole {
    Worker,
    Verifier,
    Integrator,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SwarmRevision")]
#[ts(rename = "SwarmRevision", rename_all = "camelCase")]
pub struct Revision {
    #[ts(type = "number")]
    pub objective_revision: u64,
    #[ts(type = "number")]
    pub plan_revision: u64,
}

#[derive(
    Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SwarmBoardPageRequest")]
#[ts(rename = "SwarmBoardPageRequest", rename_all = "camelCase")]
pub struct BoardPageRequest {
    #[ts(type = "number | null")]
    pub after_seq: Option<u64>,
    #[ts(type = "number | null")]
    pub before_seq: Option<u64>,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoardPostRequest {
    pub client_request_id: String,
    pub expected_revision: Revision,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum BoardRequest {
    Read(BoardPageRequest),
    Post(BoardPostRequest),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SwarmBoardPost")]
#[ts(rename = "SwarmBoardPost", rename_all = "camelCase")]
pub struct BoardPost {
    #[ts(type = "number")]
    pub seq: u64,
    pub sender: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SwarmBoardPage")]
#[ts(rename = "SwarmBoardPage", rename_all = "camelCase")]
pub struct BoardPage {
    pub posts: Vec<BoardPost>,
    #[ts(type = "number")]
    pub latest_seq: u64,
    pub has_more: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum BoardReply {
    Success(BoardPage),
    Error(talos_error::ApiError),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Role {
    Coordinator,
    Member {
        member_id: String,
        assignment_id: String,
    },
}

/// Trusted execution state supplied by Service. Never deserialize it from a role request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoleScope {
    pub account_id: String,
    pub computer_id: String,
    pub session_id: String,
    pub generation: u64,
    pub turn_id: String,
    pub task_id: String,
    pub revision: Revision,
    pub role: Role,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.trim() == id && !id.contains(char::is_control)
}

impl RoleScope {
    pub fn validate(&self) -> TalosResult<()> {
        let role_valid = match &self.role {
            Role::Coordinator => true,
            Role::Member {
                member_id,
                assignment_id,
            } => {
                member_id.len() <= MAX_MEMBER_ID_BYTES
                    && valid_id(member_id)
                    && valid_id(assignment_id)
            }
        };
        if !role_valid
            || [
                &self.account_id,
                &self.computer_id,
                &self.session_id,
                &self.turn_id,
                &self.task_id,
            ]
            .iter()
            .any(|id| !valid_id(id))
        {
            return Err(TalosError::authorization_denied());
        }
        Ok(())
    }
}

impl BoardRequest {
    pub fn validate(&self, current: &Revision) -> TalosResult<()> {
        match self {
            BoardRequest::Read(page) => {
                if (page.after_seq.is_some() && page.before_seq.is_some())
                    || page
                        .limit
                        .is_some_and(|limit| !(1..=MAX_PAGE_SIZE).contains(&limit))
                {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Invalid Swarm board page.",
                    ));
                }
            }
            BoardRequest::Post(post) => {
                if post.client_request_id.len() > 128
                    || !valid_id(&post.client_request_id)
                    || post.body.len() > MAX_BODY_BYTES
                    || post.body.trim().is_empty()
                    || post.body.contains('\0')
                {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Invalid Swarm board post.",
                    ));
                }
                if &post.expected_revision != current {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "Stale Swarm revision.",
                    ));
                }
            }
        }
        Ok(())
    }
}

mod control;
pub use control::*;
