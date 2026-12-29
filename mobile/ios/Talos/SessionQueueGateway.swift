import Foundation
import SessionsFeature
import TalosModels
import TalosSDK

// The compact FollowUpReceipt omits message source and non-text content.
// Keep these on the SDK side of the app boundary, even during edits.
extension GatewayClient: @retroactive UserQueueControlling {
    public func supportsQueueSteering(provider: String) async -> Bool {
        guard let kind = Wire.AgentProviderKind(rawValue: provider),
              let catalog = try? await api.modelList(.init(providerKind: .value(kind))) else { return false }
        if case .value(let capabilities) = catalog.agentCapabilities { return capabilities.dynamicInput }
        // Match the SDK's followUpRoute and Desktop. Kernel implements dynamic
        // input but its built-in catalog omits the optional ACP capabilities.
        return kind == .kernel
    }

    public func userQueuedInputs(sessionID: String) async throws -> [UserQueueItem] {
        try await currentQueue(sessionID).compactMap(Self.userItem)
    }

    private static func userItem(_ message: Wire.QueuedMessage) -> UserQueueItem? {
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

    private func currentQueue(_ session: String) async throws -> [Wire.QueuedMessage] {
        guard !session.isEmpty else { throw ServiceError.invalidRequest }
        do {
            let items = try await api.messageQueueList(.init(sessionId: session)).messages
            var ids = Set<String>()
            guard items.allSatisfy({ !$0.id.isEmpty && ids.insert($0.id).inserted })
            else { throw ServiceError.invalidResponse }
            return items
        } catch let error as GatewayAPIError {
            throw error.serviceError
        }
    }

    public func changeQueuedInput(sessionID: String, input: QueuedInput, action: UserQueueAction) async throws {
        let items = try await currentQueue(sessionID)
        let users = items.compactMap(Self.userItem)
        guard let index = users.firstIndex(where: { $0.input == input }),
              let source = items.firstIndex(where: { $0.id == input.id }) else { throw ServiceError.invalidRequest }
        try Task.checkCancellation()
        do {
            switch action {
            case .edit(let value):
                let text = value.trimmingCharacters(in: .whitespacesAndNewlines)
                var content = items[source].input.content.filter {
                    if case .text = $0 { return false }
                    return true
                }
                if !text.isEmpty { content.insert(.text(text: text), at: 0) }
                guard !content.isEmpty else { throw ServiceError.invalidRequest }
                _ = try await api.messageQueueUpdate(.init(input: .init(content: content),
                                                           messageId: input.id, sessionId: sessionID))
            case .swap(let neighbor):
                guard let other = users.firstIndex(where: { $0.input == neighbor }), abs(other - index) == 1,
                      let target = items.firstIndex(where: { $0.id == neighbor.id })
                else { throw ServiceError.invalidRequest }
                // Move user input only. Scheduled occurrences retain their positions.
                var order = items.map(\.id)
                order.swapAt(source, target)
                _ = try await api.messageQueueReorder(.init(messageIds: order, sessionId: sessionID))
            case .start:
                let receipt = try await api.messageQueueStart(.init(messageId: .value(input.id), sessionId: sessionID))
                guard receipt.sessionId == sessionID, !receipt.turnId.isEmpty,
                      receipt.status == .pending || receipt.status == .accepted else { throw ServiceError.invalidResponse }
            case .steer(let turnID):
                guard users[index].canSteer, !turnID.isEmpty else { throw ServiceError.invalidRequest }
                let requestID = UUID().uuidString.lowercased()
                let receipt = try await api.turnInput(.init(clientRequestId: .value(requestID),
                    identity: .init(sessionId: sessionID, turnId: turnID), input: .queuedMessage(messageId: input.id)))
                guard receipt.identity.sessionId == sessionID, receipt.identity.turnId == turnID,
                      receipt.messageId == input.id, receipt.requestId == requestID else { throw ServiceError.invalidResponse }
            }
        } catch let error as GatewayAPIError {
            throw error.serviceError
        }
    }
}
