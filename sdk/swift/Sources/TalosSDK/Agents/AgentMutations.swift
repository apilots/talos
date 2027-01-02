import Foundation
import TalosModels
import TalosWire

extension GatewayClient {
    public func agentCatalog(agentID: String, refresh: Bool) async throws -> SessionCatalog {
        try projectCatalog(await agentModelList(agentID: agentID, refresh: refresh))
    }

    func agentModelList(agentID: String, refresh: Bool = false) async throws -> Wire.ModelListResponse {
        guard !agentID.isEmpty else { throw ServiceError.invalidRequest }
        let client = HTTPGateway(http: catalogHTTP("agent"), access: .computer)
        return try await agentCall {
            try await GatewayAPI(transport: client).modelList(.init(agentId: .value(agentID), nodeId: .value(nodeID), refresh: refresh ? true : nil))
        }
    }

    private func selection(_ draft: AgentDraft, editing member: AgentMember? = nil) async throws -> GatewayField<Wire.ModelSelection> {
        guard let id = draft.modelID else {
            guard draft.effort == nil else { throw ServiceError.invalidRequest }
            return .null
        }
        let catalog: SessionCatalog
        if let member {
            if member.modelID == id, member.effort == draft.effort {
                // Preserve provider-specific options when changing only the profile.
                let current = try await agentInfo(member.id)
                let fresh = try projectInfo(current, id: member.id)
                guard fresh.definitionRevision == member.definitionRevision,
                      fresh.metadataRevision == member.metadataRevision, fresh.teamID == member.teamID,
                      fresh.modelID == id, fresh.effort == draft.effort,
                      let metadata = current.summary.metadata.value else { throw ServiceError.invalidRequest }
                return metadata.modelSelection
            }
            catalog = try await agentCatalog(agentID: member.id)
        } else {
            catalog = try await sessionCatalog(provider: draft.providerKind)
        }
        guard let choice = catalog.choices.first(where: { $0.id == id }) else { throw ServiceError.invalidRequest }
        let model = choice.model
        var effort: GatewayField<Wire.ReasoningEffort> = .null
        if let selected = draft.effort {
            guard model.efforts.contains(selected) || model.defaultEffort == selected,
                  let value = Wire.ReasoningEffort(rawValue: selected) else { throw ServiceError.invalidRequest }
            effort = .value(value)
        } else if choice.reset == .required {
            throw ServiceError.invalidRequest
        }
        return .value(.init(agentOptions: model.providerManaged ? .value([:]) : .absent,
                            modelRef: .init(id: model.modelID, provider: model.provider), reasoningEffort: effort))
    }

    public func createAgent(teamID: String, draft: AgentDraft) async throws -> AgentMember {
        let name = draft.name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !teamID.isEmpty, !name.isEmpty, (1...128).contains(draft.agentID.utf8.count),
              draft.agentID.utf8.allSatisfy({ (97...122).contains($0) || (48...57).contains($0) || $0 == 45 || $0 == 95 }),
              let kind = Wire.AgentProviderKind(rawValue: draft.providerKind) else { throw ServiceError.invalidRequest }
        let model = try await selection(draft)
        let row = try await agentCall {
            try await api.agentCreate(.init(agentRef: .init(agentId: draft.agentID, nodeId: nodeID),
                                            avatar: try draft.avatar.wire(), description: draft.description,
                                            enabled: draft.enabled, modelSelection: model, name: name,
                                            providerKind: kind, teamId: .value(teamID)))
        }
        let created = try projectInfo(row, id: draft.agentID)
        guard created.teamID == teamID, created.providerKind == draft.providerKind else { throw ServiceError.forbidden }
        return created
    }

