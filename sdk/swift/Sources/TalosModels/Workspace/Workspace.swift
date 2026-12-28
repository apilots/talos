/// Entries remain bound to the account and Computer that supplied them.
public protocol WorkspaceServing: Sendable {
    func plugins() async throws -> [WorkspacePlugin]
    func skills() async throws -> [WorkspacePlugin]
    func plugin(_ entry: WorkspacePlugin) async throws -> WorkspacePlugin
    func setPluginEnabled(_ enabled: Bool, for entry: WorkspacePlugin) async throws -> WorkspacePlugin
    func memories(_ filter: MemoryFilter, cursor: String?) async throws -> MemoryPage
    func memory(_ entry: WorkspaceMemory) async throws -> WorkspaceMemory
}

public struct WorkspacePlugin: Identifiable, Equatable, Sendable {
    public enum Kind: Sendable { case plugin, skill, mcp }
    public let nodeID: String
    package let userID: String
    public let id: String
    public let kind: Kind
    public let name: String
    public let summary: String
    public let detail: String
    public let enabled: Bool?
    package let installID: String?
    public var canToggle: Bool { kind != .skill && installID?.isEmpty == false && enabled != nil }

    public init(nodeID: String, userID: String, id: String, kind: Kind, name: String, summary: String,
                detail: String = "", enabled: Bool? = nil, installID: String? = nil) {
        self.nodeID = nodeID
        self.userID = userID
        self.id = id
        self.kind = kind
        self.name = name
        self.summary = summary
        self.detail = detail
        self.enabled = enabled
        self.installID = installID
    }
}

public struct WorkspaceMemory: Identifiable, Equatable, Sendable {
    public enum Kind: String, CaseIterable, Sendable { case preference, decision, fact, task, episode }
    public enum Importance: String, Sendable { case low, normal, high }
    public let nodeID: String
    package let userID: String
    public let id: String
    public let title: String
    public let text: String
    public let kind: Kind
    public let importance: Importance
    public let sourceDate: String
    public let occurredAt: Int64

    public init(nodeID: String, userID: String, id: String, title: String, text: String,
                kind: Kind, importance: Importance, sourceDate: String, occurredAt: Int64) {
        self.nodeID = nodeID
        self.userID = userID
        self.id = id
        self.title = title
        self.text = text
        self.kind = kind
        self.importance = importance
        self.sourceDate = sourceDate
        self.occurredAt = occurredAt
    }
}

public struct MemoryFilter: Equatable, Sendable {
    public var query: String
    public var kind: WorkspaceMemory.Kind?
    /// Inclusive Unix seconds as defined by memory/entry/list.
    public var sinceAt: Int64?
    public var untilAt: Int64?

    public init(query: String = "", kind: WorkspaceMemory.Kind? = nil, sinceAt: Int64? = nil, untilAt: Int64? = nil) {
        self.query = query
        self.kind = kind
        self.sinceAt = sinceAt
        self.untilAt = untilAt
    }
}

public struct MemoryPage: Sendable {
    public let entries: [WorkspaceMemory]
    public let nextCursor: String?

    public init(entries: [WorkspaceMemory], nextCursor: String? = nil) {
        self.entries = entries
        self.nextCursor = nextCursor
    }
}
