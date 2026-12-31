#if targetEnvironment(simulator)
@testable import ApprovalsFeature
@testable import SessionsFeature
import SwiftUI
import TalosModels
import TalosSDK
import XCTest

extension LiveConnectionsTests {
    /// Run after the member composer on the isolated QA Computer.
    func checkMemberWork(scope: SessionScope, gateway: GatewayClient, run: String) async throws {
        let teams = try await gateway.agentTeams()
        let team = try XCTUnwrap(teams.first { $0.id == "team-studio" })
        let roster = try await gateway.agentMembers(teamID: team.id)
        let member = try XCTUnwrap(roster.first { $0.id == "milo" })
        let primary = try XCTUnwrap(member.conversationSessionID)
        let context = TeamChatContext(scope: scope, team: team, members: roster, member: member)
        guard try await context.verify(sessionID: primary) != nil else { throw ServiceError.invalidRequest }
        try await checkMemberLibrary(context, gateway, primary, run)
        try await checkMemberRoutine(context, gateway, primary, run)
        let assignment = try await gateway.sendAgent(agentID: member.id, text: """
            请务必创建一项独立的工作任务（assign），标题为「核对登录页文案」，不要委派给其他成员。
            任务目标：必须调用 Read 工具读取 /tmp/Talos/link.txt 一次。若被拒绝或取消，只回答「已停止」，不要重试。
            任务结束后只汇报结果，不要创建其他任务。
            """, requestID: UUID().uuidString.lowercased())
        guard assignment.sessionID == primary else { throw ServiceError.invalidResponse }
        let deadline = ContinuousClock.now.advanced(by: .seconds(90))
        repeat {
            let branches = try await gateway.agentDelegations(sessionID: primary)
            if let id = branches.flatMap(\.waitingSessionIDs).first {
                let owner = try await context.workOwner(sessionID: id)
                let work = TeamWorkStore(context: owner, sessionID: id)
                await work.update()
                let action = try XCTUnwrap(work.approval.current)
                guard action.sessionID == id, work.waiting, action.allows(.decision(.deny)) else {
                    throw ServiceError.invalidResponse
                }
                let observer = TeamWorkStore(context: owner, sessionID: id)
                await observer.update()
                XCTAssertEqual(observer.approval.current, action)
                XCTAssertTrue(observer.waiting)
                try await render("a08-delegated", run: run) {
                    NavigationStack { TeamChatWork(context: owner) }
                }
                try await render("a08-approval", run: run) {
                    NavigationStack { TeamChatWorkDetail(context: owner, sessionID: id, summary: work.summary) }
                }
                await work.respond(to: action, with: .decision(.deny))
                XCTAssertNil(work.approval.error)
                XCTAssertTrue(work.approval.acknowledged)
                let settlement = ContinuousClock.now.advanced(by: .seconds(65))
                repeat {
                    try await Task.sleep(for: .seconds(2))
                    await work.update()
                    let current = try await gateway.agentDelegations(sessionID: primary)
                    if work.running == false, work.approval.current == nil, current.isEmpty {
                        await observer.update()
                        guard observer.running == false, !observer.waiting, observer.approval.current == nil,
                              observer.summary?.hasActiveTurn == false else { throw ServiceError.invalidResponse }
                        let revision = observer.revision
                        await observer.respond(to: action, with: .decision(.deny))
                        XCTAssertEqual(observer.revision, revision)
                        XCTAssertFalse(observer.approval.acknowledged)
                        try await render("a08-settled", run: run) {
                            NavigationStack { TeamChatWorkDetail(context: owner, sessionID: id, summary: work.summary) }
                        }
                        print("PASS A08 Work denied, delegation cleared, second observer dropped stale action")
                        return
                    }
                } while ContinuousClock.now < settlement
                throw ServiceError.invalidResponse
            }
            if branches.isEmpty {
                let snapshot = try await gateway.snapshot(sessionID: primary)
                if snapshot.activeTurnID == nil, snapshot.completedTurnIDs.contains(assignment.turn.turnID) { break }
            }
            try await Task.sleep(for: .seconds(2))
        } while ContinuousClock.now < deadline
        XCTFail("A08 no delegated approval was observed")
    }

    private func checkMemberLibrary(_ context: TeamChatContext, _ gateway: GatewayClient,
                                    _ primary: String, _ run: String) async throws {
        let unrelated = try await gateway.uploadAttachment(filename: "personal-note.md",
            data: Data("# Unrelated personal file".utf8), projectID: nil)
        let library = TeamLibraryStore(context: context)
        await library.reload()
        XCTAssertNil(library.failure)
        XCTAssertFalse(library.files.contains { $0.id == unrelated.id })
        do {
            _ = try await gateway.agentFiles(agentID: "nova", sessionID: primary, cursor: nil)
            XCTFail("Unexpected member binding")
        } catch ServiceError.forbidden {}
        try await render("a09-library", run: run) {
            NavigationStack { TeamChatLibrary(context: context, established: true) }
        }
        if let file = library.files.first {
            let verified = try await gateway.attachment(fileID: file.id, projectID: file.projectID)
            XCTAssertEqual(verified, file)
            print("PASS A09 member file readback and unrelated file excluded")
        } else {
            print("PARTIAL A09 no member attachment available for readback")
        }
    }

    private func checkMemberRoutine(_ context: TeamChatContext, _ gateway: GatewayClient,
                                    _ primary: String, _ run: String) async throws {
        let initial = try await gateway.automation(sessionID: primary)
        guard initial.activeTasks.isEmpty else { throw ServiceError.invalidRequest }
        let prompt = "每小时整理一次登录页反馈，汇总需要团队确认的文案。"
        _ = try await gateway.api.automationExecute(.init(
            action: .loop(action: .create(prompt: prompt, schedule: .fixedInterval(minutes: 60))), sessionId: primary))
        let state = try await gateway.automation(sessionID: primary)
        let loop = try XCTUnwrap(state.loops.first { $0.prompt == prompt && $0.status == .active })
        do {
            try await render("a09-routines", run: run) {
                NavigationStack { TeamChatRoutines(context: context, established: true) }
            }
        } catch {
            _ = try await gateway.executeAutomation(sessionID: primary, action: .stopLoop(loop.id))
            throw error
        }
        _ = try await gateway.executeAutomation(sessionID: primary, action: .stopLoop(loop.id))
        let settled = try await gateway.automation(sessionID: primary)
        XCTAssertTrue(settled.activeTasks.isEmpty)
        print("PASS A09 Primary Loop created, read back, stopped and rechecked")
    }
}
#endif
