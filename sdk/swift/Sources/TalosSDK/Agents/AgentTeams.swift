import Foundation
import TalosModels
import TalosWire

extension GatewayClient: AgentTeamServing {
    func agentCall<T>(_ operation: () async throws -> T) async throws -> T {
        guard !userID.isEmpty, !nodeID.isEmpty else { throw ServiceError.invalidRequest }
        try Task.checkCancellation()
        do { return try await operation() }
        catch let error as GatewayAPIError { throw error.serviceError }
        catch is DecodingError { throw ServiceError.invalidResponse }
    }

    public func agentTeams() async throws -> [AgentTeam] {
        let result = try await agentCall { try await api.agentTeamList(.init(nodeId: .value(nodeID))) }
        var ids = Set<String>()
        return try result.data.map { team in
            guard ids.insert(team.teamId).inserted else { throw ServiceError.invalidResponse }
            return try projectTeam(team)
        }
    }

    public func createAgentTeam(name: String, teamID: String) async throws -> AgentTeam {
        let title = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard (1...80).contains(title.unicodeScalars.count), !teamID.isEmpty,
              teamID == teamID.trimmingCharacters(in: .whitespacesAndNewlines) else {
            throw ServiceError.invalidRequest
        }
        let team = try await agentCall {
            try await api.agentTeamCreate(.init(name: title, nodeId: .value(nodeID), teamId: .value(teamID)))
        }
        guard team.teamId == teamID else { throw ServiceError.invalidResponse }
        return try projectTeam(team)
    }

    private func projectTeam(_ row: Wire.AgentTeam) throws -> AgentTeam {
        guard row.nodeId == nodeID else { throw ServiceError.forbidden }
        guard !row.teamId.isEmpty else { throw ServiceError.invalidResponse }
        return AgentTeam(id: row.teamId, nodeID: nodeID, name: row.name, isDefault: row.isDefault)
    }

    public func agentMembers(teamID: String?) async throws -> [AgentMember] {
        guard teamID?.isEmpty != true else { throw ServiceError.invalidRequest }
        var result: [AgentMember] = []
        var ids = Set<String>()
        var cursors = Set<String>()
        var cursor: GatewayField<String> = .absent
        while true {
            let page = try await agentCall {
                try await api.agentList(.init(cursor: cursor, limit: .value(100), nodeId: .value(nodeID),
                                              teamId: teamID.map(GatewayField.value) ?? .absent))
            }
            for row in page.data {
                // Unfiltered catalogs can include Agents with no membership visible to this account.
                guard row.agentRef.nodeId == nodeID else { throw ServiceError.forbidden }
                if teamID == nil, row.teamId.value == nil, row.role.value == nil { continue }
                let member = try projectMember(row)
                if let teamID, member.teamID != teamID { throw ServiceError.forbidden }
                if ids.insert(member.id).inserted { result.append(member) }
            }
            guard let next = page.nextCursor.value, !next.isEmpty else { return result }
            guard cursors.insert(next).inserted else { throw ServiceError.invalidResponse }
            cursor = .value(next)
        }
    }

    public func agentMember(agentID: String) async throws -> AgentMember {
        let row = try await agentInfo(agentID)
        return try projectInfo(row, id: agentID)
    }

    func agentInfo(_ id: String) async throws -> Wire.AgentInfo {
        guard !id.isEmpty else { throw ServiceError.invalidRequest }
        return try await agentCall {
            try await api.agentRead(.init(agentRef: .init(agentId: id, nodeId: nodeID)))
        }
    }

    func projectInfo(_ row: Wire.AgentInfo, id: String) throws -> AgentMember {
        guard row.summary.agentRef.agentId == id, row.definition.agentId == id,
              row.definition.providerKind == row.summary.providerKind,
              row.definition.conversationSessionId.value == row.summary.conversationSessionId.value
        else { throw ServiceError.forbidden }
        return try projectMember(row.summary, description: row.definition.description,
                                 inherited: row.inheritedSessionIds.value ?? [])
    }

    func projectMember(_ row: Wire.AgentSummary, description: String = "", inherited: [String] = []) throws -> AgentMember {
        let ref = row.agentRef
        let metadata = row.metadata.value
        guard ref.nodeId == nodeID else { throw ServiceError.forbidden }
        if let owner = metadata?.agentRef {
            guard owner.nodeId == nodeID, owner.agentId == ref.agentId else { throw ServiceError.forbidden }
        }
        guard !ref.agentId.isEmpty, let team = row.teamId.value, !team.isEmpty, let role = row.role.value else {
            throw ServiceError.invalidResponse
        }
        let selection = metadata?.modelSelection.value
        let modelID = selection.map { selection in
            let model = selection.modelRef
            return SessionModel(provider: model.provider, modelID: model.id, name: model.id).id
        }
        let avatar: AgentAvatar? = switch metadata?.avatar {
        case .image(let id): .image(fileID: id)
        case .preset(let color, let material, let shape):
            .preset(shape: shape.rawValue, color: color.rawValue, material: material.value?.rawValue)
        case nil: nil
        }
        return AgentMember(id: ref.agentId, nodeID: nodeID, userID: userID, name: row.name,
                           teamID: team, isLeader: role == .leader, providerKind: row.providerKind.rawValue,
                           enabled: row.enabled, available: row.available, system: row.system,
                           conversationSessionID: row.conversationSessionId.value, description: description,
                           modelID: modelID, effort: selection?.reasoningEffort.value?.rawValue,
                           lastActivity: row.activity.value.map { Date(timeIntervalSince1970: Double($0.lastActivityAt)) },
                           avatar: avatar, definitionRevision: row.definitionRevision,
                           metadataRevision: metadata?.metadataRevision, inheritedSessionIDs: inherited)
    }
}
