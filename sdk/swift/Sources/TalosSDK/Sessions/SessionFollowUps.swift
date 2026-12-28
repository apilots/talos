import Foundation
import TalosModels
import TalosWire

extension GatewayClient: FollowUpServing {
    public func followUpRoute(provider: String) async throws -> FollowUpRoute {
        guard try await sessionMessageSendPolicy() == .steer else { return .queue }
        struct Catalog: Decodable {
            struct Capabilities: Decodable { let dynamicInput: Bool }
            let agentCapabilities: Capabilities?
        }
        let catalog: Catalog = try await readCatalog(provider)
        // Kernel supports dynamic input even on hosts that predate the capabilities field.
        let dynamic = catalog.agentCapabilities?.dynamicInput ?? (provider == "kernel")
        return dynamic ? .steer : .queue
    }

    public func queuedInputs(sessionID: String) async throws -> [QueuedInput] {
        guard !sessionID.isEmpty else { throw ServiceError.invalidRequest }
        let queue = try await workspaceCall { try await api.messageQueueList(.init(sessionId: sessionID)) }
        return try queue.visibleInputs()
    }

    public func deleteQueuedInput(sessionID: String, messageID: String) async throws -> [QueuedInput] {
        guard !sessionID.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              !messageID.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { throw ServiceError.invalidRequest }
        let queue = try await workspaceCall {
            try await api.messageQueueDelete(.init(messageId: messageID, sessionId: sessionID))
        }
        let remaining = try queue.visibleInputs()
        guard !remaining.contains(where: { $0.id == messageID }) else { throw ServiceError.invalidResponse }
        return remaining
    }

    public func followUp(_ request: TurnSubmission, route: FollowUpRoute) async throws -> FollowUpReceipt {
        guard let turnID = request.followUpTurnID, !turnID.isEmpty, !request.sessionID.isEmpty,
              request.providerKind == nil, request.permissionMode == nil, request.model == nil,
              !request.requestID.isEmpty else { throw ServiceError.invalidRequest }
        var content: [Wire.AgentUserContent] = []
        if let activation = request.activation {
            guard route == .queue, activation.computerID == nodeID, !activation.prompt.isEmpty,
                  !activation.path.isEmpty else { throw ServiceError.invalidRequest }
            content.append(.skillSelection(name: activation.mode.rawValue, path: activation.path))
            content.append(.text(text: activation.prompt))
        } else if !request.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            content.append(.text(text: request.text))
        }
        if !request.attachments.isEmpty {
            try await validateAttachments(request)
            content += request.attachments.map { .file(fileId: $0.id) }
        }
        guard !content.isEmpty else { throw ServiceError.invalidRequest }
        let current: ActiveResponse = try await get(.sessionActiveTurn(request.sessionID))
        guard let turn = current.activeTurn, turn.identity.sessionId == request.sessionID,
              turn.identity.turnId == turnID else { throw ServiceError.invalidRequest }
        let input = Wire.AgentUserInput(content: content)
        try Task.checkCancellation()
        switch route {
        case .queue:
            let queue = try await workspaceCall {
                try await api.messageQueueAdd(.init(input: input, sessionId: request.sessionID))
            }
            return .queued(try queue.visibleInputs())
        case .steer:
            guard turn.state == "running", turn.pendingInput == nil, turn.cancellationRequested != true
            else { throw ServiceError.invalidRequest }
            let receipt = try await workspaceCall {
                try await api.turnInput(.init(clientRequestId: .value(request.requestID),
                    identity: .init(sessionId: request.sessionID, turnId: turnID), input: .message(input: input)))
            }
            guard receipt.identity.sessionId == request.sessionID, receipt.identity.turnId == turnID,
                  receipt.requestId == request.requestID, !receipt.messageId.isEmpty else { throw ServiceError.invalidResponse }
            return .steered(messageID: receipt.messageId)
        }
    }
}

private extension Wire.MessageQueue {
    func visibleInputs() throws -> [QueuedInput] {
        var ids = Set<String>()
        return try messages.map { message in
            guard !message.id.isEmpty, ids.insert(message.id).inserted else { throw ServiceError.invalidResponse }
            let text = message.input.content.compactMap { part -> String? in
                if case .text(let text) = part { return text }
                return nil
            }.joined(separator: "\n")
            return QueuedInput(id: message.id, text: text)
        }
    }
}
