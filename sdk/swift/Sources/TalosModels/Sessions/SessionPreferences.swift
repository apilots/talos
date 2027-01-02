/// Existing Sessions retain their Agent Provider. A change targets one setting at a time.
public protocol SessionPreferencesServing: Sendable {
    func sessionPreferences(sessionID: String, provider: String, refresh: Bool) async throws -> SessionPreferences
    func updateSessionPreferences(_ change: SessionPreferenceChange, expected: SessionPreferences,
                                  confirmedAccess: Bool) async throws -> SessionPreferences
}

/// Primary Sessions require the explicit Agent binding for model and attachment operations.
public protocol AgentPrimaryServing: SessionPreferencesServing {
    func agentPreferences(sessionID: String, provider: String, agentID: String, refresh: Bool) async throws -> SessionPreferences
    func sendAgentFiles(_ submission: TurnSubmission, provider: String, agentID: String) async throws -> TurnAdmission
}

public enum SessionPermissionMode: String, Codable, Sendable {
    case askForApproval, approveForMe, fullAccess
}

public enum SessionPreferenceChange: Equatable, Sendable {
    case model(id: String, effort: String?)
    case permission(SessionPermissionMode?)
}

public struct SessionModelChoice: Identifiable, Equatable, Sendable {
    public enum Reset: Sendable { case off, inherit, required }
    public let model: SessionModel
    public let toggle: Bool
    public let reset: Reset
    public var id: String { model.id }

    public init(model: SessionModel, toggle: Bool, reset: Reset) {
        self.model = model
        self.toggle = toggle
        self.reset = reset
    }
}

public struct SessionPreferences: Equatable, Sendable {
    public let userID: String
    public let nodeID: String
    public let sessionID: String
    public let boundAgentID: String?
    public let title: String
    public let provider: String
    public let models: [SessionModelChoice]
    public let selected: SessionModel
    public let effort: String?
    public let permissionModes: [SessionPermissionMode]
    public let defaultMode: SessionPermissionMode?
    public let overrideMode: SessionPermissionMode?
    public var effectiveMode: SessionPermissionMode? { overrideMode ?? defaultMode }

    public init(userID: String, nodeID: String, sessionID: String, title: String, provider: String,
                models: [SessionModelChoice], selected: SessionModel, effort: String?,
                permissionModes: [SessionPermissionMode], defaultMode: SessionPermissionMode?,
                overrideMode: SessionPermissionMode?, boundAgentID: String? = nil) {
        self.boundAgentID = boundAgentID
        self.userID = userID
        self.nodeID = nodeID
        self.sessionID = sessionID
        self.title = title
        self.provider = provider
        self.models = models
        self.selected = selected
        self.effort = effort
        self.permissionModes = permissionModes
        self.defaultMode = defaultMode
        self.overrideMode = overrideMode
    }

    /// Reset is also sensitive because the Computer default can change before the write.
    public func requiresConfirmation(_ change: SessionPreferenceChange) -> Bool {
        switch change {
        case .model, .permission(.askForApproval): false
        case .permission(.approveForMe): effectiveMode != .fullAccess
        case .permission(.fullAccess), .permission(nil): true
        }
    }
}

/// A single provider-scoped read keeps permission and model controls on the same revision.
public protocol SessionCatalogServing: Sendable {
    func sessionCatalog(provider: String, refresh: Bool) async throws -> SessionCatalog
    func sessionCatalog(provider: String, refresh: Bool, prewarm: String?) async throws -> SessionCatalog
    func leaveDraftPrewarm() async
}

public struct SessionCatalog: Equatable, Sendable {
    public let choices: [SessionModelChoice]
    public let permissionModes: [SessionPermissionMode]
    public let defaultMode: SessionPermissionMode?

    public let defaultAttachmentKinds: [String]
    public let agentAttachmentKinds: [String]?

    public init(choices: [SessionModelChoice], permissionModes: [SessionPermissionMode], defaultMode: SessionPermissionMode?,
                defaultAttachmentKinds: [String] = [], agentAttachmentKinds: [String]? = nil) {
        self.defaultAttachmentKinds = defaultAttachmentKinds
        self.agentAttachmentKinds = agentAttachmentKinds
        self.choices = choices
        self.permissionModes = permissionModes
        self.defaultMode = defaultMode
    }
}

public extension SessionCatalogServing {
    func sessionCatalog(provider: String) async throws -> SessionCatalog {
        try await sessionCatalog(provider: provider, refresh: false)
    }

    func sessionCatalog(provider: String, refresh: Bool, prewarm _: String?) async throws -> SessionCatalog {
        try await sessionCatalog(provider: provider, refresh: refresh)
    }

    func leaveDraftPrewarm() async {}
}

public extension SessionPreferencesServing {
    func sessionPreferences(sessionID: String, provider: String) async throws -> SessionPreferences {
        try await sessionPreferences(sessionID: sessionID, provider: provider, refresh: false)
    }
}

public extension AgentPrimaryServing {
    func agentPreferences(sessionID: String, provider: String, agentID: String) async throws -> SessionPreferences {
        try await agentPreferences(sessionID: sessionID, provider: provider, agentID: agentID, refresh: false)
    }
}
