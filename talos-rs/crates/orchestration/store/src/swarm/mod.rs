//! SQLite-backed persistence for Swarms, members, and the append-only Board.

mod board;
mod store;
mod types;

#[cfg(test)]
#[path = "board_tests.rs"]
mod board_tests;
#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;

pub use store::{DatabaseSwarmStore, SwarmStore};
pub use types::{
    AddMemberParams, AppendBoardPostParams, BoardListQuery, CreateSwarmParams, CreateSwarmResult,
    MemberStateUpdate, ReopenSwarmParams, SwarmMemberRecord, SwarmRecord,
};
