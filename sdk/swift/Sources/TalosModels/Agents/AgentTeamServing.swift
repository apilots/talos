import Foundation

public protocol AgentTeamServing: SessionCatalogServing {
    func agentTeams() async throws -> [AgentTeam]
    func createAgentTeam(name: String, teamID: String) async throws -> AgentTeam
    func agentMembers(teamID: String?) async throws -> [AgentMember]
    func agentMember(agentID: String) async throws -> AgentMember
    func agentCatalog(agentID: String, refresh: Bool) async throws -> SessionCatalog
    func createAgent(teamID: String, draft: AgentDraft) async throws -> AgentMember
    func updateAgent(_ member: AgentMember, draft: AgentDraft) async throws -> AgentMember
    func deleteAgent(_ member: AgentMember) async throws
    func handoffAgent(_ member: AgentMember, successor: AgentMember) async throws
    func moveAgent(_ member: AgentMember, teamID: String, successor: AgentMember?) async throws
    func verifyAgentSession(agentID: String, sessionID: String) async throws -> SessionSummary?
    func agentWorkSession(agentID: String, sessionID: String) async throws -> SessionSummary
    func agentWorkSnapshot(sessionID: String) async throws -> SessionSnapshot
    func agentWorkOwner(sessionID: String) async throws -> String
    func agentWork(agentID: String, cursor: String?) async throws -> SessionPage
    func sendAgent(agentID: String, text: String, requestID: String) async throws -> AgentAdmission
    func agentDelegationSnapshot(sessionID: String) async throws -> AgentDelegationSnapshot
    func agentDelegations(sessionID: String) async throws -> [AgentDelegation]
    /// Interrupt the whole Primary request. A delegation ID cancels only one branch.
    func interruptRequest(sessionID: String, requestID: String) async throws
    func cancelDelegationSnapshot(sessionID: String, id: String) async throws -> AgentDelegationSnapshot
    func cancelDelegation(sessionID: String, id: String) async throws -> [AgentDelegation]
    func agentExchange(sessionID: String, requestID: String) async throws -> [AgentExchangeMessage]
}

public extension AgentTeamServing {
    func agentDelegationSnapshot(sessionID: String) async throws -> AgentDelegationSnapshot {
        try await AgentDelegationSnapshot(items: agentDelegations(sessionID: sessionID))
    }

    func cancelDelegationSnapshot(sessionID: String, id: String) async throws -> AgentDelegationSnapshot {
        try await AgentDelegationSnapshot(items: cancelDelegation(sessionID: sessionID, id: id))
    }

    /// Private Work cannot be read through session/get. Use only the server's bound Work list.
    func agentWorkSession(agentID: String, sessionID: String) async throws -> SessionSummary {
        guard let session = try await findWork(agentID: agentID, sessionID: sessionID) else {
            throw ServiceError.forbidden
        }
        return session
    }

    func agentWorkOwner(sessionID: String) async throws -> String {
        guard !sessionID.isEmpty else { throw ServiceError.invalidRequest }
        // A waiting Work can belong to a downstream member, not the immediate delegate.
        for member in try await agentMembers(teamID: nil) {
            if try await findWork(agentID: member.id, sessionID: sessionID) != nil { return member.id }
        }
        throw ServiceError.forbidden
    }

    private func findWork(agentID: String, sessionID: String) async throws -> SessionSummary? {
        guard !sessionID.isEmpty, !agentID.isEmpty else { throw ServiceError.invalidRequest }
        var cursor: String?
        var visited = Set<String>()
        repeat {
            try Task.checkCancellation()
            let page = try await agentWork(agentID: agentID, cursor: cursor)
            if let match = page.sessions.first(where: { $0.id == sessionID }) { return match }
            cursor = page.nextCursor
            if let cursor, cursor.isEmpty || !visited.insert(cursor).inserted { throw ServiceError.invalidResponse }
        } while cursor != nil
        return nil
    }

    func agentWorkSnapshot(sessionID: String) async throws -> SessionSnapshot {
        throw ServiceError.unavailable
    }
}

public struct AgentTeam: Identifiable, Equatable, Sendable {
    public let id: String
    public let nodeID: String
    public let name: String
    public let isDefault: Bool

    public init(id: String, nodeID: String, name: String, isDefault: Bool) {
        self.id = id
        self.nodeID = nodeID
        self.name = name
        self.isDefault = isDefault
    }
}

public enum AgentAvatar: Equatable, Sendable {
    case preset(shape: String, color: String, material: String? = nil)
    case image(fileID: String)
}

