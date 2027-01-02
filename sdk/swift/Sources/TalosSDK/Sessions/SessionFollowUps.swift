import Foundation
import TalosModels
import TalosWire

extension GatewayClient: FollowUpServing {
    public func followUpRoute(provider: String) async throws -> FollowUpRoute {
        guard try await readFollowUpPolicy() == .steer else { return .queue }
        return try await dynamicInput(provider) ? .steer : .queue
    }

    private func dynamicInput(_ provider: String) async throws -> Bool {
        struct Catalog: Decodable {
            struct Capabilities: Decodable { let dynamicInput: Bool }
            let agentCapabilities: Capabilities?
        }
        let catalog: Catalog = try await readCatalog(provider)
        // Kernel supports dynamic input even on hosts that predate the capabilities field.
        return catalog.agentCapabilities?.dynamicInput ?? (provider == "kernel")
    }

    public func queuedInputs(sessionID: String) async throws -> [QueuedInput] {
        try await userQueuedInputs(sessionID: sessionID).map(\.input)
    }

    public func deleteQueuedInput(sessionID: String, messageID: String) async throws -> [QueuedInput] {
        guard !sessionID.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              !messageID.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { throw ServiceError.invalidRequest }
        let queue = try await workspaceCall {
            try await api.messageQueueDelete(.init(messageId: messageID, sessionId: sessionID))
        }
        let remaining = try queue.userItems().map(\.input)
        guard !queue.messages.contains(where: { $0.id == messageID }) else { throw ServiceError.invalidResponse }
        return remaining
    }

    public func followUp(_ request: TurnSubmission, route: FollowUpRoute) async throws -> FollowUpReceipt {
        try await followUp(request, route: route, sideRoot: nil)
    }

    public func followUpSide(rootID: String, submission: TurnSubmission, route: FollowUpRoute) async throws -> FollowUpReceipt {
        guard !rootID.isEmpty, submission.sessionID != rootID, submission.activation == nil else {
            throw ServiceError.invalidRequest
        }
        return try await followUp(submission, route: route, sideRoot: rootID)
    }

    private func followUp(_ request: TurnSubmission, route: FollowUpRoute, sideRoot: String?) async throws -> FollowUpReceipt {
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
            if let sideRoot {
                try await validateSideAttachments(request, rootID: sideRoot, sideID: request.sessionID)
            } else {
                try await validateAttachments(request)
            }
            content += request.attachments.map { .file(fileId: $0.id) }
        }
        guard !content.isEmpty else { throw ServiceError.invalidRequest }
        let input = Wire.AgentUserInput(content: content)
        switch route {
        case .queue:
            _ = try await activeTurn(sessionID: request.sessionID, turnID: turnID)
            try Task.checkCancellation()
            let queue = try await workspaceCall {
                try await api.messageQueueAdd(.init(input: input, sessionId: request.sessionID))
            }
            return .queued(try queue.userItems().map(\.input))
        case .steer:
            let id = try await steer(.message(input: input), sessionID: request.sessionID,
                                     turnID: turnID, requestID: request.requestID)
            return .steered(messageID: id)
        }
    }

    private func activeTurn(sessionID: String, turnID: String) async throws -> ActiveResponse.Running {
        let current: ActiveResponse = try await get(.sessionActiveTurn(sessionID))
        guard let turn = current.activeTurn, turn.identity.sessionId == sessionID,
              turn.identity.turnId == turnID else { throw ServiceError.invalidRequest }
        return turn
    }

    private func steer(_ input: Wire.SubmitTurnInput, sessionID: String, turnID: String,
                       requestID: String) async throws -> String {
        let turn = try await activeTurn(sessionID: sessionID, turnID: turnID)
        try Task.checkCancellation()
        guard turn.state == "running", turn.pendingInput == nil, turn.cancellationRequested != true
        else { throw ServiceError.invalidRequest }
        let receipt = try await workspaceCall {
            try await api.turnInput(.init(clientRequestId: .value(requestID),
                identity: .init(sessionId: sessionID, turnId: turnID), input: input))
        }
        guard receipt.identity.sessionId == sessionID, receipt.identity.turnId == turnID,
              receipt.requestId == requestID, !receipt.messageId.isEmpty else { throw ServiceError.invalidResponse }
        return receipt.messageId
    }
}

