import TalosModels
@testable import SessionsFeature
import SessionStorage
import Foundation
import Testing

private actor ProjectFixture: SessionServing, SessionHistoryServing, SessionManaging, SessionGitServing {
    private var isPinned = false
    private var deleted = false

    private var failIndex = false
    private var pagePin: Bool?
    private var useSecondPage = false
    func setPagePin(_ value: Bool, secondPage: Bool = false) {
        pagePin = value
        useSecondPage = secondPage
    }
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
        return SessionActionState(title: row.title, pinned: isPinned, canFork: true)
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

    private(set) var titleWrites: [String] = []
    func renameSession(_ title: String, sessionID: String, projectID: String?) async throws -> String {
        guard sessionID == row.id, projectID == row.projectID else { throw ServiceError.forbidden }
        if failWrite { throw ServiceError.network }
        titleWrites.append(title)
        return title.trimmingCharacters(in: .whitespacesAndNewlines)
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

    var worktreeStatus = SessionWorktree()
    private var repairError = ServiceError.server(code: "conflict")
    func setRepairError(_ error: ServiceError) { repairError = error }
    var actions: [SessionWorktreeAction] = []
    func setWorktree(_ status: SessionWorktree) { worktreeStatus = status }
    func sessionCheckout(sessionID: String) async throws -> SessionCheckout? { nil }
    func projectCheckout(projectID: String) async throws -> SessionCheckout? {
        guard projectID == project.id else { throw ServiceError.forbidden }
        return .init(root: "/repo", currentBranch: "refs/heads/main", branches: [
            .init(name: "main", fullRef: "refs/heads/main", local: true),
            .init(name: "topic", fullRef: "refs/heads/topic", local: true),
            .init(name: "origin/main", fullRef: "refs/remotes/origin/main", local: false)
        ])
    }
    func worktree(sessionID: String, action: SessionWorktreeAction) async throws -> SessionWorktree {
        guard sessionID == row.id else { throw ServiceError.forbidden }
        actions.append(action)
        switch action {
        case .status, .list: return worktreeStatus
        case .repair(_, nil): throw repairError
        default: return SessionWorktree()
        }
    }

    func projects() async throws -> [SessionProject] { [project] }
    func validateProjectDirectory(_ path: String) async throws -> String { path }
    func list(cursor: String?) async throws -> SessionPage {
        SessionPage(sessions: [.init(id: "o", title: "Other", lastActivity: .now,
                                     hasActiveTurn: false, providerKind: "kernel")])
    }
    func recent(cursor: String?) async throws -> SessionPage {
        if let pagePin {
            if useSecondPage, cursor == nil {
                let ordinary = try await list(cursor: nil)
                return SessionPage(sessions: ordinary.sessions, nextCursor: "2")
            }
            let title = useSecondPage ? "Updated" : "Renamed"
            return SessionPage(sessions: [.init(id: row.id, title: title, lastActivity: row.lastActivity,
                hasActiveTurn: false, providerKind: row.providerKind, projectID: row.projectID, pinned: pagePin)])
        }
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

    @Test func titleChangesOnlyAfterMatchingSessionAcknowledgement() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        var source = scope
        source.management = service
        let store = ConversationStore(scope: source, session: service.row, project: service.project)
        await #expect(throws: ServiceError.invalidRequest) { try await store.renameSession("New", id: "other") }
        await service.setWriteFailure(true)
        await #expect(throws: ServiceError.network) { try await store.renameSession("New", id: "s") }
        #expect(store.title == service.row.title)
        await service.setWriteFailure(false)
        try await store.renameSession("  Review  ", id: "s")
        #expect(store.title == "Review")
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

    @Test func previewUsesLatestVisibleMessagesInOrder() {
        let page = SessionSnapshot(messages: [
            .init(id: "old", role: .user, text: "Old prompt"),
            .init(id: "first", role: .assistant, text: "Done"),
            .init(id: "file", role: .user, parts: [.file]),
            .init(id: "status", role: .system, text: "Notice"),
            .init(id: "last", role: .assistant, text: "Checked"),
            .init(id: "blank", role: .assistant, text: "  ")
        ])
        #expect(page.previewMessages.map(\.id) == ["first", "file", "last"])
    }

    @Test func listRenameRejectsStaleTitlesAndWaitsForServerReadback() async {
        var source = scope
        source.management = service
        let home = SessionListStore(scope: source)
        await home.loadProjects()
        await home.reload()
        let stale = SessionSummary(id: "s", title: "Old", lastActivity: .now,
                                   hasActiveTurn: false, providerKind: "kernel", projectID: "p")
        await home.change(stale, .rename("Stale"))
        #expect(await service.titleWrites.isEmpty)
        #expect(home.managementFailure != nil)
        await service.setWriteFailure(true)
        await home.change(service.row, .rename("Rejected"))
        #expect(home.results.first?.title == "Plan")
        #expect(home.managementFailure != nil)
        await service.setWriteFailure(false)
        await home.change(service.row, .rename("Review"))
        #expect(await service.titleWrites == ["Review"])
        #expect(home.managementFailure == nil)
        #expect(home.results.first?.title == "Plan")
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

    @Test func recentPageSuppliesConfirmedPinsWhenIndexFails() async {
        var source = scope
        source.management = service
        let home = SessionListStore(scope: source)
        await service.setIndexFailure(true)
        await service.setPagePin(true)
        await home.reload()
        #expect(home.pinFailure != nil && home.pinnedIDs == ["s"])
        #expect(home.results.map(\.title) == ["Renamed"])
        await service.setPagePin(false, secondPage: true)
        await home.reload()
        #expect(home.pinnedIDs == ["s"] && home.nextCursor == "2")
        await home.reload(more: true)
        #expect(home.pinnedIDs.isEmpty && home.results.count == 2)
        #expect(home.results.first { $0.id == "s" }?.title == "Updated")
        await service.setPagePin(true)
        await service.setIndexFailure(false)
        await home.reload()
        #expect(home.pinFailure == nil && home.pinnedIDs.isEmpty)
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

    @Test func recoveryAndRemovalStayBoundToCurrentRevisionAndOperation() async throws {
        let chat = ConversationStore(scope: scope, session: service.row, project: service.project)
        let model = chat.worktree
        let expected = SessionWorktree.Recovery(path: "/old", revision: 4)
        await service.setWorktree(.init(checkout: "/old", unavailable: true, recovery: expected,
            entries: [("/old", "s"), ("/other", "other"), ("/free", nil)]))
        await model.refresh(scope: chat.scope, sessionID: "s")
        #expect(model.unavailablePath == "/old")
        #expect(try await model.candidates(scope: chat.scope, sessionID: "s") == ["/old", "/free"])
        let fresh = SessionWorktreeAction.repair(checkout: "/free", freshContext: expected)
        await model.change(fresh, store: chat)
        #expect(await service.actions == [.status, .list])
        await service.setRepairError(.network)
        await model.change(.repair(checkout: "/free", freshContext: nil), store: chat)
        #expect(model.freshRequest == nil && model.failure != nil)
        await service.setRepairError(.server(code: "conflict"))
        await model.change(.repair(checkout: "/free", freshContext: nil), store: chat)
        #expect(model.freshRequest?.expected == expected)
        await model.change(fresh, store: chat)
        #expect(await service.actions.last == fresh)
        #expect(model.unavailablePath == nil && model.freshRequest == nil)

        await service.setWorktree(.init(removal: .init(id: "op", state: .pending, checkout: "/old", branch: "feature",
                                                        head: "head", mergedInto: "main", mergeCommit: "merged")))
        await model.refresh(scope: chat.scope, sessionID: "s")
        await model.change(.respond(operationID: "stale", remove: true), store: chat)
        #expect(await service.actions.last == .status)
        await model.change(.respond(operationID: "op", remove: false), store: chat)
        #expect(await service.actions.last == .respond(operationID: "op", remove: false))
        #expect(model.status.removal == nil)
    }

    @Test func rejectedProjectDraftCannotCrossDestinationsOrLogout() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let source = scope
        let project = service.project
        let chat = ConversationStore(scope: source, session: nil, project: project)
        await chat.loadCatalog()
        await chat.loadProjectCheckout()
        let checkout = try #require(chat.checkout)
        let selection = GitSelection(context: checkout, placement: nil)
        #expect(selection.choose(checkout.branches[0]) == nil)
        #expect(selection.choose(checkout.branches[1]) == .checkoutBranch(name: "topic"))
        #expect(selection.choose(checkout.branches[2]) == nil)
        let worktree = GitSelection(context: checkout, placement: selection.toggle())
        let remote = worktree.choose(checkout.branches[2])
        #expect(remote == .createWorktree(baseRef: "refs/remotes/origin/main"))
        #expect(GitSelection(context: checkout, placement: remote).toggle() == nil)
        chat.selectPlacement(remote)
        chat.setText("Plan")
        await chat.send()
        let request = try #require(await service.submissions.first)
        #expect(request.projectID == project.id)
        #expect(request.gitPlacement == remote)
        #expect(try source.drafts.load(nil).text.isEmpty)
        #expect(try source.drafts.scoped(projectID: "other").load(nil).text.isEmpty)
        let restored = ConversationStore(scope: source, session: nil, project: project)
        #expect(restored.draft.pending == request)
        #expect(restored.draft.gitPlacement == remote)
        let existing = ConversationStore(scope: source, session: service.row)
        #expect(existing.draft.text.isEmpty)
        await existing.observe()
        existing.setText("Resume")
        await existing.send()
        let next = try #require(await service.submissions.last)
        #expect(next.gitPlacement == nil)
        #expect(next.providerKind == nil && next.sessionID == "s" && next.projectID == project.id)
        try SessionDraftStore.removeAll(userID: "u", root: root)
        #expect(!source.drafts.scoped(projectID: "another").isCurrent)
        #expect(try scope.drafts.scoped(projectID: project.id).load(nil).text.isEmpty)
    }
}