    public func updateAgent(_ member: AgentMember, draft: AgentDraft) async throws -> AgentMember {
        let ref = try reference(member)
        let name = draft.name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty, draft.providerKind == member.providerKind,
              draft.agentID == member.id else { throw ServiceError.invalidRequest }
        let model = try await selection(draft, editing: member)
        let row = try await agentCall {
            try await api.agentUpdate(.init(agentRef: ref, avatar: try draft.avatar.wire(),
                                            description: draft.description, enabled: draft.enabled,
                                            expectedDefinitionRevision: member.definitionRevision,
                                            expectedMetadataRevision: member.metadataRevision.map(GatewayField.value) ?? .null,
                                            modelSelection: model, name: name))
        }
        let updated = try projectInfo(row, id: member.id)
        guard updated.providerKind == member.providerKind, updated.teamID == member.teamID else {
            throw ServiceError.forbidden
        }
        return updated
    }

    public func deleteAgent(_ member: AgentMember) async throws {
        let ref = try reference(member)
        let result = try await agentCall {
            try await api.agentDelete(.init(agentRef: ref, expectedDefinitionRevision: member.definitionRevision))
        }
        guard result.agentRef.nodeId == nodeID, result.agentRef.agentId == member.id else { throw ServiceError.forbidden }
    }

    private func reference(_ member: AgentMember) throws -> Wire.AgentRef {
        guard member.userID == userID, member.nodeID == nodeID else { throw ServiceError.forbidden }
        guard !member.id.isEmpty else { throw ServiceError.invalidRequest }
        return .init(agentId: member.id, nodeId: nodeID)
    }

    private func validateSuccessor(_ successor: AgentMember, leader: AgentMember) throws {
        _ = try reference(successor)
        guard leader.isLeader, !successor.isLeader, successor.teamID == leader.teamID,
              successor.id != leader.id else { throw ServiceError.invalidRequest }
    }

    public func handoffAgent(_ member: AgentMember, successor: AgentMember) async throws {
        let ref = try reference(member)
        try validateSuccessor(successor, leader: member)
        let result = try await agentCall {
            try await api.agentHandoff(.init(agentRef: ref, expectedLeaderRevision: member.metadataRevision ?? 0,
                                             expectedSuccessorRevision: .value(successor.metadataRevision ?? 0),
                                             successorAgentId: .value(successor.id)))
        }
        let leader = try projectMember(result.newLeader)
        let previous = try projectMember(result.previousLeader)
        guard result.teamId == member.teamID, leader.teamID == member.teamID, previous.teamID == member.teamID,
              leader.id == successor.id, leader.isLeader, previous.id == member.id, !previous.isLeader
        else { throw ServiceError.invalidResponse }
    }

    public func moveAgent(_ member: AgentMember, teamID: String, successor: AgentMember?) async throws {
        let ref = try reference(member)
        guard !teamID.isEmpty, teamID != member.teamID else { throw ServiceError.invalidRequest }
        if let successor { try validateSuccessor(successor, leader: member) }
        let result = try await agentCall {
            try await api.agentMoveTeam(.init(agentRef: ref, expectedMetadataRevision: member.metadataRevision ?? 0,
                expectedSuccessorRevision: successor.map { .value($0.metadataRevision ?? 0) } ?? .absent,
                successorAgentId: successor.map { .value($0.id) } ?? .absent, targetTeamId: teamID))
        }
        let moved = try projectMember(result.agent)
        guard moved.id == member.id, moved.teamID == teamID else { throw ServiceError.invalidResponse }
        if let successor {
            guard let row = result.newSourceLeader.value else { throw ServiceError.invalidResponse }
            let leader = try projectMember(row)
            guard leader.isLeader, leader.id == successor.id, leader.teamID == member.teamID else {
                throw ServiceError.invalidResponse
            }
        }
    }
}

private extension AgentAvatar {
    func wire() throws -> Wire.AgentAvatar {
        switch self {
        case .image(let id):
            guard !id.isEmpty else { throw ServiceError.invalidRequest }
            return .image(fileId: id)
        case .preset(let shape, let color, let material):
            guard let shape = Wire.AgentAvatarShape(rawValue: shape), let color = Wire.AgentAvatarColor(rawValue: color)
            else { throw ServiceError.invalidRequest }
            let finish = try material.map { name in
                guard let value = Wire.AgentAvatarMaterial(rawValue: name) else { throw ServiceError.invalidRequest }
                return GatewayField.value(value)
            }
            return .preset(color: color, material: finish ?? .absent, shape: shape)
        }
    }
}
