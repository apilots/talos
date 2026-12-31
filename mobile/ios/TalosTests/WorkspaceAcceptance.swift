#if targetEnvironment(simulator)
import AccountFeature
import AgentsFeature
@testable import ProjectsFeature
@testable import SessionsFeature
import SwiftUI
import TalosModels
import TalosSDK
@testable import WorkspaceFeature
import XCTest

extension LiveConnectionsTests {
    func checkWorkspace(scope: SessionScope, gateway: GatewayClient, model: SessionModel, run: String) async throws {
        let env = ProcessInfo.processInfo.environment
        guard let node = env["TALOS_IOS_PROBE_NODE"], UUID(uuidString: node) != nil,
              env["TALOS_IOS_PROBE_RUN"] == run, UUID(uuidString: run) != nil, node != run,
              scope.computerName == env["TALOS_IOS_COMPUTER"] else { throw ServiceError.forbidden }
        do {
            // Only seed a fresh project directory on the explicitly bound Computer.
            guard try await gateway.api.projectList(.init(nodeId: .value(node))).projects.isEmpty else {
                throw ServiceError.invalidRequest
            }
            try await verifyProjects(scope: scope, model: model, run: run)
        } catch {
            print("PARTIAL H04 expected an empty isolated project directory: \(type(of: error))")
            print("PARTIAL W06 project fixtures unavailable")
        }

        do {
            var agents = try await gateway.agentDirectory()
            if agents.isEmpty {
                // Seed only a disabled definition on the disposable Computer. No chat or turn.
                let id = "ios-reviewer"
                let created = try await gateway.api.agentCreate(.init(
                    agentRef: .init(agentId: id, nodeId: node), avatar: .preset(color: .blue, shape: .orbit),
                    description: "Directory acceptance fixture", enabled: false,
                    modelSelection: .value(.init(modelRef: .init(id: model.modelID, provider: model.provider))),
                    name: "Reviewer", providerKind: .kernel
                ))
                agents = try await gateway.agentDirectory()
                guard created.summary.agentRef.nodeId == node, created.summary.agentRef.agentId == id,
                      agents.contains(where: { $0.id == id && !$0.enabled }) else { throw ServiceError.invalidResponse }
            }
            print("CHECK W07 directory count \(agents.count)")
            let teams = try await gateway.agentTeams()
            guard let team = teams.first(where: { $0.isDefault && $0.nodeID == node }) else {
                throw ServiceError.invalidResponse
            }
            let roster = try await gateway.agentMembers(teamID: team.id)
            XCTAssertTrue(roster.allSatisfy { $0.teamID == team.id && $0.nodeID == node })
            try await render("workspace-agents", run: run) {
                NavigationStack { AgentTeamsHome(scope: scope, search: "") }
            }
            let returned = try await gateway.agentDirectory()
            print("CHECK W07 returned count \(returned.count)")
            guard !agents.isEmpty, Set(agents.map(\.id)) == Set(returned.map(\.id)) else {
                throw ServiceError.invalidResponse
            }
            print("PASS W07 scoped directory retained \(agents.count) agents after reading the Team roster")
        } catch {
            print("PARTIAL W07 directory empty, unsupported or changed: \(type(of: error))")
        }
        do {
            try await verifyPlugin(node: node, gateway: gateway, computer: scope.computerName, run: run)
        } catch {
            print("PARTIAL F03 local fixture or state check failed: \(type(of: error))")
        }
    }

    private func verifyProjects(scope: SessionScope, model: SessionModel, run: String) async throws {
        let home = SessionListStore(scope: scope)
        let directory = home.projectStore
        await directory.load()
        let names = ["Atlas", "Beacon", "Cedar", "Delta"]
        for name in names {
            guard await directory.save(project: nil, name: name, directory: "/tmp/home/Talos/" + name) else { break }
        }
        await directory.load()
        try await render("workspace-shortcuts", run: run) {
            SessionHomeView(service: scope.service, drafts: scope.drafts, displayName: scope.computerName,
                            initials: "T", onSelectComputer: {}, onAccount: {},
                            onUnauthorized: scope.onUnauthorized, onUnavailable: scope.onUnavailable)
        }
        try await render("workspace-projects", run: run) {
            NavigationStack {
                ProjectDirectory(store: directory) { project in
                    ProjectSessions(scope: scope, project: project)
                }
            }
        }
        if directory.shortcuts.count == 3 && Set(names).isSubset(of: directory.matches("").map(\.name)) {
            print("PASS H04 three shortcuts and full directory with four distinct projects")
        } else {
            print("PARTIAL H04 missing project fixtures")
        }

        if let delta = directory.projects.first(where: { $0.name == "Delta" && $0.available }) {
            do {
                try await verifyAccess(delta, scope: scope, model: model, run: run)
                print("PASS W06 blocked rename and draft submission while missing, recovered same project ID")
            } catch {
                print("PARTIAL W06 directory transition or draft check failed: \(type(of: error))")
            }
        } else { print("PARTIAL W06 unavailable project fixture") }
    }

