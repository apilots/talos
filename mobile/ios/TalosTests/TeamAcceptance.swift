#if targetEnvironment(simulator)
import Foundation
import TalosModels
import TalosSDK
import XCTest

extension LiveConnectionsTests {
    /// Only called for the newly registered, empty Docker Computer in the public QA probe.
    func seedTeams(gateway: GatewayClient, node: String, directoryOnly: Bool = false) async throws {
        let initial = try await gateway.agentTeams()
        let original = try XCTUnwrap(initial.first(where: \.isDefault))
        let existing = try await gateway.agentMembers(teamID: nil)
        guard original.nodeID == node, initial.count == 1, existing.allSatisfy(\.system) else {
            throw ServiceError.invalidRequest
        }
        let models = try await gateway.models(provider: "kernel")
        let model = try XCTUnwrap(models.first { $0.provider == "deepseek" && $0.modelID == "deepseek-flash" })
        let studio = try await gateway.createAgentTeam(name: "产品研发", teamID: "team-studio")
        XCTAssertEqual(studio.nodeID, node)
        print("PASS Team directory and creation")
        func add(_ id: String, _ name: String, _ job: String, _ shape: String, _ color: String,
                 in team: AgentTeam) async throws -> AgentMember {
            let draft = AgentDraft(agentID: id, name: name, description: job,
                                   avatar: .preset(shape: shape, color: color), modelID: model.id,
                                   effort: model.defaultEffort)
            return try await gateway.createAgent(teamID: team.id, draft: draft)
        }
        let lead = try await add("milo", "Milo", "负责产品规划与任务分配", "orbit", "blue", in: studio)
        XCTAssertTrue(lead.isLeader)
        let nova = try await add("nova", "Nova", "负责界面设计与产品文案", "clover", "orange", in: studio)
        _ = try await add("echo", "Echo", "负责 iOS 开发与性能优化", "arch", "mint", in: studio)
        _ = try await add("kai", "Kai", "负责测试与质量保障", "petal", "lilac", in: studio)
        if directoryOnly { return }
        _ = try await add("iris", "Iris", "整理日常资料与待办", "orbit", "blue", in: original)
        let temp = try await add("review", "Review", "审查", "orbit", "blue", in: studio)
        let changed = try await gateway.updateAgent(temp, draft: AgentDraft(agentID: temp.id, name: "Review QA"))
        XCTAssertEqual(changed.name, "Review QA")
        try await gateway.moveAgent(changed, teamID: original.id, successor: nil)
        let moved = try await gateway.agentMember(agentID: temp.id)
        XCTAssertEqual(moved.teamID, original.id)
        try await gateway.deleteAgent(moved)
        let remaining = try await gateway.agentMembers(teamID: original.id)
        XCTAssertFalse(remaining.contains { $0.id == temp.id })
        print("PASS Member create, update, move and delete")
        try await gateway.handoffAgent(lead, successor: nova)
        let next = try await gateway.agentMember(agentID: nova.id)
        XCTAssertTrue(next.isLeader)
        try await gateway.handoffAgent(next, successor: gateway.agentMember(agentID: lead.id))
        let roster = try await gateway.agentMembers(teamID: studio.id)
        XCTAssertEqual(roster.filter(\.isLeader).map(\.id), [lead.id])
        XCTAssertEqual(roster.count, 4)
        print("PASS Leader handoff and restoration")
        let assignment = try await gateway.sendAgent(agentID: lead.id,
            text: "请创建一项独立的工作任务，检查登录页的两条提示「选择电脑」「连接中」是否清晰。只给一句建议，不使用工具、文件或网络。",
            requestID: UUID().uuidString.lowercased())
        let timeout = ContinuousClock.now.advanced(by: .seconds(50))
        var checkedWork = false
        repeat {
            try await Task.sleep(for: .seconds(2))
            let state = try await gateway.snapshot(sessionID: assignment.sessionID)
            if state.activeTurnID == nil, !state.completedTurnIDs.isEmpty {
                let tasks = try await gateway.agentWork(agentID: lead.id, cursor: nil)
                if let work = tasks.sessions.first {
                    let owner = try await gateway.agentWorkOwner(sessionID: work.id)
                    XCTAssertEqual(owner, lead.id)
                    let status = try await gateway.agentWorkSnapshot(sessionID: work.id)
                    XCTAssertTrue(status.messages.isEmpty)
                    checkedWork = true
                    print("PASS Bound work and redacted status")
                    break
                }
            }
        } while ContinuousClock.now < timeout
        guard checkedWork else { throw ServiceError.invalidResponse }
        // Work completion can start a reporting turn after the idle snapshot.
        let requestID = UUID().uuidString.lowercased()
        let availableBy = ContinuousClock.now.advanced(by: .seconds(30))
        let request: AgentAdmission
        while true {
            do {
                request = try await gateway.sendAgent(agentID: lead.id,
                    text: "请联系 Nova，让她为移动端登录页写一句简短的欢迎语，再把她的建议发给我。",
                    requestID: requestID)
                break
            } catch ServiceError.server(code: "activeTurnRunning") where ContinuousClock.now < availableBy {
                try await Task.sleep(for: .seconds(2))
            }
        }
        let session = request.sessionID
        XCTAssertEqual(session, assignment.sessionID)
        let deadline = ContinuousClock.now.advanced(by: .seconds(65))
        repeat {
            let snapshot = try await gateway.snapshot(sessionID: session)
            if let receipt = snapshot.agentReceipts.first(where: { $0.agentIDs.contains(nova.id) }),
               snapshot.activeTurnID == nil {
                let exchange = try await gateway.agentExchange(sessionID: session, requestID: receipt.requestID)
                if exchange.contains(where: { $0.sender == lead.id && $0.recipient == nova.id }),
                   exchange.contains(where: { $0.sender == nova.id && $0.recipient == lead.id }) {
                    _ = try await gateway.agentDelegations(sessionID: session)
                    print("PASS Agent exchange, both directions and activity")
                    return
                }
            }
            try await Task.sleep(for: .seconds(2))
        } while ContinuousClock.now < deadline
        throw ServiceError.invalidResponse
    }
}
#endif
