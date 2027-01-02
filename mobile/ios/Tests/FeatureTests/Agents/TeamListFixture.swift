import TalosModels

actor TeamListFixture: SessionServing, AgentTeamServing {
    let teams: [AgentTeam]
    let members: [AgentMember]
    let verified: SessionSummary?
    private var response: SessionSnapshot
    private let admissionGate: AsyncStream<Void>?
    private let stream: AsyncThrowingStream<SessionSnapshot, Error>?
    func setSnapshot(_ value: SessionSnapshot) { response = value }
    var requests: [TurnSubmission] = []
    var sendRequests: [(String, String, String)] = []
    var snapshots: [String] = []
    var workReads: [String] = []
    var resolutions: [PendingAction] = []
    var interruptions: [(String, String)] = []
    var cancelled: [String] = []
    var error: ServiceError?

    init(teams: [AgentTeam] = [], members: [AgentMember] = [], verified: SessionSummary? = nil,
         snapshot: SessionSnapshot = .init(messages: []),
         stream: AsyncThrowingStream<SessionSnapshot, Error>? = nil, admissionGate: AsyncStream<Void>? = nil) {
        self.admissionGate = admissionGate
        self.stream = stream
        self.teams = teams
        self.members = members
        self.verified = verified
        response = snapshot
    }

    func setError(_ value: ServiceError?) { error = value }
    func agentTeams() throws -> [AgentTeam] {
        if let error { throw error }
        return teams
    }
    func agentMembers(teamID: String?) -> [AgentMember] {
        members.filter { teamID == nil || $0.teamID == teamID }
    }
    func agentMember(agentID: String) throws -> AgentMember {
        guard let member = members.first(where: { $0.id == agentID }) else { throw ServiceError.invalidRequest }
        return member
    }
    func verifyAgentSession(agentID: String, sessionID: String) throws -> SessionSummary? {
        if let error { throw error }
        return verified
    }
    func sendAgent(agentID: String, text: String, requestID: String) async throws -> AgentAdmission {
        sendRequests.append((agentID, text, requestID))
        if let admissionGate { for await _ in admissionGate { break } }
        if let error { throw error }
        return .init(sessionID: verified?.id ?? "primary-\(agentID)", turn: .init(turnID: "turn", status: .accepted))
    }
    func start(_ submission: TurnSubmission) throws -> TurnAdmission {
        requests.append(submission)
        if let error { throw error }
        return .init(turnID: "turn", status: .accepted)
    }
    func snapshot(sessionID: String) throws -> SessionSnapshot {
        snapshots.append(sessionID)
        if let error { throw error }
        return response
    }
    nonisolated func updates(sessionID: String, after: String?) -> AsyncThrowingStream<SessionSnapshot, Error> {
        stream ?? AsyncThrowingStream { $0.finish() }
    }

    func providers() -> [AgentProvider] { [.init(id: "kernel", name: "Talos")] }
    func models(provider: String) -> [SessionModel] { [] }
    func sessionCatalog(provider: String, refresh: Bool = false) -> SessionCatalog { .init(choices: [], permissionModes: [], defaultMode: nil) }
    func agentCatalog(agentID: String, refresh: Bool = false) -> SessionCatalog { sessionCatalog(provider: "kernel") }
    func list(cursor: String?) -> SessionPage { .init(sessions: []) }
    func interrupt(sessionID: String, turnID: String) {}
    func agentWorkOwner(sessionID: String) throws -> String {
        guard sessionID == verified?.id, let owner = members.last else { throw ServiceError.invalidResponse }
        return owner.id
    }
    func agentWorkSnapshot(sessionID: String) throws -> SessionSnapshot {
        workReads.append(sessionID)
        if let error { throw error }
        return response
    }
    func resolve(_ action: PendingAction, response: ActionResponse) throws {
        resolutions.append(action)
        if let error { throw error }
    }
    func agentWorkSession(agentID: String, sessionID: String) throws -> SessionSummary {
        guard let verified, verified.id == sessionID, members.last?.id == agentID else { throw ServiceError.forbidden }
        return verified
    }
    func agentWork(agentID: String, cursor: String?) -> SessionPage { .init(sessions: []) }
    func agentDelegations(sessionID: String) -> [AgentDelegation] { [] }
    func cancelDelegation(sessionID: String, id: String) -> [AgentDelegation] {
        cancelled.append(id)
        return []
    }
    func interruptRequest(sessionID: String, requestID: String) throws {
        interruptions.append((sessionID, requestID))
        if let error { throw error }
    }
    func agentExchange(sessionID: String, requestID: String) -> [AgentExchangeMessage] { [] }
    func createAgentTeam(name: String, teamID: String) throws -> AgentTeam { throw ServiceError.invalidRequest }
    func createAgent(teamID: String, draft: AgentDraft) throws -> AgentMember { throw ServiceError.invalidRequest }
    func updateAgent(_ member: AgentMember, draft: AgentDraft) throws -> AgentMember { throw ServiceError.invalidRequest }
    func deleteAgent(_ member: AgentMember) throws { throw ServiceError.invalidRequest }
    func handoffAgent(_ member: AgentMember, successor: AgentMember) throws { throw ServiceError.invalidRequest }
    func moveAgent(_ member: AgentMember, teamID: String, successor: AgentMember?) throws { throw ServiceError.invalidRequest }
}
