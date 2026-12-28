@testable import AutomationFeature
import Foundation
import TalosModels
import Testing

private let session = "s"

private func goal(_ status: SessionGoal.Status) -> SessionGoal {
    SessionGoal(id: "g", sessionID: session, objective: "Audit", status: status)
}

private func loop(_ id: String) -> SessionLoop {
    SessionLoop(id: id, sessionID: session, prompt: "Check", schedule: .fixedInterval(minutes: 30), status: .active)
}

private actor Service: AutomationServing {
    private var snapshot: AutomationSnapshot
    private(set) var sent: [AutomationAction] = []
    private var blocked = false
    private var waiting: CheckedContinuation<Void, Never>?
    private var denied = false
    private var uncertain = false

    init(_ initial: AutomationSnapshot) { snapshot = initial }

    func replace(_ snapshot: AutomationSnapshot) { self.snapshot = snapshot }
    func deny(_ denied: Bool) { self.denied = denied }
    func loseReply() { uncertain = true }
    func blockRead() { blocked = true }
    func waitForRead() async {
        while waiting == nil { await Task.yield() }
    }
    func release() {
        waiting?.resume()
        waiting = nil
    }

    func automation(sessionID: String) async throws -> AutomationSnapshot {
        guard !denied, sessionID == session else { throw ServiceError.forbidden }
        let result = snapshot
        if blocked {
            blocked = false
            await withCheckedContinuation { waiting = $0 }
        }
        return result
    }

    func executeAutomation(sessionID: String, action: AutomationAction) async throws -> AutomationSnapshot {
        guard sessionID == session else { throw ServiceError.invalidRequest }
        sent.append(action)
        switch action {
        case .pauseGoal: snapshot = .init(sessionID: session, goal: goal(.paused))
        case .resumeGoal: snapshot = .init(sessionID: session, goal: goal(.active))
        case .clearGoal: snapshot = .init(sessionID: session, goal: goal(.cleared))
        case .stopLoop(let id): snapshot = .init(sessionID: session, loops: snapshot.loops.filter { $0.id != id })
        }
        if uncertain { throw ServiceError.network }
        return snapshot
    }

    func automations(scope: AutomationScope, cursor: String?) async throws -> AutomationPage {
        if scope == .ended { return .init(tasks: [.goal(goal(.complete))]) }
        if cursor == nil { return .init(tasks: Array(snapshot.activeTasks.prefix(1)), nextCursor: "next") }
        guard cursor == "next" else { throw ServiceError.invalidRequest }
        return .init(tasks: snapshot.activeTasks)
    }
}

@MainActor
struct AutomationTests {
    @Test func resolvedCommandsRequireMatchingCurrentTargets() async {
        let service = Service(.init(sessionID: session, loops: [loop("one"), loop("two")]))
        let store = AutomationStore(service: service, sessionID: session)
        #expect(await store.cancelResolved(.stopLoop("missing")) == false)
        #expect(await store.cancelResolved(.clearGoal) == false)
        #expect(await store.cancelResolved(.message(nil)) == false)
        #expect(await service.sent.isEmpty)
        #expect(await store.cancelResolved(.stopLoop("two")))
        #expect(await service.sent == [.stopLoop("two")])
        #expect(store.tasks == [.loop(loop("one"))])
        await service.replace(.init(sessionID: session, goal: goal(.paused)))
        #expect(await store.cancelResolved(.clearGoal))
        #expect(await service.sent == [.stopLoop("two"), .clearGoal("g")])
    }

    @Test func returningFromConversationReconcilesAllLoadedPagesAndDisablesStaleControls() async {
        let service = Service(.init(sessionID: session, loops: [loop("first"), loop("second")]))
        let list = AutomationStore(service: service)
        await list.reload()
        await list.loadMore()
        #expect(list.tasks.count == 2)
        list.suspend()
        let owner = AutomationStore(service: service, sessionID: session)
        await owner.reload()
        await owner.submit(.loop(loop("second")))?.value
        #expect(list.submit(.loop(loop("second"))) == nil)
        await list.reload()
        #expect(list.tasks == owner.tasks)
        #expect(list.tasks == [.loop(loop("first"))])
        #expect(list.submit(.loop(loop("second"))) == nil)
        #expect(await service.sent == [.stopLoop("second")])
    }

    @Test func cancellingActiveOrPausedGoalRestoresBothModes() async {
        for status in [SessionGoal.Status.active, .paused] {
            let service = Service(.init(sessionID: session, goal: goal(status)))
            let store = AutomationStore(service: service, sessionID: session)
            await store.reload()
            let cancel = store.cancel(.goal(goal(status)))
            #expect(store.cancel(.goal(goal(status))) == nil)
            await cancel?.value
            #expect(await service.sent == [.clearGoal("g")])
            #expect(store.tasks.isEmpty && store.canStartGoal && store.canStartLoop)
            #expect(AutomationTask.goal(goal(.cleared)).cancellation == nil)
        }
    }

    @Test func cancellationRevalidatesGoalAndOnlyStopsSelectedLoop() async {
        let service = Service(.init(sessionID: session, goal: goal(.active)))
        let store = AutomationStore(service: service, sessionID: session)
        await store.reload()
        await service.replace(.init(sessionID: session, loops: [loop("one"), loop("two")]))
        await store.cancel(.goal(goal(.active)))?.value
        #expect(store.notice != nil)
        #expect(await service.sent.isEmpty)
        await store.cancel(.loop(loop("two")))?.value
        #expect(await service.sent == [.stopLoop("two")])
        #expect(store.tasks == [.loop(loop("one"))])
    }

