public protocol SessionHistoryServing: Sendable {
    func olderHistory(sessionID: String, cursor: String) async throws -> SessionSnapshot
}

public enum FollowUpRoute: String, Codable, Sendable {
    case queue, steer
}

public struct QueuedInput: Identifiable, Equatable, Sendable {
    public let id: String
    public let text: String

    public init(id: String, text: String) {
        self.id = id
        self.text = text
    }
}

public enum FollowUpReceipt: Equatable, Sendable {
    case queued([QueuedInput])
    case steered(messageID: String)
}

public protocol FollowUpServing: Sendable {
    func followUpRoute(provider: String) async throws -> FollowUpRoute
    func queuedInputs(sessionID: String) async throws -> [QueuedInput]
    func deleteQueuedInput(sessionID: String, messageID: String) async throws -> [QueuedInput]
    func followUp(_ request: TurnSubmission, route: FollowUpRoute) async throws -> FollowUpReceipt
}
