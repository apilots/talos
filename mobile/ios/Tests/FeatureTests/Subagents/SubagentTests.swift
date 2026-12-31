import TalosModels
import Foundation
@testable import SubagentsFeature
import Testing

private actor ReadOnlyService: SubagentServing {
    private(set) var reads: [String] = []
    let child = SessionChild(id: "id", path: "/root/review", status: .completed, statusAt: .distantPast)
    nonisolated let complete: Bool

    init(complete: Bool) { self.complete = complete }

    func subagents(sessionID: String) async throws -> [SessionChild] {
        guard sessionID == "primary" else { throw ServiceError.forbidden }
        return [child, .init(id: "other", path: "/root/runner", status: .waitingUserAction, statusAt: .distantPast)]
    }

    func snapshot(sessionID: String) async throws -> SessionSnapshot {
        reads.append(sessionID)
        return .init(messages: [], activeTurnID: "task", lastEventID: "offset")
    }

    nonisolated func updates(sessionID: String, after: String?) -> AsyncThrowingStream<SessionSnapshot, Error> {
        AsyncThrowingStream { events in
            if complete && sessionID == "id" && after == "offset" {
                events.yield(SessionSnapshot(messages: [], completedTurnIDs: ["task"]))
            }
            events.finish()
        }
    }
}

@MainActor
struct SubagentTests {
    @Test func groupsPrioritizeLiveChildrenAndKeepServerOrderWithinEachStatus() {
        let statuses: [SessionChild.Status] = [.failed, .running, .completed, .running, .interrupted, .waitingUserAction]
        let children = statuses.enumerated().map { index, status in
            SessionChild(id: String(index), path: "/root/review", status: status, statusAt: .distantPast)
        }
        let groups = SubagentGroup.ordered(children)
        #expect(groups.map(\.id) == [.running, .waitingUserAction, .completed, .failed, .interrupted])
        #expect(groups.first?.children.map(\.id) == ["1", "3"])
        #expect(SubagentGroup.ordered([]).isEmpty)
    }

    @Test func childRosterDoesNotFetchTranscriptsBeforeSelection() async throws {
        let service = ReadOnlyService(complete: true)
        let group = SubagentStore(service: service, sessionID: "primary")
        await group.reload()
        #expect(group.active == 1)
        #expect(group.children.first?.id == "id")
        #expect(await service.reads.isEmpty)
    }
}
