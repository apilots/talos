#if targetEnvironment(simulator)
@testable import AutomationFeature
@testable import ExecutionFeature
@testable import SessionsFeature
@testable import SessionStorage
import SubagentsFeature
import SwiftUI
import TalosModels
import TalosSDK
@testable import TalosUI
import XCTest

extension LiveConnectionsTests {
    private enum ActivityFailure: Error { case admission, timeout, missingGoal, missingLoop, noChild }

    private func start(_ prompt: String, mode: AutomationMode?, scope: SessionScope, gateway: GatewayClient,
                       model: SessionModel) async throws -> String {
        let chat = ConversationStore(scope: scope, session: nil)
        await chat.loadCatalog()
        chat.selectModel(model)
        chat.selectMode(mode)
        chat.setText(prompt)
        guard chat.canSend else { throw ActivityFailure.admission }
        await chat.send()
        guard let id = chat.sessionID ?? chat.draft.pending?.sessionID, chat.actionFailure == nil else {
            throw ActivityFailure.admission
        }
        let limit = ContinuousClock.now + .seconds(65)
        while ContinuousClock.now < limit {
            try await Task.sleep(for: .seconds(1))
            let state = try await gateway.snapshot(sessionID: id)
            if state.waitingForInput { throw ActivityFailure.admission }
            if state.activeTurnID == nil && !state.completedTurnIDs.isEmpty { return id }
        }
        throw ActivityFailure.timeout
    }

    /// Exercise mutations only on the disposable Computer created by the public QA harness.
    func controls(scope: SessionScope, gateway: GatewayClient, model: SessionModel, run: String) async throws {
        guard let job = try await gateway.maintenance().first(where: {
            !$0.paused && !$0.running && $0.actions.contains(.pause) && $0.id.kind == "profileUsageRetention"
        }) else { throw ActivityFailure.admission }
        let held = try await gateway.controlMaintenance(job, action: .pause)
        XCTAssertTrue(held.paused)
        try await render("job-paused", run: run) {
            NavigationStack {
                List { MaintenanceView(service: gateway, computer: scope.computerName, ready: true) }
                    .navigationTitle("内置任务")
            }
        }
        let restored = try await gateway.controlMaintenance(held, action: .resume)
        XCTAssertFalse(restored.paused)
        print("PASS maintenance pause and resume")

        let goalID = try await start("验证 12 乘 12 的计算结果，不需要访问文件。", mode: .goal,
                                     scope: scope, gateway: gateway, model: model)
        guard let goal = try await gateway.automation(sessionID: goalID).goal else { throw ActivityFailure.missingGoal }
        let paused = try await gateway.executeAutomation(sessionID: goalID, action: .pauseGoal(goal.id))
        guard paused.goal?.status == .paused else { throw ActivityFailure.missingGoal }
        let resumed = try await gateway.executeAutomation(sessionID: goalID, action: .resumeGoal(goal.id))
        guard resumed.goal?.id == goal.id, resumed.goal?.status == .active else { throw ActivityFailure.missingGoal }
        let goalSession = try await gateway.session(id: goalID)
        let dock = ActivityDock()
        dock.selected = .goal
        try await render("goal-resumed", run: run) {
            NavigationStack { SessionConversationView(scope: scope, session: goalSession, dock: dock) }
        }
        print("PASS Goal resume")
        if try await gateway.automation(sessionID: goalID).goal?.status == .active {
            _ = try await gateway.executeAutomation(sessionID: goalID, action: .pauseGoal(goal.id))
        }
        try await checkSteering(scope: scope, gateway: gateway, model: model, run: run)
    }

    func checkSteering(scope: SessionScope, gateway: GatewayClient, model: SessionModel, run: String) async throws {
        let previous = try await gateway.sessionMessageSendPolicy()
        try await gateway.updateMessagePolicy(.steer, replacing: previous)
        do {
            try await steerTurn(scope: scope, gateway: gateway, model: model, run: run)
        } catch {
            try await gateway.updateMessagePolicy(previous, replacing: .steer)
            throw error
        }
        try await gateway.updateMessagePolicy(previous, replacing: .steer)
    }

