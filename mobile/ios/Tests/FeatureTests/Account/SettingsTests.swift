@testable import AccountFeature
import Foundation
import TalosModels
import Testing

private actor SettingsFixture: ComputerSettingsServing {
    var policy = SessionMessageSendPolicy.queue
    var waiting: CheckedContinuation<WorkspaceIdentity, Never>?
    var started: Bool { waiting != nil }
    var failure: ServiceError?

    func fail(_ value: ServiceError?) { failure = value }
    func resume() {
        waiting?.resume(returning: .init(path: "old", content: "old"))
        waiting = nil
    }
    func profileUsage() async throws -> ProfileUsage { throw ServiceError.network }
    func sessionMessageSendPolicy() async throws -> SessionMessageSendPolicy {
        if let failure { throw failure }
        return policy
    }
    func updateMessagePolicy(_ value: SessionMessageSendPolicy, replacing previous: SessionMessageSendPolicy) async throws {
        if let failure { throw failure }
        policy = value
    }
    func workspaceIdentity() async throws -> WorkspaceIdentity {
        if let failure { throw failure }
        return await withCheckedContinuation { waiting = $0 }
    }
}

@MainActor
struct SettingsTests {
    let mac = Computer(id: "one", name: "Mac", available: true)

    @Test func hostWindowKeepsGapsAndHandlesLeapDayAndZero() throws {
        let profile = try ProfileUsage(asOf: "2024-03-01", daily: [
            .init(date: "2024-02-29", tokens: 0), .init(date: "2024-03-01", tokens: UInt32.max),
            .init(date: "2024-02-28", tokens: UInt32.max), .init(date: "2024-03-02", tokens: 100)
        ], models: [], cacheReads: 45)
        let days = UsageBucket.series(profile, weekly: false)
        #expect(days.count == 7)
        #expect(days[0].id == "2024-02-24")
        #expect(days[0].tokens == nil)
        #expect(days[5].tokens == 0)
        let weeks = UsageBucket.series(profile, weekly: true)
        #expect(weeks.count == 4)
        #expect(weeks[0].tokens == nil)
        #expect(weeks[3].partial)
        #expect(weeks[3].tokens == 2 * UInt64(UInt32.max))
        #expect(throws: ServiceError.invalidResponse) {
            try ProfileUsage(asOf: "2024-02-30", daily: [], models: [], cacheReads: nil)
        }
    }

    @Test func sharesRequireCompleteCountsAndAreIndependentOfDaySelection() {
        let a = ProfileUsage.Model(provider: "a", name: "A", tokens: .max)
        let b = ProfileUsage.Model(provider: "b", name: "B", tokens: .max)
        let zero = ProfileUsage.Model(provider: "z", name: "Z", tokens: 0)
        let missing = ProfileUsage.Model(provider: "n", name: "N", tokens: nil)
        #expect(ModelShares([a, zero, b])?.fractions == [0.5, 0, 0.5])
        #expect(ModelShares([zero]) == nil)
        #expect(ModelShares([a, missing]) == nil)
        #expect(ModelShares([]) == nil)
    }

    @Test func weekdayLabelsFollowTheComputerCalendar() {
        let day = UsageBucket([.init(date: "2026-12-27", tokens: 0)])
        #expect(day.dayLabel(locale: Locale(identifier: "zh-Hans")) == "日")
        #expect(day.dayLabel(locale: Locale(identifier: "en")) == "Sun")
    }

    @Test func delayedIdentityCannotCrossComputerAndDenialIsDistinct() async {
        let fixture = SettingsFixture()
        let store = SettingsStore(computer: mac) { _ in fixture }
        let oldRead = Task { await store.loadIdentity() }
        while await !fixture.started { await Task.yield() }
        store.select(.init(id: "two", name: "Mac", available: true))
        await fixture.fail(.forbidden)
        await store.loadIdentity()
        await fixture.resume()
        await oldRead.value
        guard case .denied = store.identity else { Issue.record("Stale identity"); return }
        await fixture.fail(.network)
        await store.loadIdentity()
        guard case .failed = store.identity else { Issue.record("Expected read failure"); return }
    }

    @Test func unconfirmedWritesRequireReadbackBeforeRetry() async {
        let fixture = SettingsFixture()
        let store = SettingsStore(computer: mac) { _ in fixture }
        await store.loadPolicy()
        await fixture.fail(.network)
        await store.update(.steer)
        #expect(store.unconfirmed)
        guard case .loaded(.queue) = store.policy else { Issue.record("Lost prior value"); return }
        await fixture.fail(nil)
        await store.update(.steer)
        #expect(await fixture.policy == .queue)
        await store.loadPolicy()
        await store.update(.steer)
        guard case .loaded(.steer) = store.policy else { Issue.record("Expected confirmed edit"); return }
        await fixture.fail(.forbidden)
        await store.update(.queue)
        guard case .denied = store.policy else { Issue.record("Expected permission denial"); return }
    }
}
