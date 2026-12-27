//! Private, single-turn board channel. Routing and sender identity belong to the host.
use serde::{Deserialize, Serialize};

pub const ROLE_SOCKET_ENV: &str = "TALOS_SWARM_SOCKET";
pub const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_PAGE_SIZE: u32 = 50;
pub const MAX_BODY_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Revision {
    pub objective_revision: u64,
    pub plan_revision: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoardPageRequest {
    pub after_seq: Option<u64>,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoardPost {
    pub seq: u64,
    pub sender: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoardPage {
    pub posts: Vec<BoardPost>,
    pub latest_seq: u64,
    pub has_more: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum BoardReply {
    Success(BoardPage),
    Error(talos_error::ApiError),
}