public struct AgentDraft: Equatable, Sendable {
    public var agentID: String
    public var name: String
    public var description: String
    public var enabled: Bool
    public var providerKind: String
    public var avatar: AgentAvatar
    /// Composite SessionModel.id, including the model provider.
    public var modelID: String?
    public var effort: String?

    public init(agentID: String = UUID().uuidString.lowercased(), name: String, description: String = "",
                enabled: Bool = true, providerKind: String = "kernel",
                avatar: AgentAvatar = .preset(shape: "orbit", color: "blue"),
                modelID: String? = nil, effort: String? = nil) {
        self.agentID = agentID
        self.name = name
        self.description = description
        self.enabled = enabled
        self.providerKind = providerKind
        self.avatar = avatar
        self.modelID = modelID
        self.effort = effort
    }
}

public struct AgentMember: Identifiable, Equatable, Sendable {
    public let id: String
    public let nodeID: String
    public let userID: String
    public let name: String
    public let teamID: String
    public let isLeader: Bool
    public let providerKind: String
    public let enabled: Bool
    public let available: Bool
    public let system: Bool
    public let conversationSessionID: String?
    public var description: String
    public let modelID: String?
    public let effort: String?
    public let lastActivity: Date?
    public let avatar: AgentAvatar?
    public let definitionRevision: UInt64
    public let metadataRevision: UInt64?
    public let inheritedSessionIDs: [String]

    public init(id: String, nodeID: String, userID: String, name: String, teamID: String, isLeader: Bool,
                providerKind: String, enabled: Bool, available: Bool, system: Bool,
                conversationSessionID: String? = nil, description: String = "", modelID: String? = nil,
                effort: String? = nil, lastActivity: Date? = nil, avatar: AgentAvatar? = nil,
                definitionRevision: UInt64 = 0, metadataRevision: UInt64? = nil, inheritedSessionIDs: [String] = []) {
        self.id = id
        self.nodeID = nodeID
        self.userID = userID
        self.name = name
        self.teamID = teamID
        self.isLeader = isLeader
        self.providerKind = providerKind
        self.enabled = enabled
        self.available = available
        self.system = system
        self.conversationSessionID = conversationSessionID
        self.description = description
        self.modelID = modelID
        self.effort = effort
        self.lastActivity = lastActivity
        self.avatar = avatar
        self.definitionRevision = definitionRevision
        self.metadataRevision = metadataRevision
        self.inheritedSessionIDs = inheritedSessionIDs
    }
}

public struct AgentAdmission: Equatable, Sendable {
    public let sessionID: String
    public let turn: TurnAdmission

    public init(sessionID: String, turn: TurnAdmission) {
        self.sessionID = sessionID
        self.turn = turn
    }
}

public struct AgentDelegationSnapshot: Equatable, Sendable {
    public let items: [AgentDelegation]
    public let completedIDs: [String]

    public init(items: [AgentDelegation], completedIDs: [String] = []) {
        self.items = items
        self.completedIDs = completedIDs
    }
}

public struct AgentDelegation: Identifiable, Equatable, Sendable {
    public let id: String
    public let requestID: String
    public let agentID: String
    public let queued: Bool
    public let waitingSessionIDs: [String]

    public init(id: String, requestID: String, agentID: String, queued: Bool, waitingSessionIDs: [String] = []) {
        self.id = id
        self.requestID = requestID
        self.agentID = agentID
        self.queued = queued
        self.waitingSessionIDs = waitingSessionIDs
    }
}

public struct AgentExchangeMessage: Equatable, Sendable {
    public let sender: String
    public let recipient: String
    public let text: String

    public init(sender: String, recipient: String, text: String) {
        self.sender = sender
        self.recipient = recipient
        self.text = text
    }
}

/// Only server-authored primary outcomes can link to an Agent exchange.
public struct AgentReceipt: Identifiable, Equatable, Sendable {
    public let id: String
    public let turnID: String
    public let requestID: String
    public let kind: String
    public let agentIDs: [String]
    public let fileIDs: [String]
    public let text: String?
    public let messageID: String?
    public let occurredAt: Date?

    public init(id: String, turnID: String, requestID: String, kind: String, agentIDs: [String],
                fileIDs: [String] = [], text: String? = nil, occurredAt: Date? = nil, messageID: String? = nil) {
        self.id = id
        self.turnID = turnID
        self.requestID = requestID
        self.kind = kind
        self.agentIDs = agentIDs
        self.fileIDs = fileIDs
        self.text = text
        self.messageID = messageID
        self.occurredAt = occurredAt
    }
}

public extension AgentTeamServing {
    func agentCatalog(agentID: String) async throws -> SessionCatalog {
        try await agentCatalog(agentID: agentID, refresh: false)
    }
}