    private func verifyAccess(_ initial: SessionProject, scope: SessionScope,
                              model: SessionModel, run: String) async throws {
        let page = SessionListStore(scope: scope, project: initial)
        func waitForAccess(_ available: Bool) async throws -> SessionProject {
            for _ in 0..<12 {
                try await Task.sleep(for: .milliseconds(500))
                await page.projectStore.load()
                let row = page.projectStore.projects.first(where: { $0.id == initial.id })
                print("CHECK W06 expected \(available), current \(String(describing: row?.available)), ready \(page.projectStore.canEdit)")
                if page.projectStore.canEdit, let row, row.available == available, page.project == row { return row }
            }
            throw ServiceError.invalidResponse
        }
        func canCompose(_ project: SessionProject) async -> Bool {
            let draft = ConversationStore(scope: scope, session: nil, project: project)
            await draft.loadCatalog()
            draft.selectModel(model)
            draft.setText("Review Delta")
            print("CHECK W06 project available \(project.available), can send \(draft.canSend)")
            return draft.canSend
        }

        let handoff = URL.cachesDirectory.appending(path: run)
        func signal(_ step: String) throws {
            try Data().write(to: handoff.appendingPathExtension(step), options: .atomic)
            print("FIXTURE W06 \(step)")
        }
        try signal("hide")
        do {
            let hidden = try await waitForAccess(false)
            guard !(await page.projectStore.save(project: hidden, name: "Blocked", directory: "")),
                  !(await canCompose(hidden)) else { throw ServiceError.invalidResponse }
            try await render("workspace-project-readonly", run: run) {
                NavigationStack { ProjectSessions(scope: scope, project: hidden) }
            }
        } catch {
            try signal("restore")
            throw error
        }
        try signal("restore")
        let restored = try await waitForAccess(true)
        guard restored.name == initial.name, await canCompose(restored) else { throw ServiceError.invalidResponse }
        try await render("workspace-project-recovered", run: run) {
            NavigationStack { ProjectSessions(scope: scope, project: restored) }
        }
    }

    private func verifyPlugin(node: String, gateway: GatewayClient, computer: String, run: String) async throws {
        // The runner creates one local Markdown file, with no commands or network endpoints.
        let catalog = try await gateway.api.pluginSourceAdd(.init(
            nodeId: .value(node), refresh: true, source: .local_folder(path: "/tmp/ios-review", sparse_paths: ["skills"])
        ))
        guard catalog.plugins.count == 1, let candidate = catalog.plugins.first, candidate.kind == .skill,
              candidate.metadata.name == "ios-review", case .not_installed = candidate.status else {
            throw ServiceError.invalidResponse
        }
        let read = try await gateway.api.pluginRead(.init(nodeId: .value(node), plugin_id: candidate.id))
        guard read.documents.contains(where: { $0.contents.contains("Read-only documentation.") }) else {
            throw ServiceError.invalidResponse
        }
        let install = try await gateway.api.pluginInstall(.init(
            conflict_policy: .reject, enable: .value(true), nodeId: .value(node), target: .plugin(plugin_id: candidate.id)
        )).install
        guard install.plugin_id == candidate.id, install.kind == .skill, install.enabled,
              let entry = try await gateway.plugins().first(where: { $0.id == candidate.id }),
              entry.nodeID == node, entry.kind == .plugin, entry.canToggle, entry.enabled == true else {
            throw ServiceError.invalidResponse
        }
        try await render("workspace-plugins", run: run) {
            NavigationStack { PluginListView(service: gateway, computer: computer) }
        }
        let disabled = try await gateway.setPluginEnabled(false, for: entry)
        guard disabled.enabled == false else { throw ServiceError.invalidResponse }
        try await render("workspace-plugin-disabled", run: run) {
            PluginDetail(service: gateway, entry: disabled, computer: computer, changed: {})
        }
        let foreign = WorkspacePlugin(nodeID: run, userID: run, id: entry.id, kind: .plugin, name: entry.name,
                                      summary: entry.summary, enabled: false, installID: install.id)
        let detail = WorkspaceLoad<WorkspacePlugin>()
        await detail.load { disabled }
        await detail.load(keepingValue: true) { try await gateway.setPluginEnabled(true, for: foreign) }
        guard detail.failure == .forbidden, detail.value == nil,
              try await gateway.plugin(disabled).enabled == false else { throw ServiceError.invalidResponse }
        try await render("workspace-plugin-denied", run: run) {
            PluginDetail(service: gateway, entry: foreign, computer: computer, changed: {})
        }
        let enabled = try await gateway.setPluginEnabled(true, for: disabled)
        guard enabled.enabled == true, try await gateway.plugins().contains(entry) else {
            throw ServiceError.invalidResponse
        }
        try await render("workspace-plugin-enabled", run: run) {
            PluginDetail(service: gateway, entry: enabled, computer: computer, changed: {})
        }
        print("PARTIAL F03 verified regular plugin toggle, SDK ownership denial and readback, no server-side denial")
    }
}
#endif
