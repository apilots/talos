import AgentsFeature
import Foundation
import TalosModels
import Testing
@testable import SessionsFeature

extension TeamChatTests {
    @Test(arguments: [true, false])
    func teamAdmissionAndIdleEOFRemainConnected(sending: Bool) async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let fixture = TeamListFixture(snapshot: .init(messages: [], completedTurnIDs: ["previous"]))
        let chat = newChat(fixture)
        if sending {
            chat.setText("Review")
            await chat.send()
        }
        let task = Task { await chat.observe(keepListening: true) }
        defer { task.cancel() }
        try await waitForUpdate { chat.snapshot?.completedTurnIDs.last == "previous" }
        #expect(chat.primaryActivity(TeamProgress()) == (sending ? .thinking : .idle))
        #expect(!chat.reconnecting)
        #expect(chat.timelineFailure == nil)
    }

    @Test(arguments: [ServiceError.network, .unavailable])
    func teamRetriesOnlyWhileRecovering(error: ServiceError) async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let fixture = TeamListFixture(snapshot: .init(messages: [], activeTurnID: "turn"))
        let chat = newChat(fixture)
        let dropped = Task { await chat.observe(keepListening: true) }
        defer { dropped.cancel() }
        try await waitForUpdate { chat.reconnecting }
        #expect(chat.primaryActivity(TeamProgress()) == .retrying)
        chat.refresh()
        #expect(!chat.reconnecting)
        dropped.cancel()
        await dropped.value

        await fixture.setError(error)
        let offline = Task { await chat.observe(keepListening: true) }
        defer { offline.cancel() }
        try await waitForUpdate { chat.reconnecting }
        offline.cancel()
        await offline.value
        #expect(!chat.reconnecting)

        await fixture.setError(.forbidden)
        await chat.observe(keepListening: true)
        #expect(chat.timelineFailure != nil)
        #expect(chat.primaryActivity(TeamProgress()) != .retrying)
    }

    @Test func delegationReadsSurviveNetworkLossAndCannotUndoCancellation() async {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = TeamListFixture()
        let context = context(service)
        let state = TeamDelegations()
        let item = AgentDelegation(id: "branch", requestID: "request", agentID: "peer", queued: false,
                                   waitingSessionIDs: ["work"])
        #expect(state.pollDelay(keepPolling: false) == nil)
        #expect(state.pollDelay(keepPolling: true) == .seconds(5))
        let before = state.revision
        let snapshot = AgentDelegationSnapshot(items: [item])
        #expect(state.receive(.success(snapshot), in: context, revision: before))
        #expect(state.pollDelay(keepPolling: false) == .seconds(2))
        #expect(state.receive(.failure(ServiceError.network), in: context, revision: before))
        #expect(state.receive(.failure(ServiceError.unavailable), in: context, revision: before))
        #expect(state.failure != nil)
        #expect(state.pollDelay(keepPolling: false) == .seconds(5))
        #expect(state.progress.items == [item])
        #expect(state.progress.members["peer"] == .waiting)
        await state.cancel(.branch(item), in: context)
        #expect(await service.cancelled == ["branch"])
        #expect(await service.interruptions.isEmpty)
        #expect(state.cancelling == nil)
        #expect(state.failure == nil)
        #expect(!state.receive(.success(snapshot), in: context, revision: before))
        #expect(!state.receive(.failure(ServiceError.forbidden), in: context, revision: before))
        #expect(state.progress.items.isEmpty)
        #expect(state.failure == nil)
        #expect(state.receive(.success(snapshot), in: context, revision: state.revision))
        let other = AgentDelegation(id: "b", requestID: "other", agentID: "peer", queued: false)
        let sibling = AgentDelegation(id: "agent_560_1", requestID: "request", agentID: "peer", queued: false)
        #expect(sibling.distinguishingID(in: [other, sibling]) == nil)
        #expect(sibling.distinguishingID(in: [item, sibling]) == "560_1")
        let queued = AgentDelegation(id: "c", requestID: "request", agentID: "lead", queued: true)
        state.progress.apply(.init(items: [item, other, queued]), primary: "lead")
        #expect(state.progress.requests(including: ["request", "unassigned"]).map(\.id) == ["unassigned", "request", "other"])
        #expect(state.progress.requests(including: []).first?.branches == [item, queued])
        await state.cancel(.request("request"), in: context)
        #expect(state.progress.items.isEmpty)
        await state.cancel(.request("request"), in: context)
        let stops = await service.interruptions
        #expect(stops.count == 1)
        #expect(stops.first?.0 == "primary-lead" && stops.first?.1 == "request")
        for error in [ServiceError.network, .unavailable, .server(code: "resourceNotFound")] {
            await service.setError(error)
            await state.cancel(.request("unassigned"), in: context, open: ["unassigned"])
            #expect(await service.interruptions.last?.1 == "unassigned")
            #expect(state.stopFailure != nil && state.cancelling == nil)
            #expect(state.progress.result != .completed)
            await service.setError(nil)
            await state.cancel(.request("next"), in: context, open: ["next"])
            #expect(await service.interruptions.last?.1 == "next")
            #expect(state.stopFailure == nil && state.cancelling == nil)
        }
        #expect(await service.cancelled == ["branch"])
        #expect(state.receive(.success(snapshot), in: context, revision: state.revision))
        #expect(!state.receive(.failure(ServiceError.forbidden), in: context, revision: state.revision))
        #expect(state.progress.items.isEmpty)
        #expect(state.failure != nil)
    }
}