extension GatewayClient: UserQueueControlling {
    public func supportsQueueSteering(provider: String) async -> Bool {
        (try? await dynamicInput(provider)) ?? false
    }

    /// Manual steering remains available with a queue-by-default policy.
    public func followUpOptions(provider: String) async throws -> (route: FollowUpRoute, canSteer: Bool) {
        if try await readFollowUpPolicy() == .queue {
            return (.queue, await supportsQueueSteering(provider: provider))
        }
        let enabled = try await dynamicInput(provider)
        return (enabled ? .steer : .queue, enabled)
    }

    private func currentQueue(_ sessionID: String) async throws -> Wire.MessageQueue {
        guard !sessionID.isEmpty else { throw ServiceError.invalidRequest }
        return try await workspaceCall { try await api.messageQueueList(.init(sessionId: sessionID)) }
    }

    public func userQueuedInputs(sessionID: String) async throws -> [UserQueueItem] {
        try await currentQueue(sessionID).userItems()
    }

    public func changeQueuedInput(sessionID: String, input: QueuedInput, action: UserQueueAction) async throws {
        let queue = try await currentQueue(sessionID)
        try Task.checkCancellation()
        let items = queue.messages
        let users = try queue.userItems()
        guard let index = users.firstIndex(where: { $0.input == input }),
              let source = items.firstIndex(where: { $0.id == input.id }) else { throw ServiceError.invalidRequest }
        try await workspaceCall {
            switch action {
            case .edit(let value):
                let text = value.trimmingCharacters(in: .whitespacesAndNewlines)
                var content = items[source].input.content.filter {
                    if case .text = $0 { return false }
                    return true
                }
                if !text.isEmpty { content.insert(.text(text: text), at: 0) }
                guard !content.isEmpty else { throw ServiceError.invalidRequest }
                let updated = try await api.messageQueueUpdate(.init(input: .init(content: content),
                                                           messageId: input.id, sessionId: sessionID))
                guard try updated.userItems().contains(where: { $0.input.id == input.id && $0.input.text == text })
                else { throw ServiceError.invalidResponse }
            case .swap(let neighbor):
                guard let other = users.firstIndex(where: { $0.input == neighbor }), abs(other - index) == 1,
                      let target = items.firstIndex(where: { $0.id == neighbor.id })
                else { throw ServiceError.invalidRequest }
                // Move user input only. Scheduled occurrences retain their positions.
                var order = items.map(\.id)
                order.swapAt(source, target)
                let updated = try await api.messageQueueReorder(.init(messageIds: order, sessionId: sessionID))
                _ = try updated.userItems()
                guard updated.messages.map(\.id) == order else { throw ServiceError.invalidResponse }
            case .start:
                let receipt = try await api.messageQueueStart(.init(messageId: .value(input.id), sessionId: sessionID))
                guard receipt.sessionId == sessionID, !receipt.turnId.isEmpty,
                      receipt.status == .pending || receipt.status == .accepted else { throw ServiceError.invalidResponse }
            case .steer(let turnID):
                guard users[index].canSteer, !turnID.isEmpty else { throw ServiceError.invalidRequest }
                let id = try await steer(.queuedMessage(messageId: input.id), sessionID: sessionID,
                                         turnID: turnID, requestID: UUID().uuidString.lowercased())
                guard id == input.id else { throw ServiceError.invalidResponse }
            }
        }
    }
}

private extension Wire.MessageQueue {
    func userItems() throws -> [UserQueueItem] {
        var ids = Set<String>()
        return try messages.compactMap { message in
            guard !message.input.content.isEmpty, !message.id.isEmpty, ids.insert(message.id).inserted else { throw ServiceError.invalidResponse }
            if case .loop = message.source { return nil }
            let content = message.input.content
            let text = content.compactMap { part -> String? in
                if case .text(let value) = part { return value }
                return nil
            }.joined(separator: "\n")
            let canSteer = content.allSatisfy { part in
                switch part {
                case .text, .file: true
                default: false
                }
            }
            return UserQueueItem(input: .init(id: message.id, text: text), canSteer: canSteer)
        }
    }
}
