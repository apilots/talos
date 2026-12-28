import TalosModels
@testable import SessionsFeature
import SessionStorage
import Foundation
import Testing

private actor ProjectFixture: SessionServing, SessionHistoryServing, SessionManaging {
    private var isPinned = false
    private var deleted = false

    private var failIndex = false
    private var failWrite = false
    private(set) var pinWrites: [Bool] = []
    func setIndexFailure(_ fail: Bool) { failIndex = fail }
    func setWriteFailure(_ fail: Bool) { failWrite = fail }

    func pinnedSessions(projectID: String?) async throws -> [SessionSummary] {
        if failIndex { throw ServiceError.network }
        return isPinned ? [row] : []
    }
    func actions(sessionID: String, projectID: String?) async throws -> SessionActionState {
        guard sessionID == row.id, projectID == row.projectID else { throw ServiceError.forbidden }
        return SessionActionState(pinned: isPinned, canFork: true)
    }

    private(set) var forkIDs: [String] = []
    func fork(sessionID: String, projectID: String?, turnID: String, requestID: String) async throws -> String {
        guard sessionID == row.id, projectID == row.projectID, turnID == "done" else { throw ServiceError.forbidden }
        forkIDs.append(requestID)
        if failWrite { throw ServiceError.network }
        return "child"
    }

    func session(id: String) async throws -> SessionSummary {
        guard id == "child" else { throw ServiceError.invalidRequest }
        return .init(id: id, title: "Branch", lastActivity: row.lastActivity, hasActiveTurn: false,
                     providerKind: row.providerKind, projectID: row.projectID)
    }

    func setPinned(_ pinned: Bool, sessionID: String) async throws {
        guard sessionID == row.id else { throw ServiceError.forbidden }
        pinWrites.append(pinned)
        if failWrite { throw ServiceError.network }
        isPinned = pinned
    }
    func deleteSession(sessionID: String) async throws {
        guard sessionID == row.id else { throw ServiceError.forbidden }
        deleted = true
        isPinned = false
    }

    let project = SessionProject(id: "p", name: "Notes")
    let row = SessionSummary(id: "s", title: "Plan", lastActivity: .now, hasActiveTurn: true,
                             providerKind: "kernel", projectID: "p")
    var submissions: [TurnSubmission] = []
    var inspections: [String] = []
    var queryHistory = false
    var denied = false

    func configureSearch(denied: Bool = false) {
        queryHistory = true
        self.denied = denied
    }

    func projects() async throws -> [SessionProject] { [project] }
    func validateProjectDirectory(_ path: String) async throws -> String { path }
    func list(cursor: String?) async throws -> SessionPage {
        SessionPage(sessions: [.init(id: "o", title: "Other", lastActivity: .now,
                                     hasActiveTurn: false, providerKind: "kernel")])
    }
    func recent(cursor: String?) async throws -> SessionPage {
        if queryHistory {
            if cursor == nil { return SessionPage(sessions: [row], nextCursor: "2") }
            return try await list(cursor: cursor)
        }
        let ordinary = try await list(cursor: cursor)
        return SessionPage(sessions: (deleted ? [] : [row]) + ordinary.sessions)
    }
    func list(projectID: String, cursor: String?) async throws -> SessionPage {
        SessionPage(sessions: deleted ? [] : [row])
    }
    func waitingForInput(sessionID: String) async throws -> Bool {
        inspections.append(sessionID)
        return true
    }
    func snapshot(sessionID: String) async throws -> SessionSnapshot {
        SessionSnapshot(messages: [], completedTurnIDs: sessionID == row.id ? ["done"] : [], olderCursor: queryHistory && sessionID == "o" ? "older" : nil)
    }
    func olderHistory(sessionID: String, cursor: String) async throws -> SessionSnapshot {
        guard !denied else { throw ServiceError.forbidden }
        return SessionSnapshot(messages: [.init(id: "m", role: .assistant, text: "Early delivery")])
    }
    nonisolated func updates(sessionID: String, after: String?) -> AsyncThrowingStream<SessionSnapshot, Error> {
        AsyncThrowingStream { $0.finish() }
    }
    func start(_ submission: TurnSubmission) async throws -> TurnAdmission {
        submissions.append(submission)
        throw ServiceError.network
    }
    func interrupt(sessionID: String, turnID: String) async throws {}
    func providers() async throws -> [AgentProvider] { [.init(id: "kernel", name: "Talos")] }
    func models(provider: String) async throws -> [SessionModel] { [] }
}

@MainActor
struct ProjectSessionTests {
    private let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
    private let service = ProjectFixture()

    private var scope: SessionScope {
        SessionScope(service: service, drafts: SessionDraftStore(userID: "u", computerID: "mac", root: root),
                     computerName: "Mac", onUnauthorized: {}, onUnavailable: {})
    }

