//! Session automation, goal loop, and native job ownership.

mod action_authorization;
mod actions;
mod dispatch;
mod goals;
mod goals_facade;
pub(crate) mod jobs;
mod jobs_facade;
mod jobs_port;
mod management;
pub(crate) mod route;
mod scheduler;
pub(crate) mod session;
mod settlement;
mod skills;
pub(crate) mod tool;
mod user;

pub(super) use crate::turns::{AgentExecutionDriver, TurnService};
pub(super) use agent_protocol::AgentContext;
pub use jobs::NativeJobService;
pub use jobs_port::{
    NativeJobFuture, NativeJobHost, NativeJobPauseUpdate, NativeJobRuntime, ResolvedNativeJobs,
};
pub(crate) use route::AutomationRoute;
#[cfg(test)]
pub(crate) use session::next_due_at;
pub(crate) use session::{
    automation_object, AutomationCaller, AutomationSkillResolver, SessionAutomationService,
};
pub(in crate::automation) use session::{
    changed_revision, conflict, invalid, next_due, next_revision,
};
pub(super) use std::sync::{Arc, Weak};
pub(super) use std::time::Duration;
pub(super) use talos_agent_api::{
    ActiveTurnState, AgentEvent, AgentEventPayload, AgentMessageBlockContent, AgentRunMetrics,
    AgentTurnRef,
};
pub(super) use talos_error::{ErrorCode, TalosError, TalosResult};
pub(super) use talos_store::session::SessionRecord;
pub(super) use talos_types::*;

#[cfg(test)]
mod goal_loop {
    #[path = "facade_tests.rs"]
    mod facade_tests;
}
#[cfg(test)]
mod owner_tests;
