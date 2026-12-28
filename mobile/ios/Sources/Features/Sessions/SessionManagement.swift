import TalosModels

enum SessionChange { case pin(Bool), delete }

public struct SessionActionState: Equatable, Sendable {
    public let pinned: Bool
    public let canFork: Bool

    public init(pinned: Bool, canFork: Bool) {
        self.pinned = pinned
        self.canFork = canFork
    }
}

/// Management is scoped to the same verified account and Computer as the session list.
public protocol SessionManaging: Sendable {
    func pinnedSessions(projectID: String?) async throws -> [SessionSummary]
    func actions(sessionID: String, projectID: String?) async throws -> SessionActionState
    func fork(sessionID: String, projectID: String?, turnID: String, requestID: String) async throws -> String
    func setPinned(_ pinned: Bool, sessionID: String) async throws
    func deleteSession(sessionID: String) async throws
}
