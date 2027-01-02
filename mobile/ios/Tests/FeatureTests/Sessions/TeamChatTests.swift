import AgentsFeature
import Foundation
import SessionStorage
import TalosModels
import Testing
@testable import SessionsFeature

@MainActor
struct TeamChatTests {
    let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
    private let team = AgentTeam(id: "engineering", nodeID: "mac", name: "Engineering", isDefault: true)

    @Test func internalDecisionFailuresUsePlainReplyFeedback() {
        for reason in [TurnFailureReason.missingDecision, .invalidDecision, .decisionTooLong] {
            #expect(TeamTurnStatus.failed(reason).explanation == TeamTurnStatus.noReply.explanation)
        }
    }

    private func member(_ id: String, teamID: String = "engineering", nodeID: String = "mac",
                        userID: String = "actor") -> AgentMember {
        AgentMember(id: id, nodeID: nodeID, userID: userID, name: id.uppercased(), teamID: teamID,
                    isLeader: id == "lead", providerKind: "codex", enabled: true, available: true, system: false,
                    conversationSessionID: "primary-\(id)")
    }

    func context(_ service: TeamListFixture, members: [AgentMember] = []) -> TeamChatContext {
        let drafts = SessionDraftStore(userID: "actor", computerID: "mac", root: root)
        let scope = SessionScope(service: service, drafts: drafts, computerName: "Mac", onUnauthorized: {}, onUnavailable: {})
        return TeamChatContext(scope: scope, team: team, members: members, member: member("lead"))
    }

    @Test func activityUsesOnlyLiveToolsAndCurrentPrimaryHandoffs() {
        let tool = ExecutionStep(id: "tool", tool: "run", state: .queued)
        let running = TurnExecution(turnID: "t", state: .running, steps: [tool])
        let active = SessionSnapshot(messages: [], activeTurnID: "t", executions: [running])
        #expect(TeamActivity.live(active) == .working)
        let cancelled = SessionSnapshot(messages: [], activeTurnID: "a", cancellationRequested: true)
        #expect(TeamActivity.live(cancelled) == .paused)
        #expect(TeamActivity.live(active, reconnecting: true) == .retrying)
        #expect(TeamActivity.live(active, stopping: true, reconnecting: true) == .paused)
        #expect(TeamActivity.live(.init(messages: [], activeTurnID: "next", executions: [running])) == .thinking)
        #expect(TeamActivity.live(.init(messages: [], waitingForInput: true), stopping: true) == .waiting)
        #expect(TeamActivity.live(nil, sending: true) == .thinking)
        #expect(TeamActivity.waiting.resolved(for: member("lead"), ready: true, team: .working) == .waiting)
        #expect(TeamActivity.working.resolved(for: member("lead"), ready: true, team: .completed) == .working)
        #expect(TeamActivity.working.resolved(for: member("lead"), ready: false, team: .waiting) == .offline)
        func receipt(_ id: String, _ kind: String) -> AgentReceipt {
            .init(id: id + kind, turnID: kind, requestID: id, kind: kind, agentIDs: [])
        }
        let work = [receipt("a", "handoff"), receipt("b", "reply"), receipt("a", "activity")]
        #expect(TeamActivity.openRequests(work) == ["a"])
        #expect(TeamActivity.openRequests(work + [receipt("a", "reply")]).isEmpty)
        #expect(TeamActivity.openRequests([receipt("", "handoff")]).isEmpty)
        #expect(TeamActivity.completed.primary(outstanding: true, branches: []) == .collaborating)
    }

