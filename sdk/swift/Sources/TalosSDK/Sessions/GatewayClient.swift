import TalosModels
import TalosWire
import Foundation

/// Every operation, including live events, uses this immutable account/Computer route.
public struct GatewayClient: SessionServing {
    let http: HTTPClient
    private(set) var resumePoint = SessionResumePoint()
    private(set) var historyPageSize = 20

    /// Use a smaller history window on constrained connections. Keep at least two
    /// completed turns so adjacent windows overlap when the running turn ends.
    public func withHistoryPageSize(_ size: Int) throws -> Self {
        guard (2...20).contains(size) else { throw ServiceError.invalidRequest }
        var client = self
        client.historyPageSize = size
        client.resumePoint = SessionResumePoint()
        return client
    }

    let nodeID: String
    let userID: String
    public let routeManager: ComputerConnectionManager?

    public init(http: HTTPClient, token: String, userID: String, nodeID: String) {
        self.init(http: http, token: token, userID: userID, nodeID: nodeID, routeManager: nil)
    }

    // A manager may only be attached after ConnectionClient validates and registers its scope.
    init(
        http: HTTPClient, token: String, userID: String, nodeID: String,
        routeManager: ComputerConnectionManager?
    ) {
        self.http = http.scoped(token: token, userID: userID, nodeID: nodeID, routeGuard: routeManager)
        self.nodeID = nodeID
        self.userID = userID
        self.routeManager = routeManager
    }

    private static let providerNames = [
        "kernel": "Talos", "codex": "Codex", "antigravity": "Antigravity",
        "claude": "Claude Code", "pi": "Pi"
    ]

    var nodeQuery: URLQueryItem { URLQueryItem(name: "nodeId", value: nodeID) }

    public func waitingForInput(sessionID: String) async throws -> Bool {
        struct Response: Decodable {
            struct Turn: Decodable {
                let identity: TurnIdentity
                let state: String
                let cancellationRequested: Bool?
            }
            let activeTurn: Turn?
        }
        let response: Response = try await get(.sessionActiveTurn(sessionID))
        guard let active = response.activeTurn else { return false }
        guard active.identity.sessionId == sessionID else { throw ServiceError.invalidResponse }
        return active.state == "waitingForInput" && active.cancellationRequested != true
    }

    public func session(id: String) async throws -> SessionSummary {
        // Only list entries carry hasActiveTurn. Read current execution after checking the owner.
        let response: Wire.SessionGetResponse = try await get(.sessionGet(id))
        let row = response.session
        guard row.id == id else { throw ServiceError.invalidResponse }
        guard row.nodeId == nodeID, row.userId == userID, row.boundAgentId.value == nil else {
            throw ServiceError.forbidden
        }
        let state: ActiveResponse = try await get(.sessionActiveTurn(id))
        if let active = state.activeTurn, active.identity.sessionId != id { throw ServiceError.invalidResponse }
        return SessionSummary(id: id, title: row.title,
                              lastActivity: Date(timeIntervalSince1970: Double(row.lastActivity) / 1000),
                              hasActiveTurn: state.activeTurn != nil, providerKind: row.providerKind.rawValue,
                              projectID: row.projectId.value, pinned: row.pinned, sessionKind: row.sessionKind.rawValue)
    }

    public func list(cursor: String?) async throws -> SessionPage {
        try await sessions(cursor: cursor, ordinaryOnly: true)
    }

    public func recent(cursor: String?) async throws -> SessionPage {
        try await sessions(cursor: cursor)
    }

    public func list(projectID: String, cursor: String?) async throws -> SessionPage {
        guard !projectID.isEmpty else { throw ServiceError.invalidRequest }
        return try await sessions(cursor: cursor, projectID: projectID)
    }

    private func sessions(cursor: String?, projectID: String? = nil, ordinaryOnly: Bool = false) async throws -> SessionPage {
        var query = [nodeQuery]
        if ordinaryOnly { query.append(URLQueryItem(name: "withoutProject", value: "true")) }
        if let projectID { query.append(URLQueryItem(name: "projectId", value: projectID)) }
        query.append(URLQueryItem(name: "limit", value: "20"))
        if let cursor { query.append(URLQueryItem(name: "after", value: cursor)) }
        let page: ListResponse = try await get(.sessionList, query: query)
        let rows = try page.sessions.compactMap { row -> SessionSummary? in
            guard row.userId == userID, row.nodeId == nodeID else { throw ServiceError.forbidden }
            if let projectID, row.projectId != projectID { throw ServiceError.forbidden }
            // The server also groups orphaned Project references with unbound Sessions.
            guard row.boundAgentId == nil else { return nil }
            return row.summary(ordinaryOnly: ordinaryOnly)
        }
        return SessionPage(sessions: rows, nextCursor: page.nextCursor)
    }

