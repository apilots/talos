import Foundation
import TalosModels
import Testing
@testable import AutomationFeature

private actor JobService: MaintenanceServing {
    let job: MaintenanceJob
    var calls = 0
    init(_ job: MaintenanceJob) { self.job = job }
    func maintenance() async throws -> [MaintenanceJob] { [job] }
    func controlMaintenance(_ job: MaintenanceJob, action: MaintenanceJob.Action) async throws -> MaintenanceJob {
        calls += 1
        throw ServiceError.network
    }
}

@MainActor
struct MaintenanceTests {
    private func job(_ owner: String, paused: Bool = false, running: Bool = false) -> MaintenanceJob {
        MaintenanceJob(id: .init(computer: owner, instance: "one", kind: "job"),
                       name: "Test", schedule: "0 * * * *", zone: "UTC", paused: paused, running: running,
                       next: nil, last: nil, succeeded: nil, actions: [.pause, .resume, .runOnce])
    }

    @Test func onlyServerAllowedAndApplicableActionsCanRun() async {
        #expect(job("mac", paused: true, running: true).actions == [.resume])
        let current = job("mac")
        let service = JobService(current)
        let store = MaintenanceStore(service: service)
        await store.load()
        await store.submit(.resume, for: current)
        await store.submit(.pause, for: job("other"))
        #expect(await service.calls == 0)
        await store.submit(.pause, for: current)
        #expect(store.failure != nil)
        #expect(store.jobs.isEmpty)
        await store.submit(.pause, for: current)
        #expect(await service.calls == 1)
    }
}