    private func steerTurn(scope: SessionScope, gateway: GatewayClient, model: SessionModel, run: String) async throws {
        let chat = ConversationStore(scope: scope, session: nil)
        await chat.loadCatalog()
        chat.selectModel(model)
        chat.setText("请直接用中文写出 30 条手机端界面测试用例，每条包含场景、步骤和预期结果。只输出文字，不访问文件或使用工具。")
        await chat.send()
        guard let id = chat.sessionID ?? chat.draft.pending?.sessionID else { throw ActivityFailure.admission }
        let session = try await gateway.session(id: id)
        let active = ConversationStore(scope: scope, session: session)
        let observation = Task { await active.observe() }
        defer { observation.cancel() }
        // Submit after the first request has begun streaming, so it cannot consume either input.
        let streamingLimit = ContinuousClock.now + .seconds(60)
        while active.snapshot?.messages.contains(where: { $0.role == .assistant && !$0.text.isEmpty }) != true {
            guard ContinuousClock.now < streamingLimit else { throw ActivityFailure.timeout }
            try await Task.sleep(for: .milliseconds(100))
        }
        let limit = ContinuousClock.now + .seconds(20)
        await active.refreshFollowUps()
        active.setText("请改用中文序号展示。")
        guard active.followUpRoute == .steer, active.canSend else { throw ActivityFailure.admission }
        await active.send()
        guard case .steered(let first) = active.followUpReceipt, let turn = active.snapshot?.activeTurnID else {
            throw ActivityFailure.admission
        }
        observation.cancel()
        let request = TurnSubmission(sessionID: id, requestID: UUID().uuidString.lowercased(),
                                     text: "请按页面分组。", followUpTurnID: turn)
        guard case .steered(let second) = try await gateway.followUp(request, route: .steer) else {
            throw ActivityFailure.admission
        }
        let reopened = ConversationStore(scope: scope, session: session)
        let listener = Task { await reopened.observe() }
        defer { listener.cancel() }
        while reopened.snapshot == nil && ContinuousClock.now < limit {
            try await Task.sleep(for: .milliseconds(100))
        }
        let pending = reopened.snapshot?.messages.filter { $0.steering != nil && $0.turnID == turn } ?? []
        guard pending.map(\.steering) == [.pending(messageID: first), .pending(messageID: second)] else {
            throw ActivityFailure.admission
        }
        print("PASS live steering receipt and ordered restore")
        try await render("turn-steered", run: run) {
            NavigationStack { SessionConversationView(store: reopened, lastActivity: session.lastActivity) }
        }
        // Keep a second observer attached to verify the remote withdrawal notice.
        let observer = ConversationStore(scope: scope, session: session)
        let watching = Task { await observer.observe() }
        defer { watching.cancel() }
        while observer.snapshot == nil && ContinuousClock.now < limit {
            try await Task.sleep(for: .milliseconds(100))
        }
        guard observer.snapshot?.activeSteerIDs.count == 2 else { throw ActivityFailure.admission }
        reopened.setText("保留这份草稿")
        await reopened.steering.withdraw(pending[0], in: reopened)
        while observer.snapshot?.activeSteerIDs.contains(pending[0].id) == true && ContinuousClock.now < limit {
            try await Task.sleep(for: .milliseconds(100))
        }
        guard reopened.draft.text == "保留这份草稿",
              observer.snapshot?.messages.contains(where: { $0.id == pending[0].id }) == false,
              observer.snapshot?.activeSteerIDs == [pending[1].id] else { throw ActivityFailure.admission }
        reopened.setText("")
        print("PASS live steering withdrawal and draft preservation")
        if let turn = try await gateway.snapshot(sessionID: id).activeTurnID {
            try await gateway.interrupt(sessionID: id, turnID: turn)
            let end = ContinuousClock.now + .seconds(12)
            while try await gateway.snapshot(sessionID: id).activeTurnID == turn {
                guard ContinuousClock.now < end else { throw ActivityFailure.timeout }
                try await Task.sleep(for: .milliseconds(300))
            }
            print("PASS interrupt and confirm inactive turn")
        }
    }