    @Test func memberCelebrationRequiresAnObservedCompletedBranchAndNoRemainingWork() {
        let now = Date()
        let queued = AgentDelegation(id: "q", requestID: "a", agentID: "peer", queued: true)
        let work = AgentDelegation(id: "w", requestID: "a", agentID: "peer", queued: false)
        let waiting = AgentDelegation(id: "i", requestID: "a", agentID: "peer", queued: false, waitingSessionIDs: ["s"])
        var progress = TeamProgress()
        func receive(_ items: [AgentDelegation], _ completed: [String] = []) {
            progress.apply(.init(items: items, completedIDs: completed), primary: "lead", now: now)
        }
        receive([], ["w"])
        #expect(progress.members.isEmpty)
        receive([waiting, work, queued])
        #expect(progress.members["peer"] == .waiting)
        #expect(TeamActivity.thinking.primary(outstanding: false, branches: progress.items) == .thinking)
        #expect(TeamActivity.idle.primary(outstanding: false, branches: progress.items) == .waiting)
        receive([queued, work], ["i"])
        #expect(progress.members["peer"] == .working)
        receive([queued], ["w"])
        #expect(progress.members["peer"] == .queued)
        receive([])
        #expect(progress.members.isEmpty)
        receive([work])
        receive([], ["w"])
        #expect(progress.members["peer"] == .completed)
        receive([queued])
        #expect(progress.members["peer"] == .queued)
        receive([], ["q"])
        progress.expire(at: now.addingTimeInterval(3))
        #expect(progress.members.isEmpty && progress.nextExpiration == nil)
    }

    @Test func freshOutcomesExpireWithoutReplayingLoadedOrStaleHistory() {
        let now = Date()
        let active = SessionSnapshot(messages: [], activeTurnID: "t")
        let done = SessionSnapshot(messages: [], completedTurnIDs: ["t"],
                                   primaryCompletion: .init(turnID: "t", occurredAt: now, failed: false))
        let failed = SessionSnapshot(messages: [], completedTurnIDs: ["t"], turnFailures: ["t": .timeout],
                                     primaryCompletion: .init(turnID: "t", occurredAt: now, failed: true))
        var progress = TeamProgress()
        progress.transition(from: .init(active), to: .init(messages: [], completedTurnIDs: ["t"]), now: now)
        #expect(progress.result == .idle)
        progress.transition(from: .init(active), to: done, now: now.addingTimeInterval(-3))
        #expect(progress.result == .completed)
        progress.transition(from: nil, to: done, now: now)
        #expect(progress.result == .idle)
        progress.transition(from: .init(active), to: done, now: now.addingTimeInterval(11))
        #expect(progress.result == .idle)
        progress.transition(from: .init(active), to: done, now: now)
        #expect(progress.result == .completed)
        progress.expire(at: now.addingTimeInterval(3))
        progress.transition(from: .init(done), to: done, now: now)
        #expect(progress.result == .idle)
        progress.transition(from: .init(active), to: failed, now: now)
        #expect(progress.result == .failed)
        progress.expire(at: now.addingTimeInterval(6))
        #expect(progress.result == .idle)
    }

    @Test func handoffUnlocksOnlyItsOwnForegroundAndPreservesThePublicTextOnStop() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let ack = AgentReceipt(id: "e", turnID: "t", requestID: "r", kind: "handoff", agentIDs: [], text: "Checking")
        let current = SessionSnapshot(messages: [], activeTurnID: "t", agentReceipts: [ack]).primaryUpdate(previous: nil)
        #expect(current.activeTurnID == nil && current.completedTurnIDs == ["t"])
        let stop = AgentReceipt(id: "e", turnID: "t", requestID: "r", kind: "stopped", agentIDs: [])
        let closed = SessionSnapshot(messages: [], activeTurnID: "new", completedTurnIDs: ["t"], agentReceipts: [stop])
            .primaryUpdate(previous: current)
        #expect(closed.activeTurnID == "new")
        #expect(closed.agentReceipts.first?.publicText == "Checking")
        #expect(TeamActivity.openRequests(closed.agentReceipts).isEmpty)

