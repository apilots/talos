import Foundation

public protocol SubagentServing: SessionReading {
    func subagents(sessionID: String) async throws -> [SessionChild]
}

public struct SessionChild: Equatable, Sendable, Identifiable {
    public enum Status: String, Sendable {
        case running, waitingUserAction, cancelling, completed, failed, interrupted

        public var active: Bool {
            switch self {
            case .running, .waitingUserAction, .cancelling: true
            case .completed, .failed, .interrupted: false
            }
        }
    }

    public let id: String
    public let path: String
    public let status: Status
    public let statusAt: Date

    public init(id: String, path: String, status: Status, statusAt: Date) {
        self.id = id
        self.path = path
        self.status = status
        self.statusAt = statusAt
    }
}
