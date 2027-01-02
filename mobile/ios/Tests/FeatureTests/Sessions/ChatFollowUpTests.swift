import Foundation
import SessionStorage
import TalosModels
import Testing
@testable import SessionsFeature

private actor RunningChat: SessionServing, SessionPreferencesServing, SideChatServing, SteeringServing, FollowUpServing, SessionHistoryServing, UserQueueControlling {
    var route: FollowUpRoute = .steer
    var attempts = [FollowUpRoute]()
    var fail = false
    let state: SessionSnapshot
    let events: AsyncThrowingStream<SessionSnapshot, Error>?
    private var optionsGate: AsyncStream<Void>?

    private(set) var withdrawals: [(String, String)] = []

    func withdrawInput(sessionID: String, turnID: String, messageID: String,
                       requestID: String) async throws -> WithdrawalOutcome {
        #expect(sessionID == "chat" && turnID == "active")
        withdrawals.append((messageID, requestID))
        if withdrawals.count == 1 { throw ServiceError.network }
        return messageID == "first" ? .withdrawn : .alreadyDelivered
    }

    init(waiting: Bool, active: Bool = true, pending: [SessionMessage] = [],
         events: AsyncThrowingStream<SessionSnapshot, Error>? = nil, optionsGate: AsyncStream<Void>? = nil) {
        self.events = events
        self.optionsGate = optionsGate
        state = SessionSnapshot(messages: [.init(id: "a", role: .user, text: "a", turnID: "a")] + pending,
                                activeTurnID: active ? "active" : nil, waitingForInput: waiting, lastEventID: "latest",
                                completedTurnIDs: ["a"], historyGeneration: 2, olderCursor: "previous",
                                acceptsSteering: true)
    }

    var sides: [SideChat] = []
    var sideRequests = [TurnSubmission]()
    var childState: SessionSnapshot?
    var stops = [String]()

    func updateSides(_ rows: [SideChat], snapshot: SessionSnapshot) {
        sides = rows
        childState = snapshot
    }

    func sessionPreferences(sessionID: String, provider: String, refresh: Bool) async throws -> SessionPreferences {
        if fail { fail = false; throw ServiceError.network }
        return SessionPreferences(userID: "actor", nodeID: "mac", sessionID: sessionID, title: "Chat",
                                  provider: provider, models: [], selected: SessionModel(provider: "p", modelID: "m", name: "M"),
                                  effort: nil, permissionModes: [.askForApproval, .fullAccess], defaultMode: .fullAccess,
                                  overrideMode: nil)
    }

    func updateSessionPreferences(_ change: SessionPreferenceChange, expected: SessionPreferences,
                                  confirmedAccess: Bool) async throws -> SessionPreferences {
        throw ServiceError.invalidRequest
    }

    func sideChats(rootID: String) async throws -> [SideChat] {
        if fail { throw ServiceError.network }
        return sides
    }

    func followUpSide(rootID: String, submission: TurnSubmission, route: FollowUpRoute) async throws -> FollowUpReceipt {
        #expect(rootID == "chat" && submission.sessionID == "child")
        #expect(submission.followUpTurnID == "side-turn")
        #expect(submission.model == nil && submission.permissionMode == nil)
        #expect(submission.text == "next")
        return .queued([])
    }

    func askSide(rootID: String, sideID: String?, submission: TurnSubmission) async throws -> SideAdmission {
        #expect(rootID == "chat")
        #expect(submission.sessionID == (sideID ?? rootID))
        sideRequests.append(submission)
        if fail { fail = false; throw ServiceError.network }
        return SideAdmission(sessionID: "child", turnID: "side-turn")
    }

    func loseReceipt() { fail = true }
    func changePolicy() { route = .queue }
    func snapshot(sessionID: String) async throws -> SessionSnapshot {
        if sessionID == "child", let childState { return childState }
        return state
    }

    nonisolated func updates(sessionID: String, after: String?) -> AsyncThrowingStream<SessionSnapshot, Error> {
        events ?? AsyncThrowingStream { _ in }
    }

    func olderHistory(sessionID: String, cursor: String) async throws -> SessionSnapshot {
        #expect(cursor == "previous")
        return .init(messages: [.init(id: "x", role: .user, text: "x", turnID: "x")],
                     lastEventID: "old", completedTurnIDs: ["x"], historyGeneration: 2)
    }

    func followUpRoute(provider: String) async throws -> FollowUpRoute { route }
    private var queue = [QueuedInput]()
    private(set) var removed = [String]()
    func replaceQueue(_ inputs: [QueuedInput]) { queue = inputs }
    func queuedInputs(sessionID: String) async throws -> [QueuedInput] { queue }
    func followUpOptions(provider: String) async throws -> (route: FollowUpRoute, canSteer: Bool) {
        if let optionsGate {
            self.optionsGate = nil
            for await _ in optionsGate { break }
        }
        return (route, provider == "kernel")
    }

    func userQueuedInputs(sessionID: String) async throws -> [UserQueueItem] {
        queue.map { UserQueueItem(input: $0, canSteer: $0.id != "skill") }
    }

    func changeQueuedInput(sessionID: String, input: QueuedInput, action: UserQueueAction) async throws {
        #expect(sessionID == "chat")
        guard !fail, let index = queue.firstIndex(of: input) else { throw ServiceError.network }
        switch action {
        case .edit(let text): queue[index] = .init(id: input.id, text: text)
        case .swap(let other):
            let target = try #require(queue.firstIndex(of: other))
            queue.swapAt(index, target)
        case .steer, .start: queue.remove(at: index)
        }
    }

    func deleteQueuedInput(sessionID: String, messageID: String) async throws -> [QueuedInput] {
        #expect(sessionID == "chat")
        removed.append(messageID)
        if fail { throw ServiceError.network }
        queue.removeAll { $0.id == messageID }
        return queue
    }
    func followUp(_ request: TurnSubmission, route: FollowUpRoute) async throws -> FollowUpReceipt {
        #expect(request.followUpTurnID == "active")
        #expect(request.sessionID == "chat")
        attempts.append(route)
        if fail { throw ServiceError.network }
        guard route == .queue else { return .steered(messageID: "sent") }
        queue.append(.init(id: request.requestID, text: request.text))
        return .queued(queue + [.init(id: "loop", text: "scheduled")])
    }

    func models(provider: String) async throws -> [SessionModel] { [] }
    func providers() async throws -> [AgentProvider] { [] }
    func list(cursor: String?) async throws -> SessionPage { .init(sessions: []) }
    func interrupt(sessionID: String, turnID: String) async throws { stops.append(sessionID + "/" + turnID) }
    func start(_ submission: TurnSubmission) async throws -> TurnAdmission {
        Issue.record("Follow-ups must never use turn/start")
        throw ServiceError.invalidRequest
    }
}

