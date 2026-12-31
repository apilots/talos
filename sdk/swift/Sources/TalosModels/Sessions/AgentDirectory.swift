import Foundation

/// A read-only entry scoped to the directory's Computer.
public struct AgentDirectoryEntry: Identifiable, Equatable, Sendable {
    public let id: String
    public let name: String
    public let providerKind: String
    public let enabled: Bool
    public let available: Bool
    public let system: Bool
    public let lastActivity: Date?

    public init(id: String, name: String, providerKind: String, enabled: Bool,
                available: Bool, system: Bool, lastActivity: Date?) {
        self.id = id
        self.name = name
        self.providerKind = providerKind
        self.enabled = enabled
        self.available = available
        self.system = system
        self.lastActivity = lastActivity
    }
}

public protocol AgentDirectoryServing: Sendable {
    func agentDirectory() async throws -> [AgentDirectoryEntry]
}
