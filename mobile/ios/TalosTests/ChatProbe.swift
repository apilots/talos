#if targetEnvironment(simulator)
import Foundation
import SwiftUI
import XCTest
import TalosSDK
@testable import TalosUI
import TalosModels
@testable import SessionsFeature
@testable import SessionStorage

extension LiveConnectionsTests {
    private enum ChatProbeFailure: Error { case admission, timeout, queue, receipt }

    /// Run only against the isolated Computer created by the live test harness.
    func chatProbe(scope: SessionScope, gateway: GatewayClient, model: SessionModel, run: String, leaveQueued: Bool = false,
                   project: SessionProject? = nil, multiple: Bool = false) async throws {
        let chat = ConversationStore(scope: scope, session: nil, project: project)
        try await render("chat-scope", run: run) {
            ConversationScopePicker(store: chat) { _ in }
        }
        await chat.loadCatalog()
        chat.selectModel(model)
        chat.setText("请用 Read 工具读取 /tmp/Talos/link.txt，只回复文件里的文字。")
        guard chat.canSend else { throw ChatProbeFailure.admission }
        await chat.send()
        guard let id = chat.sessionID ?? chat.draft.pending?.sessionID else { throw ChatProbeFailure.admission }
        let deadline = ContinuousClock.now + .seconds(100)
        var steered = false
        while ContinuousClock.now < deadline {
            let state = try await gateway.snapshot(sessionID: id)
            guard let turn = state.activeTurnID else {
                if !state.completedTurnIDs.isEmpty { throw ChatProbeFailure.admission }
                try await Task.sleep(for: .milliseconds(300))
                continue
            }
            if !steered, state.acceptsSteering, try await gateway.followUpRoute(provider: "kernel") == .steer {
                let request = TurnSubmission(sessionID: id, requestID: UUID().uuidString.lowercased(),
                                             text: "仍然只读取指定文件。", followUpTurnID: turn)
                do {
                    guard case .steered = try await gateway.followUp(request, route: .steer)
                    else { throw ChatProbeFailure.receipt }
                    steered = true
                    print("PASS live steering receipt")
                } catch ServiceError.invalidRequest {
                    guard try await gateway.waitingForInput(sessionID: id) else { throw ChatProbeFailure.receipt }
                }
            }
            if state.waitingForInput {
                let session = try await gateway.session(id: id)
                let active = ConversationStore(scope: scope, session: session, project: project)
                let observation = Task { await active.observe() }
                defer { observation.cancel() }
                while active.snapshot == nil, ContinuousClock.now < deadline {
                    try await Task.sleep(for: .milliseconds(100))
                }
                await active.refreshFollowUps()
                if multiple {
                    guard session.projectID == project?.id else { throw ChatProbeFailure.admission }
                    let messages = ["先总结文件内容。", "列出需要核对的地方。", "最后整理成一份简报。"]
                    let watcher = observation
                    defer { watcher.cancel() }
                    for (index, text) in messages.enumerated() {
                        active.setText(text)
                        while !active.canSend, ContinuousClock.now < deadline {
                            try await Task.sleep(for: .milliseconds(150))
                        }
                        guard active.followUpRoute == .queue, active.canSend else { throw ChatProbeFailure.queue }
                        await active.send()
                        let result = try await gateway.queuedInputs(sessionID: id)
                        guard case .queued = active.followUpReceipt,
                              result.map(\.text) == Array(messages.prefix(index + 1)),
                              active.queue == result else { throw ChatProbeFailure.receipt }
                        print("PASS queue readback \(index + 1)")

                        try await Task.sleep(for: .milliseconds(350))
                        await active.refreshFollowUps()
                    }
                    let tag = project == nil ? "ordinary" : "project"
                    try await render("queue-" + tag, run: run) {
                        NavigationStack { SessionConversationView(scope: scope, session: session, project: project) }
                    }
                    if let project {
                        let dock = ActivityDock()
                        dock.selected = .queue
                        try await render("queue-project-panel", run: run) {
                            NavigationStack { SessionConversationView(scope: scope, session: session, project: project, dock: dock) }
                        }
                        let second = try XCTUnwrap(active.queue.dropFirst().first)
                        let revised = "标出两处需要核对的地方。"
                        guard await active.changeQueue(second, action: .edit(revised)),
                              active.queue.map(\.text) == [messages[0], revised, messages[2]],
                              let edited = active.queue.first(where: { $0.id == second.id }),
                              let first = active.queue.first,
                              await active.changeQueue(edited, action: .swap(first)),
                              try await gateway.queuedInputs(sessionID: id).map(\.text) == [revised, messages[0], messages[2]]
                        else { throw ChatProbeFailure.queue }
                        let reordered = ActivityDock()
                        reordered.selected = .queue
                        try await render("queue-project-reordered", run: run) {
                            NavigationStack { SessionConversationView(scope: scope, session: session, project: project, dock: reordered) }
                        }
                        guard await active.changeQueue(edited, action: .swap(first)),
                              try await gateway.queuedInputs(sessionID: id).map(\.text) == [messages[0], revised, messages[2]]
                        else { throw ChatProbeFailure.queue }
                        print("PASS edit, move up, move down and fresh readback")
                        let target = try XCTUnwrap(active.queue.dropFirst().first)
                        await active.recall(target)
                        let remaining = try await gateway.queuedInputs(sessionID: id)
                        guard remaining.map(\.text) == [messages[0], messages[2]],
                              active.queue == remaining, try await gateway.waitingForInput(sessionID: id)
                        else { throw ChatProbeFailure.queue }
                        try await render("queue-project-recalled", run: run) {
                            NavigationStack { SessionConversationView(scope: scope, session: session, project: project) }
                        }
                        print("PASS project queue middle recall and approval")
                        watcher.cancel()
                        try await verifyQueueDispatch(gateway: gateway, scope: scope, project: project,
                                                      session: session, id: id, turn: turn, run: run)
                    }
                    return
                }
                let text = "请只回复 12 乘 12 的结果。"
                active.setText(text)
                guard active.followUpRoute == .queue, active.canSend else { throw ChatProbeFailure.queue }
                await active.send()
                guard case .queued = active.followUpReceipt,
                      try await gateway.queuedInputs(sessionID: id).contains(where: { $0.text == text }),
                      try await gateway.waitingForInput(sessionID: id) else { throw ChatProbeFailure.receipt }
                try await render("chat-queue", run: run) {
                    NavigationStack { SessionConversationView(scope: scope, session: session) }
                }
                if leaveQueued { return }
                try await render("chat-locked", run: run) {
                    SessionPreferencesView(scope: scope, sessionID: id, provider: session.providerKind, locked: true)
                }
                let queued = try XCTUnwrap(active.queue.first { $0.text == text })
                // Sending changes refreshID. Reattach the observer just as the scene's .task(id:) does.
                observation.cancel()
                let resumed = Task { await active.observe() }
                defer { resumed.cancel() }
                while !active.canRecall && ContinuousClock.now < deadline {
                    try await Task.sleep(for: .milliseconds(150))
                }
                XCTAssertTrue(active.canRecall)
                await active.recall(queued)
                guard active.actionFailure == nil, active.followUpReceipt == nil,
                      !active.queue.contains(queued),
                      try await !gateway.queuedInputs(sessionID: id).contains(where: { $0.id == queued.id }),
                      try await gateway.waitingForInput(sessionID: id) else { throw ChatProbeFailure.queue }
                try await render("chat-queue-recalled", run: run) {
                    NavigationStack { SessionConversationView(scope: scope, session: session) }
                }
                print("PASS live queue readback and recall with unresolved approval")
                return
            }
            try await Task.sleep(for: .milliseconds(300))
        }
        throw ChatProbeFailure.timeout
    }

