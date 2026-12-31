#if targetEnvironment(simulator)
@testable import AutomationFeature
@testable import ProjectsFeature
@testable import SessionsFeature
import SwiftUI
import TalosModels
import TalosSDK
@testable import WorkspaceFeature
import XCTest

extension LiveConnectionsTests {
    /// Read only. The isolated host already has a project folder and seeded daily memory.
    func workspaceProbe(scope: SessionScope, gateway: GatewayClient, run: String) async throws {
        let environment = ProcessInfo.processInfo.environment
        guard let node = environment["TALOS_IOS_PROBE_NODE"], UUID(uuidString: node) != nil,
              environment["TALOS_IOS_PROBE_RUN"] == run, UUID(uuidString: run) != nil else {
            throw ServiceError.forbidden
        }

        let home = try await gateway.directory(at: nil)
        XCTAssertFalse(home.path.isEmpty)
        let project = try await gateway.directory(at: "/tmp/home/Talos")
        XCTAssertFalse(project.path.isEmpty)
        try await render("project-folders", run: run) {
            NavigationStack { ProjectFolderBrowser(browser: gateway, choose: { _ in }) }
        }
        print("PASS W05 read Computer home and project directory")

        let page = try await gateway.memories(MemoryFilter(), cursor: nil)
        if let entry = page.entries.first {
            guard entry.nodeID == node else { throw ServiceError.forbidden }
            let day = try await gateway.dayMemory(for: entry)
            XCTAssertFalse(day.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            try await render("memory-day", run: run) { DayMemoryView(reader: gateway, entry: entry) }
            print("PASS F07 read source day on the owning Computer")
        } else if environment["TALOS_IOS_ACTIVITIES"] != "1" {
            XCTFail("Missing isolated day-memory fixture")
        }

        let jobs = try await gateway.maintenance()
        XCTAssertTrue(jobs.allSatisfy { $0.id.computer == node })
        try await render("maintenance", run: run) {
            NavigationStack {
                List {
                    MaintenanceView(service: gateway, computer: scope.computerName, ready: true)
                }
                .navigationTitle("内置任务")
            }
        }
        print("PASS J05 listed \(jobs.count) maintenance jobs without invoking controls")
    }
}
#endif
