//! Commands for a bound Session's durable Goal and Loop owner.
use talos_types::{
    AgentTurnRef, AutomationAction, AutomationControlResult, AutomationInputOrigin,
    AutomationListRequest, AutomationListResponse, AutomationMode, LoopWakeDecision,
    SessionAutomationSnapshot, SessionGoal, SessionLoop,
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutomationImport {
    pub goals: Vec<SessionGoal>,
    pub loops: Vec<ImportedLoop>,
    pub turns: Vec<ImportedOrigin>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedLoop {
    pub definition: SessionLoop,
    pub activation_turn_id: Option<String>,
    pub activation_call_id: Option<String>,
    pub pending_turn_id: Option<String>,
    pub cleared: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedOrigin {
    pub turn_id: String,
    pub input: AutomationInputOrigin,
    pub accounted_tokens: u64,
    pub loop_decision: Option<LoopWakeDecision>,
}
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
    Import(AutomationImport),
    Watch(u64),
    Notice(AgentTurnRef),
    Select,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerAutomationReply {
    pub snapshot: SessionAutomationSnapshot,
    pub result: Option<AutomationControlResult>,
    pub list: Option<AutomationListResponse>,
    pub revision: u64,
    pub notice: Option<AutomationMode>,
}