@MainActor
struct ChatFollowUpTests {
    private let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
    private let session = SessionSummary(id: "chat", title: "Chat", lastActivity: .now,
                                         hasActiveTurn: true, providerKind: "kernel", sessionKind: "standard")

    private func scope(_ service: RunningChat) -> SessionScope {
        SessionScope(service: service, drafts: SessionDraftStore(userID: "u", computerID: "c", root: root),
                     computerName: "Mac", onUnauthorized: {}, onUnavailable: {})
    }

    private func waitForUpdate(_ condition: () -> Bool) async throws {
        for _ in 0..<100 where !condition() { try await Task.sleep(for: .milliseconds(5)) }
        try #require(condition())
    }

    private func open(_ service: RunningChat) async throws -> ConversationStore {
        let chat = ConversationStore(scope: scope(service), session: session)
        let observation = Task { await chat.observe() }
        defer { observation.cancel() }
        try await waitForUpdate { chat.snapshot != nil }
        await chat.refreshFollowUps()
        return chat
    }

    @Test(arguments: [true, false])
    func sideCommandPrecedesQueueAndSteer(waiting: Bool) async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = RunningChat(waiting: waiting)
        let chat = try await open(service)
        let owner = try #require(chat.sideRoot)
        let attachment = SessionAttachment(id: "file", userID: "u", computerID: "c", projectID: nil,
                                           filename: "A.txt", mimeType: "text/plain", sizeBytes: 1)
        chat.attach(attachment)
        chat.setText("/SiDe  compare")
        await chat.send()
        #expect(!chat.canSend && chat.draft.text == "/SiDe  compare")
        await chat.sides.refresh(owner, parent: chat, service: service)
        await chat.send()
        let target = try #require(chat.sides.destination)
        let side = target.store
        #expect(target.submit && side.draft.text == "compare" && side.draft.attachments.isEmpty)
        #expect(chat.draft.text.isEmpty && chat.draft.attachments == [attachment])
        #expect(side.sideRoot == nil && !side.canStart(.goal))
        await service.loseReceipt()
        await target.submitInitialQuestion()
        await target.submitInitialQuestion()
        #expect(side.draft.text == "compare")
        await side.send()
        let requests = await service.sideRequests
        #expect(requests.count == 2 && requests.first == requests.last)
        #expect(requests.first?.text == "compare" && side.sessionID == "child")
        #expect(await service.attempts.isEmpty)
        await service.updateSides([], snapshot: .init(messages: [.init(id: "m", role: .user, text: "compare", turnID: "side-turn")],
                                                      activeTurnID: "side-turn"))
        let observer = Task { await side.observe() }
        defer { observer.cancel() }
        try await waitForUpdate { side.snapshot?.activeTurnID != nil }
        await side.refreshFollowUps()
        await service.loseReceipt()
        await side.loadSidePreferences(service)
        #expect(side.catalogFailure != nil)
        await side.loadSidePreferences(service)
        #expect(side.catalogFailure == nil)
        side.selectPermission(.askForApproval)
        #expect(side.draft.permissionMode == .askForApproval)
        side.setText("next")
        await side.send()
        #expect(side.draft.text.isEmpty && side.draft.permissionMode == .askForApproval)
        #expect(await service.attempts.isEmpty)
        await side.stop()
        #expect(await service.stops == ["child/side-turn"])
        #expect(chat.snapshot?.activeTurnID == "active")
    }

    @Test func sideDraftRequiresStandardKernelHistoryAndStaysInItsScope() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = RunningChat(waiting: false, active: false)
        for (kind, provider) in [("work", "kernel"), ("primary", "kernel"), ("standard", "codex")] {
            let row = SessionSummary(id: "chat", title: "", lastActivity: .now, hasActiveTurn: false,
                                     providerKind: provider, sessionKind: kind)
            let store = ConversationStore(scope: scope(service), session: row)
            await store.observe()
            #expect(store.sideRoot == nil)
        }
        let home = ConversationStore(scope: scope(service), session: nil)
        home.setText("Home")
        home.flush()
        #expect(home.sideRoot == nil)
        let chat = try await open(service)
        let owner = try #require(chat.sideRoot)
        await chat.sides.refresh(owner, parent: chat, service: service)
        chat.setText("/side")
        await chat.send()
        let draft = try #require(chat.sides.destination?.store)
        #expect(draft.sessionID == nil && draft.draft.text.isEmpty && chat.draft.text.isEmpty)
        draft.setText("Private")
        draft.flush()
        draft.sideReadingPosition = "first"
        chat.sides.destination = nil
        chat.openSide()
        #expect(chat.sides.destination?.store.sideReadingPosition == "first")
        chat.sides.destination?.store.sideReadingPosition = "second"
        chat.sides.returnToMain()
        chat.openSide()
        #expect(chat.sides.destination?.store.sideReadingPosition == "second")
        #expect(chat.sides.destination?.store.draft.text == "Private")
        #expect(try chat.scope.drafts.load(nil).text == "Home")
        #expect(try chat.scope.drafts.sideDrafts(rootID: owner.id, generation: 3).load(nil).text == "")
        #expect(try chat.scope.drafts.sideDrafts(rootID: "other", generation: 2).load(nil).text == "")
        try chat.clearDeletedSessionDraft(owner.id)
        #expect(try chat.scope.drafts.sideDrafts(rootID: owner.id, generation: 2).load(nil).text == "")
        #expect(await service.sideRequests.isEmpty)
    }

    @Test func onlyNewFinalRepliesAreUnreadAndAppendWithoutSending() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = RunningChat(waiting: false, active: false)
        let chat = try await open(service)
        let owner = try #require(chat.sideRoot)
        func row(_ time: Int64) -> SideChat {
            SideChat(id: "child", title: "Side", status: .completed, statusAt: time,
                     model: SessionModel(provider: "p", modelID: "m", name: "M"), effort: nil, permission: .askForApproval)
        }
        for time: Int64 in [1, 2, 3] {
            let reply = SessionMessage(id: "r", role: .assistant, text: "/goal data", turnID: String(time),
                                       isFinalAnswer: true, completedAt: Date(timeIntervalSince1970: time == 2 ? 1 : Double(time)))
            let current = row(time == 2 ? 3 : time)
            await service.updateSides([current, current], snapshot: .init(messages: [reply], completedTurnIDs: [String(time)]))
            await chat.sides.refresh(owner, parent: chat, service: service)
            #expect(chat.sides.rows.count == 1)
            #expect(chat.sides.unread.contains("child") == (time == 3))
        }
        chat.setText("Draft")
        chat.openSide(row(3))
        let side = try #require(chat.sides.destination?.store)
        await side.observe()
        #expect(chat.sides.unread.isEmpty)
        side.appendToMain()
        #expect(chat.draft.text == "Draft\n\n> /goal data")
        #expect(await service.sideRequests.isEmpty)
        await service.loseReceipt()
        await chat.sides.refresh(owner, parent: chat, service: service)
        #expect(!chat.canOpenSide)
    }

    @Test(arguments: [true, false])
    func pendingInputAlwaysQueues(waiting: Bool) async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = RunningChat(waiting: waiting)
        let chat = try await open(service)
        chat.setText("next")
        #expect(chat.canSend)
        await chat.send()
        #expect(await service.attempts == [waiting ? .queue : .steer])
        #expect(chat.draft.text.isEmpty)
        #expect(chat.queue.map(\.text) == (waiting ? ["next"] : []))
        // Admission alone cannot establish whether the input is still pending.
        #expect(chat.snapshot?.activeSteerIDs.isEmpty == true)
    }

    @Test func withdrawalRetryKeepsDraftAndTargetsOnlyTheSelectedPendingInput() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let pending = ["first", "second"].map { id in
            SessionMessage(id: id, role: .user, text: "Next", turnID: "active", steering: .pending(messageID: id))
        }
        let service = RunningChat(waiting: true, pending: pending)
        let chat = try await open(service)
        chat.setText("New draft")
        await chat.steering.withdraw(pending[0], in: chat)
        #expect(chat.snapshot?.activeSteerIDs == ["first", "second"])
        #expect(chat.steering.withdrawing.isEmpty)
        await chat.steering.withdraw(pending[0], in: chat)
        #expect(chat.steering.feedback == "消息已撤回")
        await chat.steering.withdraw(pending[1], in: chat)
        #expect(chat.steering.feedback == "消息已送达，无法撤回")
        let requests = await service.withdrawals
        #expect(requests.map { $0.0 } == ["first", "first", "second"])
        #expect(requests[0].1 == requests[1].1)
        #expect(requests[1].1 != requests[2].1)
        #expect(chat.draft.text == "New draft")
    }

    @Test func multipleSteersSurviveReopeningOnlyWhileTheirTurnIsActive() {
        let messages: [SessionMessage] = [
            .init(id: "old", role: .user, text: "Earlier", turnID: "previous"),
            .init(id: "prompt", role: .user, text: "Start", turnID: "active"),
            .init(id: "first", role: .user, text: "Next", turnID: "active", steering: .pending(messageID: "first")),
            .init(id: "reply", role: .assistant, text: "Working", turnID: "active"),
            .init(id: "second", role: .user, text: "Next", turnID: "active", steering: .pending(messageID: "second")),
            .init(id: "report", role: .user, text: "Progress", turnID: "active")
        ]
        let live = SessionSnapshot(messages: messages, activeTurnID: "active")
        #expect(live.activeSteerIDs == ["first", "second"])
        #expect(SessionSnapshot(messages: messages).activeSteerIDs.isEmpty)
        #expect(SessionSnapshot(messages: messages, activeTurnID: "another").activeSteerIDs.isEmpty)
    }

    @Test(arguments: ["ordinary", "project", "primary"])
    func repeatedFollowUpsReflectServerOrderAndDrainAfterReconnect(kind: String) async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = RunningChat(waiting: false)
        await service.changePolicy()
        let project = kind == "project" ? SessionProject(id: "project", name: "Test") : nil
        let summary = SessionSummary(id: "chat", title: "Chat", lastActivity: .now,
                                     hasActiveTurn: true, providerKind: "kernel", projectID: project?.id)
        let chat = ConversationStore(scope: scope(service), session: summary, project: project,
                                     primaryAgentID: kind == "primary" ? "agent" : nil)

        func reconnect() async throws {
            let oldKey = chat.queueKey
            let observation = Task { await chat.observe() }
            defer { observation.cancel() }
            try await waitForUpdate { chat.queueKey != nil && chat.queueKey != oldKey }
            await chat.observeQueue()
        }

        try await reconnect()
        let messages = ["one", "two", "two", "four"]
        for text in messages {
            chat.setText(text)
            try #require(chat.canSend)
            await chat.send()
            try await reconnect()
        }
        #expect(chat.queue.map(\.text) == messages)
        #expect(Set(chat.queue.map(\.id)).count == 4)
        chat.setText("draft")
        await service.replaceQueue([])
        try await reconnect()
        #expect(chat.queue.isEmpty)
        #expect(chat.draft.text == "draft")
    }

    @Test func readOnlyChildNeverLoadsParentQueue() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = RunningChat(waiting: true)
        await service.replaceQueue([QueuedInput(id: "parent", text: "next")])
        let child = SessionChild(id: "child", path: "child", status: .running, statusAt: .now)
        let chat = ConversationStore(scope: scope(service), session: session, child: child)
        let observation = Task { await chat.observe() }
        defer { observation.cancel() }
        try await waitForUpdate { chat.snapshot != nil }
        await chat.refreshFollowUps()
        #expect(chat.queueKey == nil)
        #expect(chat.queue.isEmpty && !chat.canRecall && !chat.canSend)
    }

    @Test func steeringRequiresFreshOptionsAfterSameTurnStopsAcceptingInput() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let events = AsyncThrowingStream<SessionSnapshot, Error>.makeStream()
        let gate = AsyncStream<Void>.makeStream()
        let service = RunningChat(waiting: false, events: events.stream, optionsGate: gate.stream)
        let input = QueuedInput(id: "first", text: "next")
        await service.replaceQueue([input])
        let chat = ConversationStore(scope: scope(service), session: session)
        let observer = Task { await chat.observe() }
        defer { observer.cancel(); events.continuation.finish(); gate.continuation.finish() }
        try await waitForUpdate { chat.snapshot?.acceptsSteering == true }

        let refresh = Task { await chat.refreshFollowUps() }
        // The store publishes the queue before awaiting the provider's steering options.
        try await waitForUpdate { chat.queue == [input] }
        events.continuation.yield(.init(messages: service.state.messages, activeTurnID: "active"))
        try await waitForUpdate { chat.snapshot?.acceptsSteering == false }
        gate.continuation.finish()
        await refresh.value
        #expect(chat.followUpPolicy == .steer)

        events.continuation.yield(service.state)
        try await waitForUpdate { chat.snapshot?.acceptsSteering == true }
        #expect(chat.steerTurn(for: input) == nil)
        await chat.refreshFollowUps()
        #expect(chat.steerTurn(for: input) == "active")
    }

    @Test func queueActionsRespectTurnStateAndPreserveUnsentDraft() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = RunningChat(waiting: false)
        let first = QueuedInput(id: "first", text: "before")
        let second = QueuedInput(id: "second", text: "second")
        let skill = QueuedInput(id: "skill", text: "skill")
        await service.replaceQueue([first, second, skill])
        let chat = try await open(service)
        chat.setText("draft")
        #expect(await chat.changeQueue(first, action: .start) == false)
        #expect(await chat.changeQueue(first, action: .swap(skill)) == false)
        #expect(await chat.changeQueue(first, action: .swap(second)))
        #expect(chat.queue == [second, first, skill])
        #expect(await chat.changeQueue(first, action: .edit("after")))
        #expect(chat.queue.map(\.text) == ["second", "after", "skill"])
        #expect(await chat.changeQueue(skill, action: .steer(turnID: "active")) == false)
        #expect(await chat.changeQueue(second, action: .steer(turnID: "stale")) == false)
        #expect(await chat.changeQueue(second, action: .steer(turnID: "active")))
        #expect(chat.queue.map(\.text) == ["after", "skill"])
        await service.loseReceipt()
        #expect(await chat.changeQueue(skill, action: .edit("rejected")) == false)
        #expect(chat.actionFailure != nil && !chat.changingQueue)
        #expect(chat.queue.last == skill && chat.draft.text == "draft")
    }

    @Test func idleQueueStartsOnlyTheSelectedMessage() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = RunningChat(waiting: false, active: false)
        let first = QueuedInput(id: "a", text: "a")
        let second = QueuedInput(id: "b", text: "b")
        await service.replaceQueue([first, second])
        let chat = try await open(service)
        #expect(await chat.changeQueue(second, action: .start))
        #expect(chat.queue == [first] && chat.syncing)
    }

    @Test func recallRemovesOnlyTheConfirmedMessageAndPreservesDraft() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = RunningChat(waiting: true)
        let first = QueuedInput(id: "first", text: "same")
        let second = QueuedInput(id: "second", text: "same")
        await service.replaceQueue([first, second])
        let chat = try await open(service)
        chat.setText("unsent")
        await chat.recall(second)
        await chat.recall(second)
        #expect(chat.queue == [first])
        #expect(chat.draft.text == "unsent")
        #expect(await service.removed == ["second"])
        #expect(chat.snapshot?.waitingForInput == true)
    }

    @Test func signedOutOwnerCannotRecallQueuedMessages() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = RunningChat(waiting: true)
        let message = QueuedInput(id: "file", text: "")
        await service.replaceQueue([message])
        let chat = try await open(service)
        try SessionDraftStore.removeAll(userID: "u", root: root)
        await chat.recall(message)
        #expect(!chat.canRecall)
        #expect(await service.removed.isEmpty)
    }

    @Test func editedQueueAndRejectedRemovalAreReconciledWithoutRetry() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = RunningChat(waiting: true)
        let first = QueuedInput(id: "q", text: "before")
        let updated = QueuedInput(id: "q", text: "after")
        await service.replaceQueue([first])
        let chat = try await open(service)
        await service.replaceQueue([updated])
        await chat.recall(first)
        #expect(chat.queue == [updated] && chat.actionFailure != nil)
        #expect(await service.removed.isEmpty)
        await service.loseReceipt()
        await chat.recall(updated)
        #expect(chat.queue == [updated] && chat.actionFailure != nil && !chat.recalling)
        #expect(await service.removed == ["q"])
    }

    @Test func changedPolicyRequiresReviewAndUncertainQueueNeverReplays() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = RunningChat(waiting: false)
        let chat = try await open(service)
        await service.changePolicy()
        chat.setText("follow-up")
        await chat.send()
        #expect(await service.attempts.isEmpty)
        #expect(chat.followUpRoute == .queue)
        await service.loseReceipt()
        await chat.send()
        let reopened = try await open(service)
        #expect(reopened.draft.text == "follow-up")
        #expect(!reopened.canSend)
        await reopened.send()
        #expect(await service.attempts == [.queue])
        reopened.setText("edited")
        #expect(reopened.canSend)
    }

    @Test func paginationPreservesLiveCursorAndDiscardsResetHistory() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = RunningChat(waiting: false)
        let chat = try await open(service)
        await chat.loadOlder()
        let result = try #require(chat.snapshot)
        #expect(result.lastEventID == "latest")
        #expect(result.messages.map(\.id) == ["x", "a"])
        #expect(result.olderCursor == nil)
        let fresh = service.state
        #expect(fresh.preservingHistory(from: result) == result)
        let rechecked = try await fresh.refreshHandoff(turn: "x", sessionID: "session", service: service)
        #expect(rechecked == result)
        let reset = SessionSnapshot(messages: [], completedTurnIDs: ["a"], historyGeneration: 3, olderCursor: "old")
        #expect(reset.preservingHistory(from: result) == reset)
    }

    @Test func slidingHistoryKeepsReadingAnchorAndReplacesLiveTail() throws {
        func page(_ turns: [String], active: String? = nil) -> SessionSnapshot {
            .init(messages: turns.map { .init(id: $0, role: .assistant, text: $0, turnID: $0) },
                  activeTurnID: active, completedTurnIDs: turns, historyGeneration: 3, olderCursor: "older")
        }
        let loaded = page(["a", "b", "c"], active: "d")
        let anchor = try #require(loaded.messages.first { $0.id == "b" })
        let refreshed = page(["c", "d"]).preservingHistory(from: loaded)
        #expect(refreshed.messages == page(["a", "b", "c", "d"]).messages)
        #expect(refreshed.messages.filter { $0.id == anchor.id } == [anchor])
        #expect(refreshed.activeTurnID == nil)
        let gap = page(["e", "f"])
        #expect(gap.preservingHistory(from: refreshed) == gap)
    }

    @Test func draftModeIsExclusiveAndRemovingItPreservesText() {
        defer { try? FileManager.default.removeItem(at: root) }
        let scope = scope(RunningChat(waiting: false))
        var chat = ConversationStore(scope: scope, session: nil)
        chat.setText("Check CI")
        for mode: AutomationMode? in [.goal, .loop, .goal, nil] {
            chat.selectMode(mode)
            chat.flush()
            chat = ConversationStore(scope: scope, session: nil)
            #expect(chat.draft.mode == mode)
            #expect(chat.draft.text == "Check CI")
        }
    }

    @Test func scopesRestoreIndependentDrafts() throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let chat = ConversationStore(scope: scope(RunningChat(waiting: false)), session: nil, initialMode: .loop)
        chat.setText("ordinary")
        let project = SessionProject(id: "p", name: "Test")
        let scoped = try #require(chat.switching(to: project))
        #expect(scoped.draft.mode == nil && scoped.draft.text.isEmpty)
        scoped.setText("project")
        let restored = try #require(scoped.switching(to: nil))
        #expect(restored.draft.text == "ordinary" && restored.draft.mode == .loop)
        #expect(restored.switching(to: project)?.draft.text == "project")
        #expect(restored.switching(to: .init(id: "bad", name: "Bad", available: false)) == nil)
    }
}
