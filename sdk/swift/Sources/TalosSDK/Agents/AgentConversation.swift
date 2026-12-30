import Foundation
import TalosModels
import TalosWire

extension GatewayClient {
    func boundSession(_ sessionID: String) async throws -> Wire.SessionInfo {
        guard !sessionID.isEmpty else { throw ServiceError.invalidRequest }
        let row = try await agentCall { try await api.sessionGet(.init(sessionId: sessionID)).session }
        guard row.id == sessionID, row.userId == userID, row.nodeId == nodeID,
              row.sessionKind == .primary else { throw ServiceError.forbidden }
        return row
    }

    /// Work exposes only current execution status and the exact action awaiting user input.
    public func agentWorkSnapshot(sessionID: String) async throws -> SessionSnapshot {
        guard !sessionID.isEmpty else { throw ServiceError.invalidRequest }
        let state: ActiveResponse = try await agentCall { try await get(.sessionActiveTurn(sessionID)) }
        guard let turn = state.activeTurn else {
            return SessionSnapshot(messages: [], historyGeneration: state.historyGeneration)
        }
        guard turn.identity.sessionId == sessionID, !turn.identity.turnId.isEmpty else {
            throw ServiceError.invalidResponse
        }
        let waiting = turn.state == "waitingForInput" && turn.cancellationRequested != true
        let action = waiting ? try turn.pendingInput?.domain(sessionID: sessionID, turnID: turn.identity.turnId) : nil
        return SessionSnapshot(messages: [], activeTurnID: turn.identity.turnId, waitingForInput: waiting,
                               pendingAction: action, historyGeneration: state.historyGeneration)
    }

    public func verifyAgentSession(agentID: String, sessionID: String) async throws -> SessionSummary? {
        guard !agentID.isEmpty else { throw ServiceError.invalidRequest }
        let row: Wire.SessionInfo
        do {
            row = try await boundSession(sessionID)
        } catch ServiceError.server(code: "sessionNotFound"), ServiceError.server(code: "resourceNotFound") {
            return nil
        }
        guard row.boundAgentId.value == agentID else { throw ServiceError.forbidden }
        let state: ActiveResponse = try await get(.sessionActiveTurn(sessionID))
        if let active = state.activeTurn, active.identity.sessionId != sessionID { throw ServiceError.invalidResponse }
        return SessionSummary(id: row.id, title: row.title,
                              lastActivity: Date(timeIntervalSince1970: Double(row.lastActivity) / 1000),
                              hasActiveTurn: state.activeTurn != nil, providerKind: row.providerKind.rawValue,
                              projectID: row.projectId.value)
    }

    public func agentWork(agentID: String, cursor: String?) async throws -> SessionPage {
        guard !agentID.isEmpty else { throw ServiceError.invalidRequest }
        let page = try await agentCall {
            try await api.sessionList(.init(after: cursor.map(GatewayField.value) ?? .absent,
                                            boundAgentId: .value(agentID), kind: .value(.work),
                                            limit: .value(20), nodeId: .value(nodeID)))
        }
        let rows = try page.sessions.map { row -> SessionSummary in
            guard row.userId == userID, row.nodeId == nodeID, row.boundAgentId.value == agentID,
                  row.sessionKind == .work, !row.id.isEmpty else { throw ServiceError.forbidden }
            return SessionSummary(id: row.id, title: row.title,
                                  lastActivity: Date(timeIntervalSince1970: Double(row.lastActivity) / 1000),
                                  hasActiveTurn: row.hasActiveTurn, providerKind: row.providerKind.rawValue,
                                  projectID: row.projectId.value)
        }
        if let cursor, page.nextCursor.value == cursor { throw ServiceError.invalidResponse }
        return SessionPage(sessions: rows, nextCursor: page.nextCursor.value)
    }

    public func sendAgent(agentID: String, text: String, requestID: String) async throws -> AgentAdmission {
        guard !agentID.isEmpty, !text.allSatisfy(\.isWhitespace), !requestID.isEmpty else {
            throw ServiceError.invalidRequest
        }
        let result = try await agentCall {
            try await api.agentSend(.init(agentRef: .init(agentId: agentID, nodeId: nodeID),
                                          clientRequestId: requestID, text: text))
        }
        guard !result.sessionId.isEmpty, !result.turnId.isEmpty,
              let status = TurnAdmission.Status(rawValue: result.status.rawValue) else {
            throw ServiceError.invalidResponse
        }
        return AgentAdmission(sessionID: result.sessionId, turn: .init(
            turnID: result.turnId, status: status, messageID: result.messageId.value))
    }

    public func agentDelegations(sessionID: String) async throws -> [AgentDelegation] {
        try await agentDelegationSnapshot(sessionID: sessionID).items
    }

    public func agentDelegationSnapshot(sessionID: String) async throws -> AgentDelegationSnapshot {
        try await delegations(sessionID: sessionID, action: .delegations)
    }

    public func interruptRequest(sessionID: String, requestID: String) async throws {
        guard !requestID.allSatisfy(\.isWhitespace) else { throw ServiceError.invalidRequest }
        // The Primary accepts its request ID in the turn/interrupt identity.
        try await interrupt(sessionID: sessionID, turnID: requestID)
    }

    public func cancelDelegation(sessionID: String, id: String) async throws -> [AgentDelegation] {
        try await cancelDelegationSnapshot(sessionID: sessionID, id: id).items
    }

    public func cancelDelegationSnapshot(sessionID: String, id: String) async throws -> AgentDelegationSnapshot {
        guard !id.isEmpty else { throw ServiceError.invalidRequest }
        return try await delegations(sessionID: sessionID, action: .cancelDelegation(id: id))
    }

    private func delegations(sessionID: String, action: Wire.SessionActivityAction) async throws -> AgentDelegationSnapshot {
        guard !sessionID.isEmpty else { throw ServiceError.invalidRequest }
        let response = try await agentCall {
            try await api.sessionActivity(.init(action: action, sessionId: sessionID))
        }
        guard case .delegations(let completed, let items) = response else { throw ServiceError.invalidResponse }
        let branches = try items.map { item in
            guard !item.id.isEmpty, !item.requestId.isEmpty, !item.agentId.isEmpty else {
                throw ServiceError.invalidResponse
            }
            return AgentDelegation(id: item.id, requestID: item.requestId, agentID: item.agentId,
                                   queued: item.queued, waitingSessionIDs: item.waitingSessionIds.value ?? [])
        }
        return AgentDelegationSnapshot(items: branches, completedIDs: completed.value ?? [])
    }

    public func agentExchange(sessionID: String, requestID: String) async throws -> [AgentExchangeMessage] {
        guard !sessionID.isEmpty, !requestID.isEmpty else { throw ServiceError.invalidRequest }
        let response = try await agentCall {
            try await api.sessionActivity(.init(action: .exchange(requestId: requestID), sessionId: sessionID))
        }
        guard case .exchange(let items) = response else { throw ServiceError.invalidResponse }
        return items.map { AgentExchangeMessage(sender: $0.sender, recipient: $0.recipient, text: $0.text) }
    }
}