    @Test func forkUsesCompletedTurnAndRetainsRequestAcrossRetries() async throws {
        var source = scope
        source.management = service
        let store = ConversationStore(scope: source, session: service.row, project: service.project)
        await store.observe()
        await #expect(throws: ServiceError.invalidRequest) { try await store.fork(at: "done") }
        store.canFork = true
        await #expect(throws: ServiceError.invalidRequest) { try await store.fork(at: "unknown") }
        #expect(await service.forkIDs.isEmpty)
        await service.setWriteFailure(true)
        await #expect(throws: ServiceError.network) { try await store.fork(at: "done") }
        await service.setWriteFailure(false)
        let branch = try await store.fork(at: "done")
        #expect(branch.id == "child" && branch.projectID == "p" && store.sessionID == "s")
        _ = try await store.fork(at: "done")
        let ids = await service.forkIDs
        try #require(ids.count == 3)
        #expect(ids[0] == ids[1] && ids[1] != ids[2])
    }

    @Test func pinChangesSurviveFailedPinReadsUntilRecovery() async throws {
        var source = scope
        source.management = service
        let home = SessionListStore(scope: source)
        await home.loadProjects()
        await service.setIndexFailure(true)
        await home.reload()
        #expect(home.pinFailure != nil)
        #expect(home.results.map(\.id) == ["s", "o"])

        await home.change(service.row, .pin(true))
        #expect(await service.pinWrites == [true])
        #expect(home.managementFailure == nil)
        #expect(home.pinnedIDs == ["s"])
        await home.reload()
        #expect(home.pinnedIDs == ["s"])
        #expect(home.results.filter { $0.id == "s" }.count == 1)

        await service.setIndexFailure(false)
        await home.reload()
        #expect(home.pinFailure == nil)
        #expect(home.pinnedIDs == ["s"])
        #expect(home.results.filter { $0.id == "s" }.count == 1)

        await service.setIndexFailure(true)
        await home.reload()
        await home.change(service.row, .pin(false))
        #expect(await service.pinWrites == [true, false])
        #expect(home.managementFailure == nil)
        #expect(home.pinnedIDs.isEmpty)
        await home.reload()
        #expect(home.pinnedIDs.isEmpty)
        await service.setIndexFailure(false)
        await home.reload()
        #expect(home.pinFailure == nil)
        #expect(home.pinnedIDs.isEmpty)
        #expect(home.results.filter { $0.id == "s" }.count == 1)
    }

    @Test func failedPinWriteDoesNotAssumeSuccess() async throws {
        var source = scope
        source.management = service
        let home = SessionListStore(scope: source)
        await home.loadProjects()
        await service.setIndexFailure(true)
        await home.reload()
        await service.setWriteFailure(true)
        await home.change(service.row, .pin(true))
        #expect(await service.pinWrites == [true])
        #expect(home.managementFailure != nil)
        #expect(home.pinnedIDs.isEmpty)
        await service.setIndexFailure(false)
        await home.reload()
        #expect(home.pinnedIDs.isEmpty)
    }

    @Test func pinUsesCurrentRowIdentity() async throws {
        var source = scope
        source.management = service
        let home = SessionListStore(scope: source)
        await home.loadProjects()
        await home.reload()
        let stale = SessionSummary(id: "s", title: "Old title", lastActivity: .distantPast,
                                   hasActiveTurn: false, providerKind: "kernel", projectID: "p")
        let foreign = SessionSummary(id: "s", title: "Plan", lastActivity: .now,
                                     hasActiveTurn: true, providerKind: "kernel", projectID: "other")
        await home.change(foreign, .pin(true))
        #expect(await service.pinWrites.isEmpty)
        await home.change(stale, .pin(true))
        #expect(await service.pinWrites == [true])
        #expect(home.pinnedIDs == ["s"])
        try await service.deleteSession(sessionID: "s")
        await home.reload()
        await home.change(stale, .pin(false))
        #expect(await service.pinWrites == [true])
    }

