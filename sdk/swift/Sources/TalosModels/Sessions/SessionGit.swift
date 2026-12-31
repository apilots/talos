public enum SessionGitPlacement: Codable, Equatable, Sendable {
    case checkoutBranch(name: String)
    case createBranch(name: String, baseRef: String?)
    case createWorktree(baseRef: String?)
}

public struct SessionCheckout: Sendable {
    public struct Branch: Sendable {
        public let name: String
        public let fullRef: String
        public let local: Bool

        public init(name: String, fullRef: String, local: Bool) {
            self.name = name
            self.fullRef = fullRef
            self.local = local
        }
    }

    public let root: String
    public let currentBranch: String?
    public let branches: [Branch]

    public init(root: String, currentBranch: String?, branches: [Branch]) {
        self.root = root
        self.currentBranch = currentBranch
        self.branches = branches
    }
}

public struct SessionWorktree: Sendable {
    public struct Recovery: Equatable, Sendable {
        public let path: String
        public let revision: UInt64

        public init(path: String, revision: UInt64) {
            self.path = path
            self.revision = revision
        }
    }

    public struct Removal: Sendable {
        public enum State: Sendable { case pending, approved, failed }
        public let id: String
        public let state: State
        public let checkout: String
        public let branch: String
        public let head: String
        public let mergedInto: String
        public let mergeCommit: String

        public init(id: String, state: State, checkout: String, branch: String,
                    head: String, mergedInto: String, mergeCommit: String) {
            self.id = id
            self.state = state
            self.checkout = checkout
            self.branch = branch
            self.head = head
            self.mergedInto = mergedInto
            self.mergeCommit = mergeCommit
        }
    }

    public let checkout: String?
    public let unavailable: Bool
    public let recovery: Recovery?
    public let removal: Removal?
    public let entries: [(checkout: String, sessionID: String?)]

    public init(checkout: String? = nil, unavailable: Bool = false, recovery: Recovery? = nil,
                removal: Removal? = nil, entries: [(checkout: String, sessionID: String?)] = []) {
        self.checkout = checkout
        self.unavailable = unavailable
        self.recovery = recovery
        self.removal = removal
        self.entries = entries
    }
}

public enum SessionWorktreeAction: Equatable, Sendable {
    case status
    case list
    case repair(checkout: String?, freshContext: SessionWorktree.Recovery?)
    case respond(operationID: String, remove: Bool)
}

public protocol SessionGitServing: Sendable {
    func projectCheckout(projectID: String) async throws -> SessionCheckout?
    func sessionCheckout(sessionID: String) async throws -> SessionCheckout?
    func worktree(sessionID: String, action: SessionWorktreeAction) async throws -> SessionWorktree
}