    public func providers() async throws -> [AgentProvider] {
        let route = try GatewayRoute.agentProviderList(nodeID)
        let response: ProviderResponse = try await get(route)
        return response.data.compactMap { item in
            guard item.available, let name = Self.providerNames[item.providerKind] else { return nil }
            return AgentProvider(id: item.providerKind, name: name)
        }
    }

    func readCatalog<T: Decodable>(_ provider: String) async throws -> T {
        let query = [nodeQuery, URLQueryItem(name: "providerKind", value: provider)]
        return try Self.decode(try await catalogHTTP(provider).request(.modelList, query: query))
    }

    public func models(provider: String) async throws -> [SessionModel] {
        guard Self.providerNames[provider] != nil else { throw ServiceError.invalidRequest }
        let catalog: ModelResponse = try await readCatalog(provider)
        return catalog.models.compactMap { model in
            guard !model.id.isEmpty else { return nil }
            let caps = model.selection_capabilities
            let supportsEffort = caps != nil && caps?.reasoning != "none"
            let label = model.name.flatMap { $0.isEmpty ? nil : $0 } ?? model.id
            return SessionModel(provider: model.provider, modelID: model.id, name: label,
                                efforts: supportsEffort ? caps?.reasoning_efforts ?? [] : [],
                                defaultEffort: supportsEffort ? caps?.default_reasoning_effort : nil,
                                providerManaged: catalog.defaultModelSelection.agentOptions != nil,
                                attachmentKinds: attachmentKinds(catalog.agentInput ?? model.input))
        }
    }

    public func start(_ submission: TurnSubmission) async throws -> TurnAdmission {
        let body = try Self.startBody(submission, nodeID: nodeID, userID: userID)
        if !submission.attachments.isEmpty {
            try await validateAttachments(submission)
            try Task.checkCancellation()
        }
        return try await admit(submission, body: body)
    }

    /// agent/send only admits text. Reserved and established Primary Sessions accept files through turn/start.
    public func sendAgentFiles(_ submission: TurnSubmission, provider: String, agentID: String) async throws -> TurnAdmission {
        guard !submission.attachments.isEmpty, submission.providerKind == nil, submission.model == nil,
              submission.effort == nil, submission.activation == nil, submission.permissionMode == nil,
              submission.projectID == nil else { throw ServiceError.invalidRequest }
        let body = try Self.startBody(submission, nodeID: nodeID, userID: userID)
        let prefs = try await agentPreferences(sessionID: submission.sessionID, provider: provider, agentID: agentID)
        try await validateReferences(submission, kinds: prefs.selected.attachmentKinds)
        try Task.checkCancellation()
        return try await admit(submission, body: body)
    }

    private func admit(_ submission: TurnSubmission, body: Data) async throws -> TurnAdmission {
        let data = try await http.request("POST", "/v1/turns/start", body: body,
                                          headers: ["idempotency-key": submission.requestID])
        let ack: AdmissionResponse = try Self.decode(data)
        guard ack.sessionId == submission.sessionID, !ack.turnId.isEmpty else {
            throw ServiceError.invalidResponse
        }
        return TurnAdmission(turnID: ack.turnId, status: ack.status, messageID: ack.messageId)
    }

    public func interrupt(sessionID: String, turnID: String) async throws {
        guard !sessionID.isEmpty, !turnID.isEmpty else { throw ServiceError.invalidRequest }
        let target = TurnIdentity(sessionId: sessionID, turnId: turnID)
        let body = try JSONEncoder().encode(["identity": target])
        let data = try await http.request(.turnInterrupt, body: body)
        let ack: InterruptResponse = try Self.decode(data)
        guard ack.identity == target else { throw ServiceError.invalidResponse }
        switch ack.outcome.type {
        case "cancelled", "completed": return
        case "cleanupUnconfirmed": throw ServiceError.server(code: "cleanupUnconfirmed")
        default: throw ServiceError.invalidResponse
        }
    }

