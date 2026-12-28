#if targetEnvironment(simulator)
import SwiftUI
@testable import SessionStorage
@testable import SessionsFeature
@testable import TalosUI
import TalosModels
import TalosSDK
import XCTest

extension LiveConnectionsTests {
    func prepareSwarmControls(scope: SessionScope, gateway: GatewayClient, model: SessionModel, run: String) async throws {
        let chat = ConversationStore(scope: scope, session: nil)
        await chat.loadCatalog()
        chat.selectModel(model)
        chat.setText("为移动端登录页写一句简短的欢迎语。")
        await chat.send()
        let id = try XCTUnwrap(chat.sessionID ?? chat.draft.pending?.sessionID)
        let deadline = ContinuousClock.now + .seconds(70)
        while try await gateway.snapshot(sessionID: id).completedTurnIDs.isEmpty {
            guard ContinuousClock.now < deadline else { throw ServiceError.invalidResponse }
            try await Task.sleep(for: .seconds(1))
        }
        func prepare(_ objective: String) async throws -> SessionSwarm {
            let task = try await gateway.api.swarmStart(.init(clientRequestId: UUID().uuidString.lowercased(),
                objective: objective, sessionId: id))
            let tasks = try await gateway.swarms(sessionID: id)
            let current = try XCTUnwrap(tasks.first(where: { $0.id == task.taskId }))
            XCTAssertEqual(current.status, .pendingConfirmation)
            return current
        }
        let first = try await prepare("复核注册流程。")
        let cancelled = try await gateway.decideSwarm(sessionID: id, task: first, action: .cancel, requestID: UUID())
        XCTAssertEqual(cancelled.status, .cancelled)
        let draft = try await prepare("检查登录页的欢迎语，分别给出适合新用户和老用户的文案与改进理由。")
        var plan = draft.plan
        let descriptions = ["为登录页设计 30 组欢迎语和按钮文案，给出具体的适用场景和改进理由，严格按要求返回 JSON。", "复核每条建议是否简洁、清楚，适合小屏幕。", "按新用户和老用户整理最终建议。"]
        for index in plan.members.indices {
            let role = plan.members[index].role
            plan.members[index].responsibility = descriptions[role == .worker ? 0 : role == .verifier ? 1 : 2]
        }
        plan.successCriteria = ["每条文案不超过 20 个字。", "区分首次登录和再次登录。"]
        let saved = try await gateway.decideSwarm(sessionID: id, task: draft, action: .edit(plan), requestID: UUID())
        XCTAssertEqual(saved.plan, plan)
        XCTAssertNotEqual(saved.revision, draft.revision)
        let reread = try await gateway.swarms(sessionID: id)
        XCTAssertTrue(reread.contains { $0.id == draft.id && $0.plan == plan && $0.status == .pendingConfirmation })
        let session = try await gateway.session(id: id)
        let dock = ActivityDock()
        dock.selected = .swarm
        try await render("swarm-actions", run: run) {
            NavigationStack { SessionConversationView(scope: scope, session: session, dock: dock) }
        }
        print("PASS cancelled pending plan, edited another and reloaded its new revision")
    }

    func checkSwarm(scope: SessionScope, gateway: GatewayClient, model: SessionModel, run: String) async throws {
        let chat = ConversationStore(scope: scope, session: nil)
        await chat.loadCatalog()
        chat.selectModel(model)
        chat.setText("请为手机端的登录按钮推荐一个四字中文标题。只回复标题。")
        await chat.send()
        let id = try XCTUnwrap(chat.sessionID ?? chat.draft.pending?.sessionID)
        let deadline = ContinuousClock.now + .seconds(60)
        while try await gateway.snapshot(sessionID: id).activeTurnID != nil {
            guard ContinuousClock.now < deadline else { throw ServiceError.invalidResponse }
            try await Task.sleep(for: .seconds(1))
        }
        let session = try await gateway.session(id: id)
        let initial = try await gateway.api.swarmList(.init(sessionId: id))
        guard initial.enabled, initial.tasks.isEmpty else { throw ServiceError.invalidResponse }
        print("PASS eligible ordinary Session, no existing Swarm")
        let task = try await gateway.api.swarmStart(.init(clientRequestId: UUID().uuidString.lowercased(),
            objective: "为手机端「连接电脑」写一条中文引导语，限 20 字。用简短中文填写 evidence，严格遵守成员 JSON 格式，不使用工具。",
            sessionId: id))
        let pending = try await gateway.swarms(sessionID: id)
        XCTAssertEqual(pending.first?.status, .pendingConfirmation)
        XCTAssertEqual(pending.first?.id, task.taskId)
        try await render("swarm-pill", run: run) {
            NavigationStack { SessionConversationView(scope: scope, session: session) }
        }
        _ = try await gateway.api.swarmDecide(.init(decision: .init(action: .confirm,
            clientRequestId: UUID().uuidString.lowercased(), expectedRevision: task.revision, taskId: task.taskId),
            sessionId: id))
        let dock = ActivityDock()
        dock.selected = .swarm
        try await render("swarm-progress", run: run) {
            NavigationStack { SessionConversationView(scope: scope, session: session, dock: dock) }
        }
        let until = ContinuousClock.now + .seconds(125)
        while ContinuousClock.now < until {
            let tasks = try await gateway.swarms(sessionID: id)
            let item = try XCTUnwrap(tasks.first { $0.id == task.taskId })
            if !item.status.isLive {
                print("Swarm final state", item.status, "posts", item.latestSeq)
                XCTAssertEqual(item.status, .completed)
                XCTAssertEqual(item.progress.count, item.plan.members.count)
                let board = try await gateway.swarmBoard(sessionID: id, taskID: task.taskId, before: nil)
                let last = try XCTUnwrap(board.posts.last)
                let older = try await gateway.swarmBoard(sessionID: id, taskID: task.taskId, before: last.seq)
                XCTAssertFalse(older.posts.isEmpty)
                XCTAssertEqual(older.posts.map(\.seq), board.posts.dropLast().map(\.seq))
                let boardDock = ActivityDock()
                boardDock.selected = .swarm
                boardDock.swarmBoardTaskID = item.id
                try await render("swarm-board", run: run) {
                    NavigationStack { SessionConversationView(scope: scope, session: session, dock: boardDock) }
                }
                // Leave a pending plan to test tapping the live pill on relaunch.
                _ = try await gateway.api.swarmStart(.init(clientRequestId: UUID().uuidString.lowercased(),
                    objective: "检查电脑离线提示是否清晰。", sessionId: id))
                print("PASS Swarm owner board, cursor, member status")
                return
            }
            try await Task.sleep(for: .seconds(2))
        }
        throw ServiceError.invalidResponse
    }
}
#endif
