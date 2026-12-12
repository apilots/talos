use super::typescript;

fn declarations() -> Vec<(String, String)> {
    typescript::declarations!(
        talos_types::AutomationMode,
        talos_types::LoopSchedule,
        talos_types::GoalStatus,
        talos_types::GoalPauseReason,
        talos_types::LoopStatus,
        talos_types::LoopStopReason,
        talos_types::SessionGoal,
        talos_types::SessionLoop,
        talos_types::AutomationTurnOrigin,
        talos_types::AutomationInputOrigin,
        talos_types::SessionAutomationSnapshot,
        talos_types::SessionAutomationReadRequest,
        talos_types::AutomationListEntry,
        talos_types::AutomationListScope,
        talos_types::AutomationListRequest,
        talos_types::AutomationListResponse,
        talos_types::AutomationChangedNotification,
        talos_types::AutomationAction,
        talos_types::GoalAction,
        talos_types::LoopAction,
        talos_types::LoopWakeDecision,
        talos_types::AutomationRequest,
        talos_types::AutomationEffect,
        talos_types::AutomationControlResult,
        talos_types::AutomationObjectRef,
        talos_types::AutomationCommandDescriptor,
        talos_types::AutomationCommandCatalogRequest,
        talos_types::AutomationCommandCatalogResponse,
        talos_types::AutomationCommand,
        talos_types::AutomationCommandResolveRequest,
        talos_types::AutomationCommandResolveResponse,
        talos_types::BuiltinJobId,
        talos_types::BuiltinJobAction,
        talos_types::BuiltinJobOutcome,
        talos_types::BuiltinJobInfo,
        talos_types::BuiltinJobListRequest,
        talos_types::BuiltinJobListResponse,
        talos_types::BuiltinJobControlRequest,
    )
}

pub(super) fn imports() -> String {
    typescript::imports("automation", declarations())
}

pub fn generate_typescript() -> String {
    typescript::generate(declarations(), "ApiError")
}
