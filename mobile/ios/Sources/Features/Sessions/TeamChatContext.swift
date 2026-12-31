import Foundation
import TalosModels

struct TeamChatContext {
    let scope: SessionScope
    let team: AgentTeam
    let members: [AgentMember]
    let member: AgentMember

    var peers: [AgentMember] {
        members.filter {
            $0.id != member.id && $0.teamID == team.id && $0.nodeID == team.nodeID && $0.userID == member.userID
        }
    }

    func selecting(_ peer: AgentMember) -> Self {
        Self(scope: scope, team: team, members: members, member: peer)
    }

    func name(_ id: String) -> String {
        id == member.id ? member.name : peers.first(where: { $0.id == id })?.name ?? id
    }

    @MainActor var service: (any AgentTeamServing)? {
        scope.service as? any AgentTeamServing
    }

    /// Recheck the exact selected identities before asking the member to forward private text.
    @MainActor func checkRecipients(_ selected: [AgentMember]) async throws {
        guard !selected.isEmpty, let service, scope.drafts.isCurrent,
              selected.allSatisfy(peers.contains) else { throw ServiceError.forbidden }
        let roster = try await service.agentMembers(teamID: team.id)
        try Task.checkCancellation()
        guard scope.drafts.isCurrent, ([member] + selected).allSatisfy({ expected in
            roster.contains { current in
                current.id == expected.id && current.name == expected.name && current.userID == member.userID &&
                    current.teamID == team.id && current.nodeID == team.nodeID && current.available && current.enabled &&
                    current.conversationSessionID == expected.conversationSessionID
            }
        }) else { throw ServiceError.forbidden }
    }

    /// A delegated branch can be waiting on work owned by a downstream member.
    @MainActor func workOwner(sessionID: String) async throws -> Self {
        guard let service, scope.drafts.isCurrent else { throw ServiceError.invalidResponse }
        let id = try await service.agentWorkOwner(sessionID: sessionID)
        try Task.checkCancellation()
        guard scope.drafts.isCurrent else { throw CancellationError() }
        if id == member.id { return self }
        guard let owner = peers.first(where: { $0.id == id }) else { throw ServiceError.forbidden }
        return selecting(owner)
    }

    /// Only an explicitly reserved primary may have no session history yet.
    @MainActor func verify(sessionID: String) async throws -> SessionSummary? {
        guard let service, scope.drafts.isCurrent, member.teamID == team.id, member.nodeID == team.nodeID,
              !sessionID.isEmpty, sessionID == member.conversationSessionID else {
            throw ServiceError.invalidResponse
        }
        // These independent metadata reads share the same account and Computer.
        // Fetch the transcript only after both have validated their bindings.
        async let binding = service.verifyAgentSession(agentID: member.id, sessionID: sessionID)
        let current = try await service.agentMember(agentID: member.id)
        guard current.id == member.id, current.nodeID == team.nodeID, current.teamID == team.id,
              current.userID == member.userID, current.conversationSessionID == sessionID,
              current.providerKind == member.providerKind,
              current.enabled == member.enabled, current.available == member.available,
              scope.drafts.isCurrent else { throw ServiceError.invalidResponse }
        try Task.checkCancellation()
        let result = try await binding
        try Task.checkCancellation()
        guard scope.drafts.isCurrent else { throw CancellationError() }
        if let result {
            guard result.id == sessionID, result.providerKind == member.providerKind, result.projectID == nil else {
                throw ServiceError.invalidResponse
            }
        }
        return result
    }
}

extension AgentExchangeMessage {
    func connects(_ member: String, with peer: String) -> Bool {
        member != peer && ((sender == member && recipient == peer) || (sender == peer && recipient == member))
    }
}
