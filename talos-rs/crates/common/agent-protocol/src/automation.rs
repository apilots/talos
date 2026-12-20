//! Commands for a bound Session's durable Goal and Loop owner.
use talos_types::{
    AutomationAction, AutomationControlResult, AutomationListRequest, AutomationListResponse,
    SessionAutomationSnapshot,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerAutomationCommand {
    pub owner: String,
    pub action: WorkerAutomationAction,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerAutomationAction {
    Snapshot,
    Execute(AutomationAction),
    List(AutomationListRequest),
    Watch(u64),
    Select,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerAutomationReply {
    pub snapshot: SessionAutomationSnapshot,
    pub result: Option<AutomationControlResult>,
    pub list: Option<AutomationListResponse>,
    pub revision: u64,
}
