import ApprovalsFeature
import TalosModels
import Testing

@MainActor
private final class Responder: ApprovalServing {
    var held = false
    var failure: ServiceError?
    var calls = 0
    var gate: CheckedContinuation<Void, Never>?

    func resolve(_ action: PendingAction, response: ActionResponse) async throws {
        calls += 1
        if held { await withCheckedContinuation { gate = $0 } }
        if let failure { throw failure }
    }
}

@MainActor
struct ApprovalStoreTests {
    private let responder = Responder()
    private let store = ApprovalStore()
    private let action = PendingAction(sessionID: "s", turnID: "t", actionID: "a", callID: "call",
                                       request: .question(header: "Choice", prompt: "Why?", options: []))

    private func show(_ request: PendingAction, session: String = "s", turn: String = "t") {
        store.reconcile(.init(messages: [], activeTurnID: turn, waitingForInput: true,
                              pendingAction: request), sessionID: session)
    }

    @Test func externalPermissionRequiresAnOfferedOptionOrExplicitCancellation() async {
        let permission = PendingAction(sessionID: "s", turnID: "t", actionID: "a", callID: "call",
            request: .permission(title: "Read file", description: nil, subject: nil,
                                 options: [.init(id: "reject", label: "Reject once", kind: .rejectOnce)]))
        show(permission)
        #expect(await store.submit(permission, response: .option("allow"), service: responder) == false)
        #expect(await store.submit(permission, response: .decision(.cancel), service: responder) == false)
        #expect(await store.submit(permission, response: .cancelPermission, service: responder))
        #expect(store.acknowledged)
        show(action)
        #expect(await store.submit(permission, response: .option("reject"), service: responder) == false)
        #expect(await store.submit(action, response: .answer("   "), service: responder) == false)
        #expect(await store.submit(action, response: .answer("茶"), service: responder))
        #expect(responder.calls == 2)
    }

    @Test func staleAndUnsupportedActionsNeverReachTransport() async {
        show(action, session: "other")
        #expect(store.current == nil)
        show(action, turn: "next")
        #expect(store.current == nil)
        show(action)
        #expect(await store.submit(action, response: .decision(.allowOnce), service: responder) == false)
        store.reconcile(.init(messages: []), sessionID: "s")
        #expect(await store.submit(action, response: .answer("yes"), service: responder) == false)
        #expect(responder.calls == 0)
    }

    @Test func duplicateTapAndLateReceiptDoNotConsumeReplacement() async throws {
        show(action)
        responder.held = true
        let pending = Task { await store.submit(action, response: .answer("yes"), service: responder) }
        let deadline = ContinuousClock.now.advanced(by: .seconds(3))
        while responder.gate == nil {
            try #require(ContinuousClock.now < deadline)
            await Task.yield()
        }
        #expect(await store.submit(action, response: .answer("yes"), service: responder) == false)
        let other = PendingAction(sessionID: "s", turnID: "t", actionID: "b", callID: "other",
                                  request: .question(header: "Next", prompt: "When?", options: []))
        show(other)
        responder.gate?.resume()
        #expect(await pending.value)
        #expect(store.current == other)
        #expect(!store.acknowledged)
        #expect(responder.calls == 1)
    }

    @Test func uncertainResultNeedsExplicitResubmission() async {
        show(action)
        responder.failure = .network
        _ = await store.submit(action, response: .answer("yes"), service: responder)
        show(action)
        #expect(store.error == .network)
        #expect(responder.calls == 1)
        responder.failure = nil
        _ = await store.submit(action, response: .answer("yes"), service: responder)
        show(action)
        #expect(store.acknowledged)
        #expect(await store.submit(action, response: .answer("again"), service: responder) == false)
        #expect(responder.calls == 2)
    }

    @Test func sandboxControlsFollowOfferedDecisions() async {
        func request(_ decisions: [PendingAction.Decision]) -> PendingAction {
            PendingAction(sessionID: "s", turnID: "t", actionID: "a", callID: "call",
                          request: .sandbox(tool: "Read", reason: .fileSystemAccessOutsideWorkspace,
                                            scope: .files(paths: ["file"], write: false), decisions: decisions))
        }
        #expect(request([.allowOnce, .deny, .cancel]).sandboxButtons == [.deny, .allowOnce])
        #expect(request([.cancel]).sandboxButtons == [.cancel])
        #expect(request([.allowOnce, .cancel]).sandboxButtons == [.cancel, .allowOnce])
        #expect(request([.allowOnce]).sandboxButtons == [.allowOnce])
        let restricted = request([.deny])
        #expect(restricted.sandboxButtons == [.deny])
        show(restricted)
        #expect(await store.submit(restricted, response: .decision(.allowOnce), service: responder) == false)
        #expect(responder.calls == 0)
        #expect(await store.submit(restricted, response: .decision(.deny), service: responder))
        #expect(responder.calls == 1)
    }
}