    private func verifyQueueDispatch(gateway: GatewayClient, scope: SessionScope, project: SessionProject,
                                     session: SessionSummary, id: String, turn: String, run: String) async throws {
        try await gateway.interrupt(sessionID: id, turnID: turn)
        let deadline = ContinuousClock.now + .seconds(30)
        while try await gateway.snapshot(sessionID: id).activeTurnID != nil {
            guard ContinuousClock.now < deadline else { throw ChatProbeFailure.timeout }
            try await Task.sleep(for: .milliseconds(250))
        }
        let queued = try await gateway.queuedInputs(sessionID: id)
        guard queued.count == 2 else { throw ChatProbeFailure.queue }
        let draft = ConversationStore(scope: scope, session: session, project: project)
        await draft.observe()
        await draft.refreshFollowUps()
        guard draft.queue == queued, draft.canStartQueuedInput else { throw ChatProbeFailure.queue }
        print("PASS interrupt preserves pending inputs")
        let dock = ActivityDock()
        dock.selected = .queue
        try await render("queue-project-idle", run: run) {
            NavigationStack { SessionConversationView(scope: scope, session: session, project: project, dock: dock) }
        }
        let selected = queued[1]
        guard await draft.changeQueue(selected, action: .edit("请列出 30 条写作练习方法，每条包含具体步骤和预期效果。只输出文字，不使用工具。")),
              let edited = draft.queue.first(where: { $0.id == selected.id }),
              await draft.changeQueue(edited, action: .start) else { throw ChatProbeFailure.admission }
        let pending = try await gateway.queuedInputs(sessionID: id)
        guard pending == [queued[0]] else { throw ChatProbeFailure.receipt }
        print("PASS start selected queue item by ID")
        let live = ConversationStore(scope: scope, session: session, project: project)
        let observer = Task { await live.observe() }
        defer { observer.cancel() }
        let limit = ContinuousClock.now + .seconds(20)
        while live.snapshot?.acceptsSteering != true && ContinuousClock.now < limit {
            try await Task.sleep(for: .milliseconds(150))
        }
        await live.refreshFollowUps()
        guard let turnID = live.steerTurn(for: queued[0]) else {
            let available = await gateway.supportsQueueSteering(provider: live.provider)
            print("PARTIAL dispatch active=\(live.snapshot?.activeTurnID != nil) acceptsInput=\(live.snapshot?.acceptsSteering == true) dynamic=\(available) queued=\(live.queue.count)")
            return
        }
        guard await live.changeQueue(queued[0], action: .steer(turnID: turnID)),
              try await gateway.queuedInputs(sessionID: id).isEmpty else { throw ChatProbeFailure.receipt }
        print("PASS steer queued input into running Turn")
        if try await gateway.snapshot(sessionID: id).activeTurnID == turnID {
            try await gateway.interrupt(sessionID: id, turnID: turnID)
        }
    }

}
#endif
