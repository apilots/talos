import Foundation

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

public enum SessionFileCategory: Sendable { case published, uploads }

public protocol SessionArtifactsServing: Sendable {
    func sessionFiles(_ category: SessionFileCategory, sessionID: String,
                      projectID: String?, cursor: String?) async throws -> SessionFilesPage
}

public struct SessionFilesPage: Sendable {
    public let items: [SessionFileItem]
    public let nextCursor: String?
    public init(items: [SessionFileItem], nextCursor: String?) {
        self.items = items
        self.nextCursor = nextCursor
    }
}

public struct SessionFileItem: Sendable {
    public let category: SessionFileCategory
    public let file: SessionAttachment
    public let date: Date
    public let title: String?
    public init(category: SessionFileCategory, file: SessionAttachment, date: Date, title: String? = nil) {
        self.category = category
        self.file = file
        self.date = date
        self.title = title
    }
}
