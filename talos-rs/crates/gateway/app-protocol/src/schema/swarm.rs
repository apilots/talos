use super::typescript;

fn declarations() -> Vec<(String, String)> {
    typescript::declarations!(
        talos_types::swarm::SwarmPlan,
        talos_types::swarm::PlanMember,
        talos_types::swarm::MemberRole,
        talos_types::swarm::Revision,
        talos_types::swarm::BoardPageRequest,
        talos_types::swarm::BoardPost,
        talos_types::swarm::BoardPage,
        talos_types::swarm::TaskStatus,
        talos_types::swarm::Reservation,
        talos_types::swarm::TaskSnapshot,
        talos_types::swarm::MemberProgress,
        talos_types::swarm::MemberState,
        talos_types::swarm::SwarmListRequest,
        talos_types::swarm::SwarmListResponse,
        talos_types::swarm::SwarmStartRequest,
        talos_types::swarm::OwnerAction,
        talos_types::swarm::PlanDecision,
        talos_types::swarm::SwarmGetRequest,
        talos_types::swarm::SwarmBoardListRequest,
        talos_types::swarm::SwarmDecideRequest,
    )
}

pub(super) fn imports() -> String {
    typescript::imports("swarm", declarations())
}

pub fn generate_typescript() -> String {
    typescript::generate(declarations(), "")
}