    static func startBody(_ submission: TurnSubmission, nodeID: String, userID: String? = nil) throws -> Data {
        let hasText = !submission.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        guard submission.followUpTurnID == nil, hasText || (!submission.attachments.isEmpty && submission.activation == nil),
              !submission.sessionID.isEmpty, !submission.requestID.isEmpty,
              submission.requestID.utf8.allSatisfy({ (33...126).contains($0) }),
              !nodeID.isEmpty else { throw ServiceError.invalidRequest }
        var body: [String: Any] = [
            "nodeId": nodeID,
            "sessionId": submission.sessionID,
            "clientRequestId": submission.requestID,
            "modelSelection": NSNull(),
            "userPermissionMode": NSNull()
        ]
        var content: [[String: String]] = []
        if let skill = submission.activation {
            guard skill.computerID == nodeID, !skill.path.allSatisfy(\.isWhitespace), !skill.prompt.allSatisfy(\.isWhitespace) else {
                throw ServiceError.invalidRequest
            }
            content.append(["type": "skillSelection", "name": skill.mode.rawValue, "path": skill.path])
            content.append(["type": "text", "text": skill.prompt])
        } else if hasText {
            content.append(["type": "text", "text": submission.text])
        }
        var ids = Set<String>()
        for file in submission.attachments {
            guard !file.userID.isEmpty, file.userID == userID, file.computerID == nodeID,
                  file.matches(projectID: submission.projectID) else { throw ServiceError.forbidden }
            guard !file.id.allSatisfy(\.isWhitespace), ids.insert(file.id).inserted,
                  submission.model?.supports(file) != false else { throw ServiceError.invalidRequest }
            content.append(["type": "file", "fileId": file.id])
        }
        body["input"] = ["content": content]
        if let projectID = submission.projectID, submission.providerKind != nil {
            guard !projectID.isEmpty else { throw ServiceError.invalidRequest }
            body["projectId"] = projectID
            body["currentDirectory"] = NSNull()
        }
        if let placement = submission.gitPlacement {
            guard submission.providerKind != nil, submission.projectID != nil else { throw ServiceError.invalidRequest }
            body["gitPlacement"] = try JSONSerialization.jsonObject(with: JSONEncoder().encode(placement.wire))
        }
        if let provider = submission.providerKind {
            guard providerNames[provider] != nil else { throw ServiceError.invalidRequest }
            body["providerKind"] = provider
        }
        if let permissionMode = submission.permissionMode {
            guard submission.providerKind != nil else { throw ServiceError.invalidRequest }
            body["userPermissionMode"] = permissionMode.rawValue
        }
        if let model = submission.model {
            if let effort = submission.effort, !model.efforts.contains(effort), effort != model.defaultEffort {
                throw ServiceError.invalidRequest
            }
            var selection: [String: Any] = [
                "modelRef": ["id": model.modelID, "provider": model.provider],
                "reasoningEffort": (submission.effort ?? model.defaultEffort) as Any? ?? NSNull()
            ]
            if model.providerManaged { selection["agentOptions"] = [String: String]() }
            body["modelSelection"] = selection
        } else if submission.effort != nil {
            throw ServiceError.invalidRequest
        }
        // Manual retry of a persisted TurnSubmission must produce byte-identical JSON.
        return try JSONSerialization.data(withJSONObject: body, options: [.sortedKeys, .withoutEscapingSlashes])
    }

    static func component(_ id: String) throws -> String {
        guard !id.isEmpty, id != ".", id != "..",
              let encoded = id.addingPercentEncoding(withAllowedCharacters:
                CharacterSet(charactersIn: "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-._~"))
        else { throw ServiceError.invalidRequest }
        return encoded
    }

    func get<Value: Decodable>(_ route: GatewayRoute, query: [URLQueryItem] = []) async throws -> Value {
        try Self.decode(try await http.request(route, query: query))
    }

    static func decode<Value: Decodable>(_ data: Data) throws -> Value {
        do { return try JSONDecoder().decode(Value.self, from: data) }
        catch { throw ServiceError.invalidResponse }
    }
}

struct TurnIdentity: Codable, Equatable {
    let sessionId: String
    let turnId: String
}

private struct AdmissionResponse: Decodable {
    let messageId: String?
    let sessionId: String
    let turnId: String
    let status: TurnAdmission.Status
}

private struct InterruptResponse: Decodable {
    struct Outcome: Decodable { let type: String }
    let identity: TurnIdentity
    let outcome: Outcome
}

private struct ListResponse: Decodable {
    struct Row: Decodable {
        let id: String
        let title: String
        let userId: String
        let nodeId: String
        let lastActivity: UInt64
        let hasActiveTurn: Bool
        let providerKind: String
        let boundAgentId: String?
        let projectId: String?
        let sessionKind: String?
        let pinned: Bool?

        func summary(ordinaryOnly: Bool = false) -> SessionSummary {
            SessionSummary(id: id, title: title, lastActivity: Date(timeIntervalSince1970: Double(lastActivity) / 1000),
                           hasActiveTurn: hasActiveTurn, providerKind: providerKind,
                           projectID: ordinaryOnly ? nil : projectId, pinned: pinned, sessionKind: sessionKind)
        }
    }
    let sessions: [Row]
    let nextCursor: String?
}

private struct ProviderResponse: Decodable {
    struct Entry: Decodable {
        let providerKind: String
        let available: Bool
    }
    let data: [Entry]
}

private struct ModelResponse: Decodable {
    struct Capabilities: Decodable {
        let reasoning: String
        let reasoning_efforts: [String]
        let default_reasoning_effort: String?
    }
    struct Model: Decodable {
        let id: String
        let name: String?
        let provider: String
        let selection_capabilities: Capabilities?
        let input: [String]?
    }
    struct Selection: Decodable {
        struct Options: Decodable {}
        let agentOptions: Options?
    }
    let models: [Model]
    let agentInput: [String]?
    let defaultModelSelection: Selection
}