    @Test func pausedGoalStillExcludesLoopsAndControlsUseServerState() async {
        let service = Service(.init(sessionID: session, goal: goal(.active)))
        let store = AutomationStore(service: service, sessionID: session)
        #expect(!store.canStartGoal && !store.canStartLoop)
        await store.reload()
        await store.submit(.goal(goal(.active)))?.value
        #expect(store.tasks == [.goal(goal(.paused))])
        #expect(!store.canStartGoal && !store.canStartLoop)
        await store.submit(.goal(goal(.paused)))?.value
        #expect(await service.sent == [.pauseGoal("g"), .resumeGoal("g")])
        await service.replace(.init(sessionID: session, goal: goal(.complete)))
        await store.reload()
        #expect(store.canStartGoal && store.canStartLoop)
    }

    @Test func sourceMustConfirmTheCurrentScheduleAfterFirstOccurrence() async throws {
        let initial = loop("reminder")
        let next = SessionLoop(id: initial.id, sessionID: session, prompt: initial.prompt,
                               schedule: initial.schedule, status: .active,
                               nextDueAt: Date(timeIntervalSince1970: 2_000_000_000))
        let service = Service(.init(sessionID: session, loops: [initial]))
        let list = AutomationStore(service: service)
        await list.reload()
        let selected = try #require(list.tasks.first)
        list.suspend()
        await service.replace(.init(sessionID: session, loops: [next]))
        let source = AutomationStore(service: service, sessionID: selected.sessionID)
        await source.reload()
        #expect(source.submit(selected) == nil)
        let current = try #require(source.tasks.first { $0.id == selected.id })
        await source.submit(current)?.value
        await list.reload()
        #expect(list.tasks.isEmpty && source.tasks.isEmpty)
        #expect(await service.sent == [.stopLoop("reminder")])
    }

    @Test func samePromptLoopsRemainIndependentAfterLostReply() async {
        let service = Service(.init(sessionID: session, loops: [loop("one"), loop("two")]))
        let store = AutomationStore(service: service, sessionID: session)
        await store.reload()
        #expect(!store.canStartGoal && store.canStartLoop)
        await service.loseReply()
        let request = store.submit(.loop(loop("two")))
        #expect(store.submit(.loop(loop("two"))) == nil)
        await request?.value
        #expect(store.notice != nil)
        #expect(store.tasks == [.loop(loop("one"))])
        #expect(await service.sent == [.stopLoop("two")])
    }

    @Test func removingSelectedLoopNeverRetargetsItsConfirmationToTheRemainingLoop() async {
        let service = Service(.init(sessionID: session, loops: [loop("one"), loop("two")]))
        let store = AutomationStore(service: service, sessionID: session)
        await store.reload()
        await service.replace(.init(sessionID: session, loops: [loop("two")]))
        await store.submit(.loop(loop("one")))?.value
        #expect(await service.sent.isEmpty)
        #expect(store.tasks == [.loop(loop("two"))])
        #expect(store.submit(.loop(loop("one"))) == nil)
    }

    @Test func concurrentChangeAndFailedRefreshDisableStaleActions() async {
        let service = Service(.init(sessionID: session, goal: goal(.active)))
        let store = AutomationStore(service: service, sessionID: session)
        await store.reload()
        await service.replace(.init(sessionID: session, goal: goal(.paused)))
        await store.submit(.goal(goal(.active)))?.value
        #expect(store.notice != nil)
        #expect(store.tasks == [.goal(goal(.paused))])
        await service.deny(true)
        await store.reload()
        #expect(store.failure != nil)
        #expect(store.submit(.goal(goal(.paused))) == nil)
        #expect(await service.sent.isEmpty)
        await service.deny(false)
        await store.reload()
        #expect(store.failure == nil && store.canControl)
    }

    @Test func suspendedSessionCannotDispatchAfterPreflight() async {
        let service = Service(.init(sessionID: session, goal: goal(.active)))
        let store = AutomationStore(service: service, sessionID: session)
        await store.reload()
        await service.blockRead()
        let work = store.submit(.goal(goal(.active)))
        await service.waitForRead()
        store.suspend()
        await service.release()
        await work?.value
        #expect(!store.canControl)
        #expect(await service.sent.isEmpty)
    }

    @Test func lateReadCannotRevivePreviousComputerWithMatchingSessionID() async {
        let first = Service(.init(sessionID: session, goal: goal(.active)))
        let previous = AutomationStore(service: first, sessionID: session)
        await first.blockRead()
        let work = Task { await previous.reload() }
        await first.waitForRead()
        previous.suspend()
        let second = Service(.init(sessionID: session, loops: [loop("new")]))
        let selected = AutomationStore(service: second, sessionID: session)
        await selected.reload()
        await first.release()
        await work.value
        #expect(!previous.canControl && previous.tasks.isEmpty)
        #expect(selected.tasks == [.loop(loop("new"))])
    }

    @Test func pagedListReconcilesAfterStopAndEndedTasksAreReadOnly() async {
        let service = Service(.init(sessionID: session, loops: [loop("one"), loop("two")]))
        let store = AutomationStore(service: service)
        await store.reload()
        #expect(store.more && store.tasks.count == 1)
        await store.loadMore()
        #expect(store.tasks.count == 2 && !store.more)
        await store.submit(.loop(loop("one")))?.value
        #expect(store.tasks == [.loop(loop("two"))])
        store.select(.ended)
        #expect(!store.canControl && store.tasks.isEmpty)
        await store.reload()
        #expect(store.tasks == [.goal(goal(.complete))])
        #expect(store.submit(.goal(goal(.complete))) == nil)
    }
}
