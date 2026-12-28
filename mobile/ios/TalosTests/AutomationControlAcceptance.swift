#if targetEnvironment(simulator)
@testable import AutomationFeature
@testable import SessionsFeature
@testable import SessionStorage
import SwiftUI
import TalosModels
import TalosSDK
@testable import TalosUI
import XCTest

extension LiveConnectionsTests {
    func checkAutomationControl(scope: SessionScope, gateway: GatewayClient, model: SessionModel, run: String,
                                viaCommand: Bool = false, prepare: ActivityDock.Kind? = nil) async throws {
        let id = UUID().uuidString.lowercased()
        let request = TurnSubmission(sessionID: id, requestID: UUID().uuidString.lowercased(),
                                     text: "我想练习中文写作。请只回复「准备好了」，不要调用工具。",
                                     providerKind: "kernel", model: model)
        let receipt = try await gateway.start(request)
        guard [.accepted, .pending].contains(receipt.status) else { throw ServiceError.invalidResponse }
        let deadline = ContinuousClock.now + .seconds(60)
        while true {
            guard ContinuousClock.now < deadline else { throw ServiceError.invalidResponse }
            try await Task.sleep(for: .seconds(1))
            let snapshot = try await gateway.snapshot(sessionID: id)
            if snapshot.completedTurnIDs.contains(receipt.turnID), snapshot.activeTurnID == nil { break }
        }
        let session = try await gateway.session(id: id)
        let chat = ConversationStore(scope: scope, session: session)
        let controls = try XCTUnwrap(chat.automation)
        for kind in prepare.map({ [$0] }) ?? [.loop, .goal] {
            let name = kind == .goal ? "goal" : "loop"
            if kind == .goal {
                _ = try await gateway.api.automationExecute(.init(
                    action: .goal(action: .create(objective: "等我发送作文后，逐段提出修改建议。无需访问文件或使用工具。")),
                    sessionId: id))
            } else {
                _ = try await gateway.api.automationExecute(.init(
                    action: .loop(action: .create(prompt: "提醒我练习写作，只回复「写作时间到了」。",
                                                  schedule: .fixedInterval(minutes: 60))), sessionId: id))
            }
            do {
                await controls.reload()
                if case .goal(let goal) = controls.tasks.first, goal.status == .active {
                    // Keep the task stable while the simulator renders the panel.
                    _ = try await gateway.executeAutomation(sessionID: id, action: .pauseGoal(goal.id))
                    await controls.reload()
                }
                let task = try XCTUnwrap(controls.tasks.first)
                guard controls.canControl else { throw ServiceError.invalidResponse }
                switch (kind, task.cancellation) {
                case (.goal, .clearGoal), (.loop, .stopLoop): break
                default: throw ServiceError.invalidResponse
                }
                if prepare != nil { return }
                let dock = ActivityDock()
                dock.selected = kind
                try await render("automation-\(name)-before", run: run) {
                    NavigationStack { SessionConversationView(scope: scope, session: session, dock: dock) }
                }
                await controls.reload()
                let current = try XCTUnwrap(controls.tasks.first { $0.id == task.id })
                if viaCommand {
                    await chat.observe()
                    switch current {
                    case .loop(let loop): chat.setText("/loop stop " + loop.id)
                    case .goal: chat.setText("/goal clear")
                    }
                    let history = try await gateway.snapshot(sessionID: id)
                    XCTAssertTrue(chat.canSend)
                    await chat.send()
                    XCTAssertNil(chat.actionFailure)
                    XCTAssertNotNil(chat.commandReceipt)
                    XCTAssertTrue(chat.draft.text.isEmpty)
                    let restored = try await gateway.snapshot(sessionID: id)
                    XCTAssertEqual(history.completedTurnIDs, restored.completedTurnIDs)
                } else {
                    let cancellation = try XCTUnwrap(controls.cancel(current))
                    await cancellation.value
                }
                let confirmed = try await gateway.automation(sessionID: id)
                guard confirmed.activeTasks.isEmpty, controls.canStartGoal, controls.canStartLoop,
                      controls.notice == nil else { throw ServiceError.invalidResponse }
                // Both actions restore the same Session. Capture its final state only once.
                if kind == .goal {
                    try await render("automation-controls-cleared", run: run) {
                        NavigationStack { SessionConversationView(scope: scope, session: session) }
                    }
                }
                print("PASS Session \(name) cancellation verified on the owning Computer")
            } catch {
                let remaining = try await gateway.automation(sessionID: id)
                for task in remaining.activeTasks {
                    if let action = task.cancellation {
                        _ = try await gateway.executeAutomation(sessionID: id, action: action)
                    }
                }
                throw error
            }
        }
    }
}
#endif
