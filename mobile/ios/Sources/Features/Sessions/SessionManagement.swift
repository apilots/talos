import TalosModels

enum SessionChange { case pin(Bool), rename(String), delete }

public struct SessionActionState: Equatable, Sendable {
    public let title: String
    public let pinned: Bool
    public let canFork: Bool

    public let contextWindowTokens: Int?
    public let contextUsedTokens: Int?
    public let sessionTotalTokens: Int?

    public init(title: String, pinned: Bool, canFork: Bool, contextWindowTokens: Int? = nil,
                contextUsedTokens: Int? = nil, sessionTotalTokens: Int? = nil) {
        self.contextWindowTokens = contextWindowTokens
        self.contextUsedTokens = contextUsedTokens
        self.sessionTotalTokens = sessionTotalTokens
        self.title = title
        self.pinned = pinned
        self.canFork = canFork
    }
}

/// Management is scoped to the same verified account and Computer as the session list.
public protocol SessionManaging: Sendable {
    func pinnedSessions(projectID: String?) async throws -> [SessionSummary]
    func actions(sessionID: String, projectID: String?) async throws -> SessionActionState
    func fork(sessionID: String, projectID: String?, turnID: String, requestID: String) async throws -> String
    func renameSession(_ title: String, sessionID: String, projectID: String?) async throws -> String
    func setPinned(_ pinned: Bool, sessionID: String) async throws
    func deleteSession(sessionID: String) async throws
}

public enum SessionContextAction: Hashable, Sendable {
    case clear, compact
}

public protocol SessionContextManaging: Sendable {
    func changeContext(_ action: SessionContextAction, sessionID: String, projectID: String?) async throws
}

extension SessionSnapshot {
    var previewMessages: [SessionMessage] {
        messages.reversed().lazy.filter { message in
            message.role != .system && message.parts.contains { part in
                if case .text(let text) = part { return text.contains { !$0.isWhitespace } }
                return true
            }
        }.prefix(3).reversed()
    }
}
