import Foundation
import TalosModels
import Testing
@testable import SessionsFeature

private actor SwarmFixture: SwarmControlling {
    private(set) var ids: [UUID] = []
    var tasks: [SessionSwarm]
    let cancelled: SessionSwarm

    init() throws {
        func task(_ id: String, _ status: String) throws -> SessionSwarm {
            let data = #"""
            {"taskId":"\#(id)","revision":{"objectiveRevision":1,"planRevision":2},
             "objective":"Review","status":"\#(status)","plan":{"successCriteria":["Reviewed"],"costWarning":"Cost",
             "members":[{"memberId":"m","name":"Check","responsibility":"Review","role":"verifier","dependsOn":[]}]},
             "progress":[],"latestSeq":0}
            """#
            return try JSONDecoder().decode(SessionSwarm.self, from: Data(data.utf8))
        }
        tasks = try [task("running", "active"), task("review", "pendingConfirmation")]
        cancelled = try task("review", "cancelled")
    }

    func swarms(sessionID: String) async throws -> [SessionSwarm] {
        guard sessionID == "source" else { throw ServiceError.forbidden }
        return tasks
    }

    func swarmBoard(sessionID: String, taskID: String, before: UInt64?) async throws -> SwarmBoard {
        throw ServiceError.unavailable
    }

    func decideSwarm(sessionID: String, task: SessionSwarm, action: SessionSwarm.Action,
                     requestID: UUID) async throws -> SessionSwarm {
        ids.append(requestID)
        guard ids.count > 1 else { throw ServiceError.network }
        tasks[1] = cancelled
        return cancelled
    }
}

@MainActor
struct SwarmStoreTests {
    @Test func pendingFirstAndAmbiguousRetryIsBoundToRevision() async throws {
        let service = try SwarmFixture()
        let store = SwarmStore()
        await store.load(service, sessionID: "source")
        let pending = try #require(store.selected(nil))
        #expect(pending.id == "review")
        #expect(store.selected("running")?.status == .active)
        await store.decide(.cancel, task: pending, service: service, sessionID: "source")
        #expect(store.stale && store.failure == pending.id)
        await store.decide(.cancel, task: pending, service: service, sessionID: "source")
        #expect(await service.ids.count == 1)
        await store.load(service, sessionID: "source")
        await store.decide(.cancel, task: pending, service: service, sessionID: "source")
        #expect(store.selected(pending.id)?.status == .cancelled)
        #expect(!store.submitting && store.failure == nil)
        let ids = await service.ids
        #expect(ids.count == 2 && Set(ids).count == 1)
        await store.decide(.confirm, task: pending, service: service, sessionID: "source")
        #expect(await service.ids.count == 2)
    }

    @Test func deniedAndResetClearOldOwner() async throws {
        let service = try SwarmFixture()
        let store = SwarmStore()
        await store.load(service, sessionID: "source")
        let pending = try #require(store.selected(nil))
        await store.load(service, sessionID: "denied")
        #expect(store.tasks.isEmpty)
        store.reset()
        await store.decide(.cancel, task: pending, service: service, sessionID: "other")
        #expect(await service.ids.isEmpty)
    }
}