    func activities(scope: SessionScope, gateway: GatewayClient, model: SessionModel, run: String) async throws {
        let goalID = try await start("验证 12 乘 12 的计算结果，不需要访问文件。", mode: .goal, scope: scope, gateway: gateway, model: model)
        guard let goal = try await gateway.automation(sessionID: goalID).goal else { throw ActivityFailure.missingGoal }
        let paused = try await gateway.executeAutomation(sessionID: goalID, action: .pauseGoal(goal.id))
        guard paused.goal?.status == .paused else { throw ActivityFailure.missingGoal }
        let goalSession = try await gateway.session(id: goalID)
        let goalDock = ActivityDock()
        goalDock.selected = .goal
        try await render("goal", run: run) {
            NavigationStack { SessionConversationView(scope: scope, session: goalSession, dock: goalDock) }
        }
        print("PASS created and paused Goal")
        let loopID = try await start("每 30 分钟发一句喝水提醒。每次只回复「喝水休息一下」，不需要检查时间、文件或调用命令。", mode: .loop, scope: scope, gateway: gateway, model: model)
        let scheduled = try await gateway.automation(sessionID: loopID)
        guard let loop = scheduled.loops.first(where: { $0.status == .active }) else { throw ActivityFailure.missingLoop }
        let session = try await gateway.session(id: loopID)
        let loopDock = ActivityDock()
        loopDock.selected = .loop
        try await render("loop", run: run) {
            NavigationStack { SessionConversationView(scope: scope, session: session, dock: loopDock) }
        }
        try await render("scheduled", run: run) {
            NavigationStack { SessionConversationView(scope: scope, session: session) }
        }
        try await render("automation", run: run) {
            NavigationStack {
                AutomationList(service: gateway, ready: true, computer: scope.computerName) { _ in EmptyView() }
            }
        }
        do {
            try await watchChild(scope: scope, gateway: gateway, session: session, run: run)
        } catch {
            XCTFail("Child observation failed: \(error is ActivityFailure ? String(describing: error) : String(describing: type(of: error)))")
        }
        let stopped = try await gateway.executeAutomation(sessionID: loopID, action: .stopLoop(loop.id))
        XCTAssertFalse(stopped.activeTasks.contains { $0.id == AutomationTask.loop(loop).id })
        print("PASS created and stopped Loop")
        let parent = loopID
        let state = try await gateway.snapshot(sessionID: parent)
        for item in TranscriptItem.ordered(state) {
            if case .execution(let execution) = item {
                XCTAssertFalse(execution.steps.contains { ["spawn_agent", "wait_agent"].contains($0.tool) })
            }
        }
        let parentSession = try await gateway.session(id: parent)
        try await render("parent", run: run) {
            NavigationStack { SessionConversationView(scope: scope, session: parentSession) }
        }
        print("PASS child roster and execution")
    }