    @Test func pinAndDeleteUseComputerStateAcrossHomeAndProject() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        var source = scope
        source.management = service
        let home = SessionListStore(scope: source)
        await home.loadProjects()
        await home.reload()
        await home.change(service.row, .pin(true))
        #expect(home.pinnedIDs == ["s"])
        #expect(home.results.map(\.id) == ["s", "o"])
        let history = SessionListStore(scope: source, project: service.project)
        await history.projectStore.load()
        await history.reload()
        #expect(history.pinnedIDs == ["s"])
        await history.change(service.row, .pin(false))
        #expect(history.pinnedIDs.isEmpty)
        await home.reload()
        #expect(home.pinnedIDs.isEmpty)
        let other = try #require(home.results.last)
        await home.change(other, .delete)
        #expect(home.managementFailure != nil)
        #expect(home.results.count == 2)
        await home.change(service.row, .delete)
        #expect(home.managementFailure == nil)
        #expect(home.results.map(\.id) == ["o"])
        await history.reload()
        #expect(history.results.isEmpty)
    }

    @Test func mixedHomeAndScopedHistory() async throws {
        let home = SessionListStore(scope: scope)
        await home.loadProjects()
        await home.reload()
        let project = try #require(home.projects.first)
        #expect(home.results.map(\.id) == ["s", "o"])
        home.filter = .ordinary
        #expect(home.results.map(\.id) == ["o"])
        home.filter = .projects
        #expect(home.results.map(\.id) == ["s"])
        #expect(await service.inspections == ["s"])
        home.filter = .active
        #expect(home.results.isEmpty)
        home.filter = .waiting
        await home.reload()
        #expect(await service.inspections == ["s", "s"])
        #expect(home.results.map(\.id) == ["s"])
        let history = SessionListStore(scope: scope, project: project)
        await history.reload()
        #expect(history.waitingIDs == ["s"])
        let row = try #require(history.results.first)
        #expect(home.owner(of: row) == project)
        let other = SessionListStore(scope: scope, project: .init(id: "other", name: "Notes"))
        await other.reload()
        #expect(other.failure != nil && other.results.isEmpty)
    }

    @Test func searchesContextThenAllPagesIncludingOlderMessages() async throws {
        let home = SessionListStore(scope: scope)
        await home.loadProjects()
        await home.reload()
        home.search = "notes"
        #expect(home.results.map(\.id) == ["s"])
        home.search = "mac"
        #expect(home.results.count == 2)
        await service.configureSearch()
        home.search = "delivery"
        #expect(home.results.isEmpty)
        home.searchMessages()
        let deadline = ContinuousClock.now + .seconds(3)
        while home.searchingMessages {
            try #require(ContinuousClock.now < deadline)
            await Task.yield()
        }
        #expect(home.results.map(\.id) == ["o"])
        #expect(home.searched && home.searchFailure == nil)
        await service.configureSearch(denied: true)
        home.search = "missing"
        home.searchMessages()
        while home.searchingMessages {
            try #require(ContinuousClock.now < deadline)
            await Task.yield()
        }
        #expect(home.searchFailure != nil)
        home.searchMessages()
        home.search = "Plan"
        await Task.yield()
        #expect(!home.searchingMessages && home.searchFailure == nil)
        #expect(home.results.map(\.id) == ["s"])
    }

    @Test func groupsProjectRowsByLocalCalendarDay() throws {
        let date = Date()
        #expect(SessionDay(date) == .today)
        let yesterday = try #require(Calendar.current.date(byAdding: .day, value: -1, to: date))
        #expect(SessionDay(yesterday) == .yesterday)
        #expect(SessionDay(.distantPast) == .older)
    }

    @Test func deletingSessionDraftRejectsOtherIDsAndPreventsResaving() throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let source = scope
        let chat = ConversationStore(scope: source, session: service.row)
        let drafts = source.drafts.scoped(projectID: service.project.id)
        chat.setText("Saved draft")
        chat.flush()
        chat.setText("Unsaved edit")
        do {
            try chat.clearDeletedSessionDraft("other")
            Issue.record("Expected a different session ID to be rejected")
        } catch is CancellationError {}
        #expect(try drafts.load(service.row.id).text == "Saved draft")
        try chat.clearDeletedSessionDraft(service.row.id)
        chat.flush()
        #expect(try drafts.load(service.row.id).text.isEmpty)
    }

    @Test func rejectedProjectDraftCannotCrossDestinationsOrLogout() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let source = scope
        let project = service.project
        let chat = ConversationStore(scope: source, session: nil, project: project)
        await chat.loadCatalog()
        chat.setText("Plan")
        await chat.send()
        let request = try #require(await service.submissions.first)
        #expect(request.projectID == project.id)
        #expect(try source.drafts.load(nil).text.isEmpty)
        #expect(try source.drafts.scoped(projectID: "other").load(nil).text.isEmpty)
        let restored = ConversationStore(scope: source, session: nil, project: project)
        #expect(restored.draft.pending == request)
        let existing = ConversationStore(scope: source, session: service.row)
        #expect(existing.draft.text.isEmpty)
        await existing.observe()
        existing.setText("Resume")
        await existing.send()
        let next = try #require(await service.submissions.last)
        #expect(next.providerKind == nil && next.sessionID == "s" && next.projectID == project.id)
        try SessionDraftStore.removeAll(userID: "u", root: root)
        #expect(!source.drafts.scoped(projectID: "another").isCurrent)
        #expect(try scope.drafts.scoped(projectID: project.id).load(nil).text.isEmpty)
    }
}
