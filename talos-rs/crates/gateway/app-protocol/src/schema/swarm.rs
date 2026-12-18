use super::typescript;

fn declarations() -> Vec<(String, String)> {
    typescript::declarations!(
        talos_types::SwarmStatus,
        talos_types::SwarmMemberRole,
        talos_types::SwarmWorkspaceMode,
        talos_types::SwarmMemberActivityState,
        talos_types::SwarmBoardPostKind,
        talos_types::SwarmBoardPostOutcome,
        talos_types::SwarmBudget,
        talos_types::SwarmPlanMemberSpec,
        talos_types::SwarmPlanPreview,
        talos_types::SwarmLandingEvidence,
        talos_types::SwarmCheckEvidence,
        talos_types::SwarmEvidence,
        talos_types::SwarmSummary,
        talos_types::SwarmMemberInfo,
        talos_types::SwarmBoardPost,
        talos_types::SwarmCardNotice,
        talos_types::SwarmStartRequest,
        talos_types::SwarmStartResponse,
        talos_types::SwarmConfirmRequest,
        talos_types::SwarmConfirmResponse,
        talos_types::SwarmListRequest,
        talos_types::SwarmListResponse,
        talos_types::SwarmGetRequest,
        talos_types::SwarmGetResponse,
        talos_types::SwarmBoardListRequest,
        talos_types::SwarmBoardListResponse,
        talos_types::SwarmMessageMemberRequest,
        talos_types::SwarmMessageMemberResponse,
        talos_types::SwarmMemberModelRequest,
        talos_types::SwarmMemberModelResponse,
        talos_types::SwarmCancelRequest,
        talos_types::SwarmCancelResponse,
        talos_types::SwarmResumeRequest,
        talos_types::SwarmResumeResponse,
    )
}

pub(super) fn imports() -> String {
    typescript::imports("swarm", declarations())
}

pub fn generate_typescript() -> String {
    typescript::generate(declarations(), "AgentPath, ModelSelection")
}