        // Activity replaces the suspended thread as observer. No new event
        // is required when the Computer rewrites a receipt in place.
        let service = TeamListFixture(snapshot: current)
        let chat = newChat(service)
        await chat.observe()
        #expect(chat.openRequests == ["r"])
        await service.setSnapshot(.init(messages: [], completedTurnIDs: ["t"], agentReceipts: [stop]))
        chat.refreshTeamHistory(requestID: "r")
        let activity = Task { await chat.observe(keepListening: true) }
        defer { activity.cancel() }
        try await waitForUpdate { chat.openRequests.isEmpty }
        #expect(chat.snapshot?.agentReceipts.first?.publicText == "Checking")
        #expect(TeamProgress().requests(including: chat.openRequests).isEmpty)
    }

    @Test func lateReturnPreservesAdmittedTurnDraftAndStopTarget() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let handoff = AgentReceipt(id: "h", turnID: "first", requestID: "r", kind: "handoff",
                                   agentIDs: ["lead"], text: "Checking", messageID: "ack")
        let events = AsyncThrowingStream<SessionSnapshot, Error>.makeStream()
        let service = TeamListFixture(snapshot: .init(messages: [], completedTurnIDs: ["first"],
                                                       agentReceipts: [handoff]), stream: events.stream)
        let chat = newChat(service)
        await chat.observe()
        chat.setText("New question")
        #expect(chat.outstanding && chat.canSend)
        #expect(chat.teamStopTurnID == nil)
        await chat.send()
        chat.setText("Next draft")
        await service.setSnapshot(.init(messages: [], activeTurnID: "old", completedTurnIDs: ["first"],
                                        agentReceipts: [handoff]))
        let task = Task { await chat.observe(keepListening: true) }
        defer { task.cancel(); events.continuation.finish() }
        try await waitForUpdate { !chat.syncing }
        #expect(chat.outgoingText == "New question")
        #expect(chat.teamStopTurnID == nil)
        let reply = AgentReceipt(id: "a", turnID: "return", requestID: "r", kind: "reply", agentIDs: [],
                                 fileIDs: ["doc", "doc"], text: "Result")
        events.continuation.yield(.init(messages: [], activeTurnID: "turn", completedTurnIDs: ["first"],
                                         agentReceipts: [handoff]))
        try await waitForUpdate { chat.teamStopTurnID == "turn" }
        // A background result might arrive before the active-turn read catches up.
        events.continuation.yield(.init(messages: [], completedTurnIDs: ["first", "return"],
                                         agentReceipts: [handoff, reply]))
        try await waitForUpdate { !chat.outstanding }
        #expect(chat.outgoingText == "New question")
        #expect(chat.replyProgress == .thinking)
        #expect(chat.teamStopTurnID == "turn")
        #expect(chat.draft.text == "Next draft")
        let snapshot = try #require(chat.snapshot)
        #expect(TeamChatItem.ordered(snapshot, member: "lead").map(\.id) == [
            "message:" + SessionMessage.projectedID(turnID: "first", messageID: "ack"),
            "message:" + SessionMessage.projectedID(turnID: "return", messageID: "receipt:a"),
            "file:doc"
        ])
    }

    @Test func reservedSessionReusesAdmissionAcrossReopen() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = TeamListFixture(members: [member("lead")],
                                      snapshot: .init(messages: [], completedTurnIDs: ["turn"]))
        let chat = context(service)
        let id = "primary-lead"
        let result = try await chat.verify(sessionID: id)
        #expect(result == nil)
        let row = SessionSummary(id: id, title: "Lead", lastActivity: .now, hasActiveTurn: false, providerKind: "codex")
        let first = ConversationStore(scope: chat.scope, session: row, primaryAgentID: "lead")
        first.prepareFirstContact()
        first.setText("Review")
        await service.setError(.network)
        await first.send()
        #expect(first.draft.pending != nil)
        #expect(first.replyProgress == nil)
        #expect(first.outgoingText == nil)
        #expect(try chat.scope.drafts.load(nil).text.isEmpty)
        #expect(try chat.scope.drafts.load("primary-peer").text.isEmpty)
        await service.setError(nil)
        let reopened = ConversationStore(scope: chat.scope, session: row, primaryAgentID: "lead")
        reopened.prepareFirstContact()
        await reopened.send()
        await reopened.observe()
        let requests = await service.sendRequests
        try #require(requests.count == 2)
        #expect(requests[0] == requests[1])
        #expect(requests[0].0 == "lead")
        #expect(requests[0].1 == "Review")
        #expect(!requests[0].2.isEmpty)
        #expect(await service.requests.isEmpty)
        #expect(reopened.submittedText == nil)
        #expect(try chat.scope.drafts.load(id).pending == nil)
    }

    func newChat(_ service: TeamListFixture) -> ConversationStore {
        let row = SessionSummary(id: "primary-lead", title: "Lead", lastActivity: .now,
                                 hasActiveTurn: false, providerKind: "codex")
        let chat = ConversationStore(scope: context(service).scope, session: row, primaryAgentID: "lead")
        chat.prepareFirstContact()
        return chat
    }

    func waitForUpdate(_ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(3)
        while !condition() {
            guard ContinuousClock.now < deadline else { throw ServiceError.network }
            try await Task.sleep(for: .milliseconds(5))
        }
    }

    @Test func ordinaryEchoSurvivesAdmissionUntilTheMatchingPromptArrives() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let events = AsyncThrowingStream<SessionSnapshot, Error>.makeStream()
        let service = TeamListFixture(snapshot: .init(messages: [], activeTurnID: "turn"), stream: events.stream)
        let chat = ConversationStore(scope: context(service).scope, session: nil)
        await chat.loadCatalog()
        chat.setText("Review")
        await chat.send()
        try #require(chat.sessionID != nil)
        let observing = Task { await chat.observe() }
        defer { observing.cancel(); events.continuation.finish() }
        try await waitForUpdate { chat.snapshot?.activeTurnID == "turn" }
        #expect(chat.outgoingText == "Review")
        #expect(chat.replyProgress == .waiting)
        let prompt = SessionMessage(id: "user", role: .user, text: "Review", turnID: "turn")
        events.continuation.yield(.init(messages: [prompt], activeTurnID: "turn"))
        try await waitForUpdate { chat.outgoingText == nil }
        #expect(chat.snapshot?.messages == [prompt])
        #expect(await service.requests.count == 1)
    }

    @Test func primaryTurnMayStartBeforeAdmissionAndBeforeThePublishedPrompt() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let events = AsyncThrowingStream<SessionSnapshot, Error>.makeStream()
        let gate = AsyncStream<Void>.makeStream()
        let service = TeamListFixture(stream: events.stream, admissionGate: gate.stream)
        let chat = newChat(service)
        let observing = Task { await chat.observe(keepListening: true) }
        defer { observing.cancel(); events.continuation.finish(); gate.continuation.finish() }
        try await waitForUpdate { chat.snapshot != nil && !chat.syncing }
        chat.setText("Review")
        let sending = Task { await chat.send() }
        try await waitForUpdate { chat.outgoingText == "Review" }
        let other = SessionMessage(id: "earlier", role: .user, text: "Earlier", turnID: "other")
        events.continuation.yield(.init(messages: [other], activeTurnID: "other"))
        try await waitForUpdate { chat.snapshot?.activeTurnID == "other" }
        #expect(chat.outgoingText == "Review")
        events.continuation.yield(.init(messages: [], activeTurnID: "turn"))
        try await waitForUpdate { chat.snapshot?.activeTurnID == "turn" }
        #expect(chat.outgoingText == "Review")
        let prompt = SessionMessage(id: "user", role: .user, text: "Review", turnID: "turn")
        events.continuation.yield(.init(messages: [prompt], activeTurnID: "turn"))
        try await waitForUpdate { chat.snapshot?.messages == [prompt] }
        #expect(chat.outgoingText == nil)
        gate.continuation.finish()
        await sending.value
        #expect(chat.outgoingText == nil)
        #expect(chat.replyProgress == .thinking)
    }

    @Test func teamEchoStaysUntilUserMessageAndProgressEndsOnFirstReply() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let events = AsyncThrowingStream<SessionSnapshot, Error>.makeStream()
        let service = TeamListFixture(snapshot: .init(messages: [], activeTurnID: "turn"), stream: events.stream)
        let chat = newChat(service)
        chat.setText("Review")
        await chat.send()
        #expect(chat.replyProgress == .thinking)
        let task = Task { await chat.observe(keepListening: true) }
        defer { task.cancel(); events.continuation.finish() }
        try await waitForUpdate { chat.snapshot?.activeTurnID == "turn" }
        #expect(chat.outgoingText == "Review")
        let prompt = SessionMessage(id: "u", role: .user, text: "Review", turnID: "turn")
        events.continuation.yield(.init(messages: [prompt], activeTurnID: "turn"))
        try await waitForUpdate { chat.outgoingText == nil }
        #expect(chat.replyProgress == .thinking)
        let reply = SessionMessage(id: "a", role: .assistant, text: "Checking", turnID: "turn")
        events.continuation.yield(.init(messages: [prompt, reply], activeTurnID: "turn"))
        try await waitForUpdate { chat.replyProgress == nil }
        #expect(chat.snapshot?.messages == [prompt, reply])
        events.continuation.yield(.init(messages: [prompt, reply], completedTurnIDs: ["turn"]))
        try await waitForUpdate { chat.snapshot?.activeTurnID == nil }
        events.continuation.yield(.init(messages: [prompt, reply], activeTurnID: "next", completedTurnIDs: ["turn"]))
        try await waitForUpdate { chat.snapshot?.activeTurnID == "next" }
        #expect(chat.replyProgress == .thinking)
        events.continuation.yield(.init(messages: [prompt, reply], activeTurnID: "next", waitingForInput: true))
        try await waitForUpdate { chat.snapshot?.waitingForInput == true }
        #expect(chat.replyProgress == nil)
        #expect(chat.teamStopTurnID == nil)
        #expect(await service.sendRequests.count == 1)
    }

    @Test func teamPromptRequiresContentFromTheAdmittedTurn() {
        let older = SessionMessage(id: "old", role: .user, text: "Same text", turnID: "first")
        let placeholder = SessionMessage(id: "new", role: .user, text: "", turnID: "second")
        let snapshot = SessionSnapshot(messages: [older, placeholder], activeTurnID: "second", completedTurnIDs: ["first"])
        #expect(!snapshot.hasPublishedPrompt("second"))
        let echo = SessionMessage(id: SessionMessage.projectedID(turnID: "second", messageID: "prompt"),
                                  role: .user, text: "Same text", turnID: "second")
        let arrived = SessionSnapshot(messages: [older, echo], activeTurnID: "second")
        #expect(!arrived.hasPublishedPrompt("second", messageID: "different"))
        #expect(arrived.hasPublishedPrompt("second", messageID: "prompt"))
        #expect(snapshot.hasPublishedPrompt("first"))
        let attachment = SessionMessage(id: "photo", role: .user, parts: [.fileReference("photo")], turnID: "second")
        #expect(SessionSnapshot(messages: [attachment], activeTurnID: "second").hasPublishedPrompt("second"))
    }

    @Test func earlyTeamEventDoesNotDuplicatePromptOnAdmission() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let prompt = SessionMessage(id: "u", role: .user, text: "Review", turnID: "turn")
        let service = TeamListFixture(snapshot: .init(messages: [prompt], completedTurnIDs: ["turn"]))
        let chat = newChat(service)
        chat.setText("Review")
        await service.setError(.network)
        await chat.send()
        await service.setError(nil)
        await chat.observe()
        await chat.send()
        #expect(chat.outgoingText == nil)
        #expect(chat.replyProgress == nil)
        #expect(chat.snapshot?.messages == [prompt])
        #expect(Set(await service.sendRequests.map { $0.2 }).count == 1)
    }

    @Test func quietTeamStreamRecoversMissedCompletionWithoutResending() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let events = AsyncThrowingStream<SessionSnapshot, Error>.makeStream()
        let service = TeamListFixture(snapshot: .init(messages: [], activeTurnID: "turn"), stream: events.stream)
        let chat = newChat(service)
        chat.setText("Review")
        await chat.send()
        let revision = chat.refreshID
        let task = Task { await chat.observe(keepListening: true) }
        defer { task.cancel(); events.continuation.finish() }
        try await waitForUpdate { chat.snapshot?.activeTurnID == "turn" }
        let messages = [SessionMessage(id: "u", role: .user, text: "Review", turnID: "turn"),
                        SessionMessage(id: "a", role: .assistant, text: "Done", turnID: "turn")]
        await service.setSnapshot(.init(messages: messages, completedTurnIDs: ["turn"]))
        let watch = Task { await chat.checkQuietTeamTurn(after: .milliseconds(10)) }
        defer { watch.cancel() }
        try await waitForUpdate { chat.refreshID != revision }
        await chat.observe()
        #expect(chat.snapshot?.messages == messages)
        #expect(chat.outgoingText == nil)
        #expect(chat.replyProgress == nil)
        #expect(chat.teamStopTurnID == nil)
        #expect(await service.sendRequests.count == 1)
    }

    @Test func rejectsMovedMembersMissingWorkAndCrossScopePeers() async throws {
        let moved = member("lead", teamID: "another")
        let chat = context(TeamListFixture(members: [moved]), members: [
            member("lead"), member("peer"), member("other", nodeID: "tablet"),
            member("elsewhere", teamID: "another"), member("stranger", userID: "other")
        ])
        #expect(chat.peers.map(\.id) == ["peer"])
        await #expect(throws: ServiceError.invalidResponse) { try await chat.verify(sessionID: "primary-lead") }
        await #expect(throws: ServiceError.invalidResponse) { try await chat.workOwner(sessionID: "work") }
        await #expect(throws: ServiceError.invalidResponse) { try await chat.verify(sessionID: "primary-peer") }
    }

    @Test func contactLinksComeOnlyFromStructuredRequestsAndSurvivePaging() {
        let history = SessionSnapshot(messages: [.init(id: "m", role: .user, text: "Ask ghost", turnID: "a")],
                                      completedTurnIDs: ["a"], agentReceipts: [
            .init(id: "1", turnID: "a", requestID: "", kind: "activity", agentIDs: ["ghost"]),
            .init(id: "2", turnID: "a", requestID: "r", kind: "handoff", agentIDs: ["lead", "peer", "peer"])
        ])
        let tail = SessionSnapshot(messages: [], completedTurnIDs: ["b"], agentReceipts: [
            .init(id: "3", turnID: "b", requestID: "r", kind: "activity", agentIDs: ["peer", "second"]),
            .init(id: "4", turnID: "b", requestID: "x", kind: "reply", agentIDs: ["ghost"])
        ])
        let combined = tail.prepending(history, turns: ["a"])
        let contacts = TeamContact.contacts(combined.agentReceipts, member: "lead")
        #expect(contacts.map(\.peer) == ["peer", "second"])
        #expect(contacts.map(\.receipt.id) == ["2", "3"])
        let items = TeamChatItem.ordered(combined, member: "lead")
        #expect(items.count == 3)
        #expect(items.first?.id == "message:m")
    }

    @Test func primaryOutcomeRowsDistinguishFailureSilenceAndDelegation() throws {
        let question = SessionMessage(id: "q", role: .user, text: "Question", turnID: "t")
        func items(_ kind: String?, reply: String? = nil, answer: Bool = false, messageID: String? = nil) -> [TeamChatItem] {
            var messages = [question]
            if answer { messages.append(.init(id: "a", role: .assistant, text: "Answer", turnID: "t")) }
            let receipts: [AgentReceipt] = kind.map {
                [.init(id: "e", turnID: "t", requestID: "r", kind: $0, agentIDs: ["lead"], text: reply, messageID: messageID)]
            } ?? []
            return TeamChatItem.ordered(.init(messages: messages, completedTurnIDs: ["t"], agentReceipts: receipts), member: "lead")
        }
        #expect(items("reply", reply: "Answer", answer: true).map(\.id) == ["message:q", "message:a"])
        let distinct = items("reply", reply: "Answer", answer: true, messageID: "public")
        #expect(distinct.map(\.id) == ["message:q", "message:a",
                                       "message:" + SessionMessage.projectedID(turnID: "t", messageID: "public")])
        let fallback = items("reply", reply: "Answer")
        guard case .item(.item(.message(let answer))) = fallback.last else {
            Issue.record("Missing public reply")
            return
        }
        #expect(answer.text == "Answer" && answer.isFinalAnswer)
        #expect(items("handoff", reply: "Answer", answer: true).map(\.id) == ["message:q", "message:a"])
        #expect(items("activity", reply: "Checking").count == 2)
        #expect(items("failed", reply: "internal").map(\.id) == ["message:q", "status:t"])
        #expect(items("activity").map(\.id) == ["message:q"])
        for (kind, expected) in [(nil, TeamTurnStatus.noReply), ("stopped", .stopped),
                                 ("handoff", .assigned), ("failed", .failed(.unknown))] as [(String?, TeamTurnStatus)] {
            guard case .status(_, let status) = items(kind).last else {
                Issue.record("Missing outcome row")
                return
            }
            #expect(status == expected)
        }
        let running = SessionSnapshot(messages: [question], activeTurnID: "t")
        #expect(TeamChatItem.ordered(running, member: "lead").map(\.id) == ["message:q"])
    }

    @Test func failedQuestionCanBeEditedWithoutReplacingDraftOrSending() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let writer = TeamTurnStatus.failed(.codexThreadActiveWriter)
        #expect(writer.allowsEditing)
        #expect(writer.explanation == "此对话正在另一个 Codex 客户端中使用。请先在那里关闭该对话，再手动重试。")
        let failed = SessionSnapshot(messages: [
            .init(id: "q", role: .user, text: "Question", turnID: "t"),
            .init(id: "f", role: .system, parts: [.turnFailed], turnID: "t")
        ], completedTurnIDs: ["t"], turnFailures: ["t": .acpOperation])
        let merged = SessionSnapshot(messages: []).prepending(failed, turns: ["t"])
        let rows = TeamChatItem.ordered(merged, member: "lead")
        #expect(rows.map(\.id) == ["message:q", "status:t"])
        guard case .status(_, .failed(.acpOperation)) = rows.last else {
            Issue.record("Missing ACP failure reason")
            return
        }
        let service = TeamListFixture(members: [member("lead")], snapshot: merged)
        let row = SessionSummary(id: "primary-lead", title: "Lead", lastActivity: .now, hasActiveTurn: false, providerKind: "codex")
        let chat = ConversationStore(scope: context(service).scope, session: row, primaryAgentID: "lead")
        await chat.observe()
        let text = try #require(chat.teamQuestion(turnID: "t"))
        chat.setText(text)
        #expect(chat.draft.text == "Question")
        #expect(chat.teamQuestion(turnID: "t") == nil)
        #expect(await service.sendRequests.isEmpty)
    }

    @Test func forwardingRechecksRecipientsBeforeSharingText() async throws {
        let roster = [member("lead"), member("peer"), member("moved")]
        let service = TeamListFixture(members: [member("lead"), member("peer"), member("moved", teamID: "another")])
        let chat = context(service, members: roster)
        try await chat.checkRecipients([member("peer")])
        await #expect(throws: ServiceError.forbidden) { try await chat.checkRecipients([member("peer"), member("moved")]) }
        await #expect(throws: ServiceError.forbidden) { try await chat.checkRecipients([member("lead")]) }
    }

    @Test func delegatedApprovalResolvesActualOwnerWithinTeam() async throws {
        let row = SessionSummary(id: "work", title: "Check", lastActivity: .now, hasActiveTurn: true, providerKind: "codex")
        let roster = [member("lead"), member("peer"), member("downstream")]
        let service = TeamListFixture(members: roster, verified: row)
        let chat = context(service, members: roster)
        let owner = try await chat.workOwner(sessionID: "work")
        #expect(owner.member.id == "downstream")
        let missing = context(service, members: [member("lead"), member("peer")])
        await #expect(throws: ServiceError.forbidden) { try await missing.workOwner(sessionID: "work") }
    }

    @Test func workUsesOnlyRedactedSnapshotsAndSubmitsOnceToTheBoundAction() async throws {
        let row = SessionSummary(id: "work", title: "Check", lastActivity: .now, hasActiveTurn: true, providerKind: "codex")
        let action = PendingAction(sessionID: "work", turnID: "turn", actionID: "approve", callID: "call",
                                   request: .sandbox(tool: "run", reason: .sandboxBypass,
                                                     scope: .command(command: "check", directory: ".", risk: nil),
                                                     decisions: [.allowOnce, .deny]))
        let service = TeamListFixture(members: [member("lead")], verified: row,
                                      snapshot: .init(messages: [], activeTurnID: "turn",
                                                      waitingForInput: true, pendingAction: action))
        let work = TeamWorkStore(context: context(service), sessionID: row.id)
        await work.update()
        #expect(work.summary == row)
        #expect(work.approval.current == action)
        await work.respond(to: action, with: .decision(.allowOnce))
        await work.update()
        #expect(!work.waiting && work.approval.acknowledged)
        await work.respond(to: action, with: .decision(.allowOnce))
        #expect(await service.resolutions == [action])
        #expect(await service.snapshots.isEmpty)
        #expect(await service.workReads == ["work", "work"])
    }

    @Test(arguments: [ServiceError.network, .unavailable])
    func workKeepsAuthorizedSummaryWhenActiveTurnIsUnavailable(error: ServiceError) async throws {
        let row = SessionSummary(id: "work", title: "Check", lastActivity: .now, hasActiveTurn: false, providerKind: "codex")
        let service = TeamListFixture(members: [member("lead")], verified: row)
        let work = TeamWorkStore(context: context(service), sessionID: row.id, summary: row)
        await service.setError(error)
        await work.update()
        #expect(work.pollDelay == .seconds(5))
        #expect(work.summary == row)
        #expect(work.failure != nil)
        #expect(work.running == nil)
        #expect(await service.snapshots.isEmpty)
        await service.setError(nil)
        await work.update()
        #expect(work.running == false)
        #expect(work.failure == nil)
        #expect(work.pollDelay == .seconds(12))
        await service.setError(.forbidden)
        await work.update()
        #expect(work.summary == nil)
        #expect(work.pollDelay == nil)
    }

    @Test func exchangeUsesSenderIdentityAndGroupsOnlyVisibleMessages() {
        let messages = [("peer", "lead"), ("other", "lead"), ("peer", "lead"), ("lead", "peer"), ("peer", "lead")]
            .map { AgentExchangeMessage(sender: $0.0, recipient: $0.1, text: $0.0) }
        let lines = ExchangeLine.transcript(messages, source: "lead", peer: "peer")
        #expect(lines.map(\.fromPeer) == [true, true, false, true])
        #expect(lines.map(\.startsGroup) == [true, false, true, true])
        #expect(lines.map(\.text) == ["peer", "peer", "lead", "peer"])
        #expect(lines.map(\.id) == [0, 1, 2, 3])
        #expect(ExchangeLine.transcript(messages, source: "lead", peer: "lead").isEmpty)
    }

    @Test func exchangesAreRestrictedToTheSelectedPair() {
        let thread = [("lead", "peer"), ("other", "peer"), ("peer", "lead"), ("lead", "another")]
            .map { AgentExchangeMessage(sender: $0.0, recipient: $0.1, text: "hello") }
            .filter { $0.connects("lead", with: "peer") }
        #expect(thread.map(\.sender) == ["lead", "peer"])
    }
}