    private func watchChild(scope: SessionScope, gateway: GatewayClient, session: SessionSummary, run: String) async throws {
        let chat = ConversationStore(scope: scope, session: session)
        // A scheduled Loop may immediately start its first tick. Do not mistake
        // its admission or pending approval for an idle, writable Session.
        let idle = ContinuousClock.now + .seconds(35)
        let observation = Task { await chat.observe() }
        defer { observation.cancel() }
        while ContinuousClock.now < idle {
            if let latest = chat.snapshot {
                guard !latest.waitingForInput else { throw ActivityFailure.admission }
                if latest.activeTurnID == nil { break }
            }
            try await Task.sleep(for: .milliseconds(150))
        }
        guard chat.snapshot != nil, chat.snapshot?.activeTurnID == nil else { throw ActivityFailure.timeout }
        print("PASS Loop session ready for parallel work")
        chat.setText("请并行创建两个子代理，review 负责列出 20 个手机登录测试用例，每项分别写出步骤与预期结果，copy 负责写一句欢迎语。使用 spawn_agent，等两人完成后简要汇总。仅文字，不访问文件或网络。")
        guard chat.canSend else { throw ActivityFailure.admission }
        await chat.send()
        guard chat.actionFailure == nil else { throw ActivityFailure.admission }
        let deadline = ContinuousClock.now + .seconds(110)
        print("PASS child request admitted")
        var roster = [SessionChild]()
        while ContinuousClock.now < deadline {
            roster = try await gateway.subagents(sessionID: session.id)
            if roster.contains(where: { $0.status.active }) { break }
            if !roster.isEmpty { throw ActivityFailure.noChild }
            let state = try await gateway.snapshot(sessionID: session.id)
            if state.waitingForInput { throw ActivityFailure.admission }
            if state.activeTurnID == nil && state.completedTurnIDs.count > (chat.snapshot?.completedTurnIDs.count ?? 0) {
                throw ActivityFailure.noChild
            }
            try await Task.sleep(for: .milliseconds(300))
        }
        guard !roster.isEmpty else { throw ActivityFailure.noChild }
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        let previous = scene.keyWindow
        let dock = ActivityDock()
        let route = ChildNavigation()
        let screen = NavigationStack {
            SessionConversationView(scope: scope, session: session, dock: dock, navigation: route)
        }.talosLanguage().environment(\.scenePhase, .active)
        window.rootViewController = UIHostingController(rootView: screen)
        window.makeKeyAndVisible()
        defer { window.isHidden = true; previous?.makeKey() }
        try await Task.sleep(for: .seconds(2))
        try save(window, page: "capsules", run: run)
        dock.binding(for: .children).wrappedValue = true
        try await Task.sleep(for: .milliseconds(600))
        try save(window, page: "subagents", run: run)
        roster = try await gateway.subagents(sessionID: session.id)
        let active = roster.filter(\.status.active)
        guard let child = active.first(where: { $0.path.contains("review") }) ?? active.first else {
            throw ActivityFailure.noChild
        }
        print("PASS independent child and Loop controls, roster size \(roster.count)")
        dock.dismiss(.children)
        route.child = child
        let presenting = ContinuousClock.now + .seconds(15)
        while route.detail?.snapshot == nil, ContinuousClock.now < presenting {
            if route.detail?.timelineFailure != nil { throw ActivityFailure.noChild }
            try await Task.sleep(for: .milliseconds(100))
        }
        guard let detail = route.detail, detail.sessionID == child.id,
              let initial = detail.snapshot, initial.activeTurnID != nil else { throw ActivityFailure.noChild }
        try await Task.sleep(for: .milliseconds(400))
        try save(window, page: "subagent-live", run: run)
        var changed = false
        while ContinuousClock.now < deadline, let state = detail.snapshot, state.activeTurnID != nil {
            if !changed, state.lastEventID != initial.lastEventID, state.messages != initial.messages {
                changed = true
                try save(window, page: "subagent-progress", run: run)
            }
            try await Task.sleep(for: .milliseconds(180))
        }
        guard let final = detail.snapshot, final.activeTurnID == nil,
              final.lastEventID != initial.lastEventID, !final.completedTurnIDs.isEmpty,
              detail.timelineFailure == nil else { throw ActivityFailure.timeout }
        try await Task.sleep(for: .milliseconds(500))
        try save(window, page: "subagent", run: run)
        print("PASS shared child Session received SSE completion, partial text change \(changed)")
        route.child = nil
        while ContinuousClock.now < deadline {
            let state = try await gateway.snapshot(sessionID: session.id)
            if state.activeTurnID == nil { return }
            try await Task.sleep(for: .seconds(1))
        }
        throw ActivityFailure.timeout
    }
}
#endif
