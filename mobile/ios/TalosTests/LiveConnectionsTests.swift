#if targetEnvironment(simulator)
@testable import AccountFeature
@testable import WorkspaceFeature
@testable import SessionStorage
import SubagentsFeature
@testable import ExecutionFeature
@testable import TalosUI
@testable import ProjectsFeature
@testable import AutomationFeature
@testable import ApprovalsFeature
import SwiftUI
@testable import SessionsFeature
import TalosModels
import TalosSDK
import XCTest
@testable import Talos

/// Runs only on a dedicated Simulator. The host approves the short-lived device
/// code via Cloud. No Cloud password or existing user session enters the test.
@MainActor
final class LiveConnectionsTests: XCTestCase {
    private enum Failure: Error {
        case login, directory, session, catalog, admission, execution, history, logout
    }

    /// The ordinary client clock and real Connections deadline must agree.
    func testLoginExpiry() async throws {
        guard ProcessInfo.processInfo.environment["TALOS_IOS_ACCEPTANCE"] == "expire" else {
            throw XCTSkip("Requires an isolated Simulator and a full login code lifetime")
        }
        let vault = KeychainVault(origin: try XCTUnwrap(URL(string: "https://\(UUID()).invalid")))
        let client = ConnectionClient(profile: .init(clientName: "Talos iOS", host: "cloud.talos.love"))
        let account = AccountCoordinator(service: client, vault: vault, clearDrafts: { _ in })
        account.signIn { _ in true }
        for _ in 0..<120 where account.phase == .connecting { try await Task.sleep(for: .milliseconds(250)) }
        let grant = try XCTUnwrap(account.attempt)
        XCTAssertEqual(account.phase, .waiting)
        print("D02 waiting for login deadline in \(Int(grant.expiresAt.timeIntervalSinceNow)) seconds")
        account.setForeground(false)
        try await Task.sleep(for: .seconds(max(0, grant.expiresAt.timeIntervalSinceNow) + 2))
        account.setForeground(true)
        for _ in 0..<80 where account.phase == .waiting { try await Task.sleep(for: .milliseconds(100)) }
        XCTAssertEqual(account.phase, .failure(.expired))
        XCTAssertNil(account.attempt)
        XCTAssertNil(try vault.read())
        try await render("d02-expired", run: "expiry") {
            AuthorizationView(account: account, serviceName: "connections.talos.love", open: { _ in false }, onLogout: {})
        }
        account.retry { _ in true }
        for _ in 0..<120 where account.phase == .connecting { try await Task.sleep(for: .milliseconds(250)) }
        XCTAssertEqual(account.phase, .waiting)
        XCTAssertNotEqual(account.attempt?.id, grant.id)
        account.cancelLogin()
        XCTAssertEqual(account.phase, .signedOut)
        print("PASS D02 real login expiration, foreground, retry and cancellation")
    }

    func testClearNavigationGrant() async throws {
        let env = ProcessInfo.processInfo.environment
        guard env["TALOS_IOS_ACCEPTANCE"] == "cleanup",
              let run = env["TALOS_IOS_PROBE_RUN"], UUID(uuidString: run) != nil else {
            throw XCTSkip("Only the dedicated UI test host can finish a navigation run")
        }
        let appVault = KeychainVault(origin: HTTPClient.production)
        let proof = KeychainVault(origin: try XCTUnwrap(URL(string: "https://\(run).invalid")))
        guard let issued = try proof.read() else { return }
        if try appVault.read() == issued { try appVault.clear() }
        let client = ConnectionClient(profile: .init(clientName: "Talos iOS", host: "cloud.talos.love"))
        do { try await client.logout(issued) } catch ServiceError.unauthorized {}
        try proof.clear()
    }

    private func waitForDirectory(_ account: AccountCoordinator) async throws {
        let deadline = ContinuousClock.now + .seconds(60)
        while ContinuousClock.now < deadline {
            switch account.phase {
            case .directory: return
            case .failure, .signedOut: throw Failure.login
            default: try await Task.sleep(for: .milliseconds(250))
            }
        }
        throw Failure.directory
    }

    func testIsolatedComputer() async throws {
        let env = ProcessInfo.processInfo.environment
        guard let node = env["TALOS_IOS_PROBE_NODE"], UUID(uuidString: node) != nil,
              let run = env["TALOS_IOS_PROBE_RUN"], UUID(uuidString: run) != nil else {
            throw XCTSkip("Requires the opt-in Simulator acceptance runner")
        }
        let defaults = UserDefaults.standard
        let prior = defaults.string(forKey: "talos.language")
        defaults.set("zh-Hans", forKey: "talos.language")
        defer { defaults.set(prior, forKey: "talos.language") }
        let handoff = URL.cachesDirectory.appending(path: run)
        let vault = KeychainVault(origin: try XCTUnwrap(URL(string: "https://\(run).invalid")))
        let client = ConnectionClient(profile: .init(clientName: "Talos iOS", host: "cloud.talos.love"))
        let account = AccountCoordinator(service: client, vault: vault, clearDrafts: { _ in })
        defer {
            if FileManager.default.fileExists(atPath: handoff.path) { try? FileManager.default.removeItem(at: handoff) }
            if !["navigation", "interaction", "teams", "team-scroll", "media", "artifacts", "swarm", "swarm-control", "automation-touch", "queue-touch", "timeline-touch"].contains(env["TALOS_IOS_ACCEPTANCE"] ?? "") { try? vault.clear() }
        }
        account.restore()
        guard account.phase == .signedOut else { throw Failure.login }
        try await render("login", run: run) {
            AuthorizationView(account: account, serviceName: "connections.talos.love", open: { _ in false }, onLogout: {})
        }
        account.signIn { url in
            guard url.scheme == "https", url.host == "cloud.talos.love",
                  let grant = account.attempt, grant.url == url else { return false }
            let payload = ["session_id": grant.id, "user_code": grant.userCode]
            do {
                try JSONEncoder().encode(payload).write(to: handoff, options: [.atomic, .completeFileProtection])
                return true
            } catch { return false }
        }
        do {
            try await waitForDirectory(account)
            guard let issued = account.credential, try vault.read() == issued else { throw Failure.login }
            account.restore()
            try await waitForDirectory(account)
            guard account.credential == issued,
                  let computer = account.computers.first(where: { $0.id == node && $0.available }),
                  computer.name == env["TALOS_IOS_COMPUTER"] else { throw Failure.directory }
            try await render("directory", run: run) {
                ComputerDirectory(account: account, serviceName: "connections.talos.love", onLogout: {})
            }
            account.select(computer)
            guard account.phase == .home, account.selected?.id == node else { throw Failure.directory }
            let gateway = client.gateway(for: computer, credential: issued)
            if env["TALOS_IOS_ACTIVITIES"] != "1" && env["TALOS_IOS_ACCEPTANCE", default: ""].isEmpty {
                do {
                    try await seedProbeMemory(gateway: gateway, computer: computer, userID: issued.account.id)
                    print("PASS isolated Memory write, search and detail")
                } catch {
                    XCTFail("Memory setup or readback failed: \(type(of: error))")
                }
            }
            if env["TALOS_IOS_ACTIVITIES"] != "1" && env["TALOS_IOS_ACCEPTANCE", default: ""].isEmpty {
                do {
                    let plugin = try await seedProbePlugin(gateway: gateway, computer: computer)
                    try await render("mcp", run: run) {
                        NavigationStack { PluginListView(service: gateway, computer: computer.name, kind: .mcp) }
                    }
                    try await render("mcp-detail", run: run) {
                        PluginDetail(service: gateway, entry: plugin, computer: computer.name, changed: {})
                    }
                    _ = try await gateway.setPluginEnabled(false, for: plugin)
                    print("PASS MCP metadata import, inspect, disable and enable")
                } catch {
                    XCTFail("Plugin probe failed: \(type(of: error))")
                }
            }
            if ["navigation", "interaction", "teams", "team-scroll", "media", "artifacts", "swarm", "swarm-control", "automation-touch", "queue-touch", "timeline-touch"].contains(env["TALOS_IOS_ACCEPTANCE"] ?? "") {
                guard computer.name.hasSuffix("Docker Touch") else { throw Failure.directory }
                if env["TALOS_IOS_ACCEPTANCE"] == "teams" {
                    try await seedTeams(gateway: gateway, node: node)
                }
                if ["team-scroll", "media", "artifacts", "swarm", "swarm-control", "automation-touch", "queue-touch", "timeline-touch"].contains(env["TALOS_IOS_ACCEPTANCE"] ?? "") {
                    try await exercise(gateway, computer: computer, run: run, userID: issued.account.id)
                }
                if env["TALOS_IOS_ACCEPTANCE"] == "interaction" {
                    let request = TurnSubmission(sessionID: UUID().uuidString.lowercased(),
                                                 requestID: UUID().uuidString.lowercased(),
                                                 text: "只回复「已准备好」。不要调用工具。", providerKind: "kernel")
                    let receipt = try await gateway.start(request)
                    guard receipt.status == .accepted || receipt.status == .pending else { throw Failure.admission }
                }
                let uiVault = KeychainVault(origin: HTTPClient.production)
                guard try uiVault.read() == nil else { throw Failure.login }
                // Only on a dedicated, empty Simulator. The host runs cleanup even on UI failure.
                try uiVault.save(issued)
                return
            }
            if let peer = env["TALOS_IOS_PEER"], !peer.isEmpty {
                guard let other = account.computers.first(where: { $0.id == peer && $0.available }),
                      other.id != node, UUID(uuidString: peer) != nil else { throw Failure.directory }
                let alternate = client.gateway(for: other, credential: issued)
                let epoch = account.sessionEpoch
                account.switchHost(other)
                guard account.selected == other, account.sessionEpoch != epoch else { throw Failure.directory }
                try await render("switcher-pair", run: run) {
                    ComputerPicker(computers: [computer, other], currentID: peer, choose: { _ in })
                }
                let initial = try await gateway.sessionMessageSendPolicy()
                let peerPolicy = try await alternate.sessionMessageSendPolicy()
                let changed: SessionMessageSendPolicy = initial == .queue ? .steer : .queue
                try await gateway.updateMessagePolicy(changed, replacing: initial)
                guard try await alternate.sessionMessageSendPolicy() == peerPolicy else { throw Failure.directory }
                try await gateway.updateMessagePolicy(initial, replacing: changed)
                account.switchHost(computer)
                guard account.selected == computer else { throw Failure.directory }
                print("PASS two registered Computers, independent settings update, readback and restoration")
            }
            try await exercise(gateway, computer: computer, run: run, userID: issued.account.id)
            if env["TALOS_IOS_CONTROLS"] != "1" && env["TALOS_IOS_ACCEPTANCE", default: ""].isEmpty {
                try await checkSettings(credential: issued, computer: computer, gateway: gateway, account: account, run: run)
            }
            if env["TALOS_IOS_ACTIVITIES"] != "1" && ["", "upload-check"].contains(env["TALOS_IOS_ACCEPTANCE", default: ""]) {
                try await checkDisconnect(account: account, computer: computer, handoff: handoff, run: run)
            }
            account.signOut()
            guard account.phase == .signedOut, try vault.read() == nil else { throw Failure.logout }
            for _ in 0..<20 {
                try await Task.sleep(for: .milliseconds(500))
                do { _ = try await client.verify(issued) }
                catch ServiceError.unauthorized { return }
            }
            throw Failure.logout
        } catch {
            if let credential = account.credential { try? await client.logout(credential) }
            else { account.cancelLogin() }
            throw error
        }
    }

    private func checkDisconnect(account: AccountCoordinator, computer: Computer, handoff: URL, run: String) async throws {
        UserDefaults.standard.set("zh-Hans", forKey: "talos.language")
        account.showDirectory()
        func refresh(until ready: () -> Bool) async throws {
            for _ in 0..<30 {
                try await Task.sleep(for: .seconds(1))
                if account.isRefreshing { continue }
                guard account.phase == .directory else { throw Failure.directory }
                if !account.directoryError && ready() { return }
                account.refresh()
            }
            throw Failure.directory
        }
        try Data().write(to: handoff.appendingPathExtension("offline"), options: .atomic)
        try await refresh { account.computers.contains { $0.id == computer.id && !$0.available } }
        let offline = try XCTUnwrap(account.computers.first { $0.id == computer.id })
        account.select(offline)
        guard account.selected == nil else { throw Failure.directory }
        try await render("offline", run: run) {
            ComputerDirectory(account: account, serviceName: "connections.talos.love", onLogout: {})
        }
        try await render("offline-help", run: run) {
            ComputerDirectory(account: account, serviceName: "connections.talos.love", help: .offline(offline), onLogout: {})
        }
        try Data().write(to: handoff.appendingPathExtension("unbind"), options: .atomic)
        try await refresh { !account.computers.contains { $0.id == computer.id } }
        if account.computers.isEmpty {
            try await render("empty", run: run) {
                ComputerDirectory(account: account, serviceName: "connections.talos.love", onLogout: {})
            }
        }
        print("PASS offline selection blocked and directory refreshed after removal")
    }

    private func exercise(_ gateway: GatewayClient, computer: Computer, run: String, userID: String) async throws {
        guard try await gateway.recent(cursor: nil).sessions.isEmpty else { throw Failure.session }
        let root = URL.cachesDirectory.appending(path: "drafts-" + run)
        let drafts = SessionDraftStore(userID: userID, computerID: computer.id, root: root)
        defer {
            try? SessionDraftStore.removeAll(userID: userID, root: root)
            if FileManager.default.fileExists(atPath: root.path) { try? FileManager.default.removeItem(at: root) }
        }
        let scope = SessionScope(service: gateway, drafts: drafts, computerName: computer.name,
                                 onUnauthorized: { XCTFail("Unexpected logout") },
                                 onUnavailable: { XCTFail("Computer unavailable") })
        let conversation = ConversationStore(scope: scope, session: nil)
        await conversation.loadCatalog()
        guard conversation.catalogFailure == nil, conversation.provider == "kernel",
              let model = conversation.models.first(where: {
                  $0.modelID == (ProcessInfo.processInfo.environment["TALOS_IOS_PROBE_MODEL"] ?? "deepseek-flash") &&
                  $0.provider == (ProcessInfo.processInfo.environment["TALOS_IOS_PROBE_PROVIDER"] ?? "deepseek")
              }) else { throw Failure.catalog }
        switch ProcessInfo.processInfo.environment["TALOS_IOS_ACCEPTANCE"] {
        case "team-model", "team-live", "team-scroll":
            let teams = try await gateway.agentTeams()
            guard teams.count == 1, let team = teams.first, team.isDefault,
                  (try await gateway.agentMembers(teamID: nil)).allSatisfy(\.system) else { throw Failure.directory }
            let member = try await gateway.createAgent(teamID: team.id, draft: AgentDraft(
                agentID: "nova", name: "Nova", description: "负责移动端界面检查",
                avatar: .preset(shape: "clover", color: "orange"), modelID: model.id, effort: model.defaultEffort))
            if ProcessInfo.processInfo.environment["TALOS_IOS_ACCEPTANCE"] == "team-scroll" {
                for text in ["请整理移动端的回归检查清单。", "最后一项要检查什么？"] {
                    let receipt = try await gateway.sendAgent(agentID: member.id, text: text, requestID: UUID().uuidString.lowercased())
                    let deadline = ContinuousClock.now + .seconds(35)
                    while try await !gateway.snapshot(sessionID: receipt.sessionID).completedTurnIDs.contains(receipt.turn.turnID) {
                        guard ContinuousClock.now < deadline else { throw Failure.execution }
                        try await Task.sleep(for: .milliseconds(250))
                    }
                }
                return
            }
            if ProcessInfo.processInfo.environment["TALOS_IOS_ACCEPTANCE"] == "team-live" {
                return try await checkTeamConversation(scope: scope, team: team, member: member, run: run)
            }
            let receipt = try await gateway.sendAgent(agentID: member.id, text: "请检查上次失败的任务",
                                                        requestID: UUID().uuidString.lowercased())
            let deadline = ContinuousClock.now + .seconds(45)
            while try await gateway.snapshot(sessionID: receipt.sessionID).completedTurnIDs.isEmpty {
                guard ContinuousClock.now < deadline else { throw Failure.execution }
                try await Task.sleep(for: .milliseconds(400))
            }
            let result = try await gateway.snapshot(sessionID: receipt.sessionID)
            XCTAssertTrue(result.turnFailures.values.contains(.invalidDecision))
            let current = try await gateway.agentMember(agentID: member.id)
            let chat = NavigationStack { TeamChatView(scope: scope, team: team, members: [current], member: current) }
            try await render("team-feedback", run: run) { chat.preferredColorScheme(.light) }
            for (scheme, name) in [(ColorScheme.light, "light"), (.dark, "dark")] {
                try await render("team-effort-" + name, run: run) {
                    chat.sheet(isPresented: .constant(true)) {
                        SessionPreferencesView(scope: scope, sessionID: receipt.sessionID, provider: "kernel", agentID: current.id)
                            .presentationDetents([.large]).presentationDragIndicator(.visible)
                            .preferredColorScheme(scheme)
                    }.preferredColorScheme(scheme)
                }
            }
            return
        case "steering":
            return try await checkSteering(scope: scope, gateway: gateway, model: model, run: run)
        case "queue-touch", "project-queue":
            let inProject = ProcessInfo.processInfo.environment["TALOS_IOS_ACCEPTANCE"] == "project-queue"
            let project: SessionProject?
            if inProject {
                let path = try await gateway.validateProjectDirectory("/tmp/home/Talos")
                project = try await gateway.createProject(name: "Talos", directory: path)
            } else {
                project = nil
            }
            let original = try await gateway.sessionMessageSendPolicy()
            if original != .queue { try await gateway.updateMessagePolicy(.queue, replacing: original) }
            guard try await gateway.sessionMessageSendPolicy() == .queue else { throw Failure.session }
            try await chatProbe(scope: scope, gateway: gateway, model: model, run: run,
                                leaveQueued: true, project: project, multiple: true)
            return
        case "upload-check":
            return try await checkAttachmentRecovery(scope: scope, gateway: gateway, run: run)
        case "member-work":
            try await seedTeams(gateway: gateway, node: computer.id, directoryOnly: true)
            try await verifyFirstAgentImage(gateway: gateway, scope: scope, run: run)
            return try await checkMemberWork(scope: scope, gateway: gateway, run: run)
        case "members":
            try await seedTeams(gateway: gateway, node: computer.id, directoryOnly: true)
            try await verifyAgentComposer(gateway: gateway, scope: scope, run: run)
            return try await checkMemberWork(scope: scope, gateway: gateway, run: run)
        case "timeline-touch": return try await prepareTimeline(gateway: gateway, model: model)
        case "artifacts": return try await checkMedia(scope: scope, gateway: gateway, model: model, run: run, artifacts: true)
        case "media": return try await checkMedia(scope: scope, gateway: gateway, model: model, run: run)
        case "automation-touch":
            try await checkAutomationControl(scope: scope, gateway: gateway, model: model, run: run, prepare: .loop)
            try await checkAutomationControl(scope: scope, gateway: gateway, model: model, run: run, prepare: .goal)
            return try await chatProbe(scope: scope, gateway: gateway, model: model, run: run, leaveQueued: true)
        case "commands":
            return try await checkAutomationControl(scope: scope, gateway: gateway, model: model, run: run, viaCommand: true)
        case "automation-control":
            try await checkAutomationControl(scope: scope, gateway: gateway, model: model, run: run)
            return try await chatProbe(scope: scope, gateway: gateway, model: model, run: run)
        case "swarm-control":
            return try await prepareSwarmControls(scope: scope, gateway: gateway, model: model, run: run)
        case "swarm": return try await checkSwarm(scope: scope, gateway: gateway, model: model, run: run)
        case "composer": return try await checkComposer(scope: scope, gateway: gateway, model: model, run: run)
        case "workspace": return try await checkWorkspace(scope: scope, gateway: gateway, model: model, run: run)
        case "execution": return try await checkExecution(scope: scope, gateway: gateway, model: model, run: run)
        default: break
        }
        if ProcessInfo.processInfo.environment["TALOS_IOS_ACTIVITIES"] == "1" {
            if ProcessInfo.processInfo.environment["TALOS_IOS_CONTROLS"] == "1" {
                try await controls(scope: scope, gateway: gateway, model: model, run: run)
                return
            }
            try await activities(scope: scope, gateway: gateway, model: model, run: run)
            let preview = try await gateway.uploadAttachment(filename: "review.md",
                data: Data("# Review\nCheck the mobile navigation spacing.".utf8), projectID: nil, progress: nil)
            try await render("files-preview", run: run) {
                FilePreviewSheet(scope: scope, projectID: nil, target: FilePreviewTarget(id: preview.id)) { _ in }
            }
            let previous = try await gateway.sessionMessageSendPolicy()
            try await gateway.updateMessagePolicy(.steer, replacing: previous)
            do {
                try await chatProbe(scope: scope, gateway: gateway, model: model, run: run)
            } catch {
                try await gateway.updateMessagePolicy(previous, replacing: .steer)
                throw error
            }
            try await gateway.updateMessagePolicy(previous, replacing: .steer)
            return
        }
        conversation.selectModel(model)
        conversation.setText("请用 Read 工具读取 /tmp/Talos/link.txt，只回复文件里的文字。")
        guard conversation.canSend else { throw Failure.admission }
        await conversation.send()
        guard conversation.actionFailure == nil else { throw Failure.admission }
        try await finishRead(conversation, gateway: gateway, run: run)
        guard let id = conversation.sessionID, let state = conversation.snapshot,
              state.activeTurnID == nil, state.completedTurnIDs.count == 1,
              state.executions.flatMap(\.steps).contains(where: {
                  $0.tool == "Read" && $0.state == .completed && $0.output?.contains("TALOS_OK") == true
              }),
              state.messages.contains(where: {
                  $0.role == .assistant && $0.text.trimmingCharacters(in: .whitespacesAndNewlines) == "TALOS_OK"
              }) else { throw Failure.execution }
        print("PASS Read tool result and ordinary response")
        let session = try await gateway.session(id: id)
        let recent = try await gateway.list(cursor: nil)
        guard session.projectID == nil, !session.hasActiveTurn,
              recent.sessions.contains(where: { $0.id == id }) else { throw Failure.history }
        let reopened = ConversationStore(scope: scope, session: session)
        await reopened.observe()
        guard reopened.snapshot?.completedTurnIDs == state.completedTurnIDs,
              reopened.snapshot?.executions == state.executions,
              reopened.snapshot?.messages == state.messages else { throw Failure.history }
        try await render("conversation", run: run) {
            NavigationStack { SessionConversationView(scope: scope, session: session) }
        }
        print("PASS reopened execution")
        let path = try await gateway.validateProjectDirectory("/tmp/home/Talos")
        print("PASS directory validation")
        let created = try await gateway.createProject(name: "Demo", directory: path)
        let project = try await gateway.renameProject(projectID: created.id, name: "Talos")
        print("PASS history, project validation, create, rename")
        _ = try await gateway.automation(sessionID: id)
        _ = try await gateway.automations(scope: .unfinished, cursor: nil)
        _ = try await gateway.subagents(sessionID: id)
        _ = try await gateway.agentDirectory()
        try await render("directory-agents", run: run) {
            NavigationStack {
                AgentTeamsHome(scope: scope, search: "")
            }
        }
        print("PASS automation, child and agent directory")
        _ = try await gateway.plugins()
        try await render("plugins", run: run) {
            NavigationStack { PluginListView(service: gateway, computer: computer.name) }
        }
        try await render("skills", run: run) {
            NavigationStack { PluginListView(service: gateway, computer: computer.name, kind: .skill) }
        }
        let skills = try await gateway.skills()
        if let skill = skills.first(where: { $0.name.lowercased() == "goal" }) ?? skills.first {
            _ = try await gateway.plugin(skill)
            try await render("skill", run: run) {
                PluginDetail(service: gateway, entry: skill, computer: computer.name, changed: {})
            }
        }
        print("PASS plugins and skills")
        let memories = try await gateway.memories(MemoryFilter(), cursor: nil)
        try await render("memory", run: run) {
            NavigationStack { MemoryListView(service: gateway, computer: computer.name) }
        }
        if let first = memories.entries.first {
            _ = try await gateway.memory(first)
            try await render("memory-entry", run: run) { MemoryDetail(service: gateway, entry: first) }
        }
        print("PASS memory")
        try await workspaceProbe(scope: scope, gateway: gateway, run: run)
        do {
            let preferences = try await gateway.sessionPreferences(sessionID: id, provider: "kernel")
            XCTAssertEqual(preferences.selected.id, model.id)
            if preferences.permissionModes.contains(.askForApproval) {
                let updated = try await gateway.updateSessionPreferences(.permission(.askForApproval),
                                                                         expected: preferences, confirmedAccess: false)
                XCTAssertEqual(updated.effectiveMode, .askForApproval)
            }
            try await render("preferences", run: run) {
                NavigationStack { SessionConversationView(scope: scope, session: session) }
                    .sheet(isPresented: .constant(true)) {
                        SessionPreferencesView(scope: scope, sessionID: id, provider: "kernel")
                    }
            }
            print("PASS Session preferences")
        } catch {
            XCTFail("Session preferences failed: \(type(of: error))")
        }
        let linked = ConversationStore(scope: scope, session: nil, project: project)
        await linked.loadCatalog()
        linked.selectModel(model)
        linked.setText("请用一句中文确认你已收到项目会话中的消息，无需调用工具。")
        do {
            let file = try await gateway.uploadAttachment(filename: "review.md",
                data: Data("# Review\nCheck the mobile navigation spacing.".utf8), projectID: project.id, progress: nil)
            let page = try await gateway.attachments(projectID: project.id, cursor: nil)
            let read = try await gateway.attachment(fileID: file.id, projectID: project.id)
            XCTAssertEqual(file, read)
            XCTAssertTrue(page.files.contains(file))
            try await probeFiles(scope: scope, project: project, file: file, run: run)
            if let compatible = model.supports(file) ? model : linked.models.first(where: { $0.supports(file) }) {
                linked.selectModel(compatible)
                try await render("files", run: run) {
                    NavigationStack { SessionConversationView(store: linked, lastActivity: .now) }
                }
                try await render("picker", run: run) {
                    NavigationStack { SessionConversationView(scope: scope, session: nil, project: project) }
                        .sheet(isPresented: .constant(true)) { SessionFilePicker(store: linked) }
                }
                linked.attach(file)
                guard linked.draft.attachments == [file], linked.canSend else { throw Failure.admission }
                try await render("staged", run: run) {
                    NavigationStack { SessionConversationView(scope: scope, session: nil, project: project) }
                }
                print("PASS Project attachment staged")
                if !model.supports(file) {
                    linked.removeAttachment(file)
                    linked.selectModel(model)
                } else {
                    print("PASS Project model supports file submission")
                }
            }
            print("PASS Project file upload, list and readback")
        } catch {
            if case .server(let code) = error as? ServiceError {
                XCTFail("Attachment probe failed with Gateway code \(code)")
            } else {
                XCTFail("Attachment probe failed: \(type(of: error))")
            }
        }
        guard linked.canSend else { throw Failure.catalog }
        await linked.send()
        guard linked.actionFailure == nil else { throw Failure.admission }
        await linked.observe()
        if linked.snapshot?.activeTurnID != nil { await linked.observe() }
        guard let linkedID = linked.sessionID, linked.snapshot?.completedTurnIDs.count == 1,
              linked.snapshot?.messages.contains(where: { $0.role == .assistant && !$0.text.isEmpty }) == true else { throw Failure.history }
        let linkedSession = try await gateway.session(id: linkedID)
        guard linkedSession.projectID == project.id else { throw Failure.history }
        try await capture(scope: scope, run: run, computer: computer,
                          linked: linkedSession, project: project)
    }

    // Only the file seeded inside this run's disposable container can be approved.
    private func finishRead(_ store: ConversationStore, gateway: GatewayClient, run: String) async throws {
        let deadline = ContinuousClock.now + .seconds(60)
        var responded = false
        while ContinuousClock.now < deadline {
            let revision = store.refreshID
            let observer = Task { await store.observe() }
            defer { observer.cancel() }
            while ContinuousClock.now < deadline {
                try await Task.sleep(for: .milliseconds(200))
                if store.refreshID != revision { break }
                if store.timelineFailure != nil {
                    _ = try await gateway.snapshot(sessionID: try XCTUnwrap(store.sessionID))
                    throw Failure.history
                }
                guard !store.syncing, let state = store.snapshot else { continue }
                if state.activeTurnID == nil && !state.completedTurnIDs.isEmpty { return }
                if let action = state.pendingAction, !responded {
                    guard case .sandbox("Read", _, .files(let paths, false), _) = action.request,
                          paths == ["/tmp/Talos/link.txt"], action.allows(.decision(.allowOnce)) else {
                        throw Failure.admission
                    }
                    let list = SessionListStore(scope: store.scope)
                    await list.reload()
                    list.filter = .waiting
                    XCTAssertTrue(list.results.contains { $0.id == action.sessionID })
                    list.filter = .active
                    XCTAssertFalse(list.results.contains { $0.id == action.sessionID })
                    print("PASS pending input takes precedence over running")
                    let summary = try await gateway.session(id: action.sessionID)
                    try await render("approval", run: run) {
                        NavigationStack { SessionConversationView(scope: store.scope, session: summary) }
                    }
                    await store.respond(to: action, with: .decision(.allowOnce))
                    if let error = store.approval.error { throw error }
                    guard store.refreshID != revision else { throw Failure.admission }
                    print("PASS approval submitted")
                    responded = true
                    break
                }
            }
        }
        throw Failure.execution
    }

    private func capture(scope: SessionScope, run: String, computer: Computer,
                         linked: SessionSummary, project: SessionProject) async throws {
        let list = SessionListStore(scope: scope)
        await list.loadProjects()
        guard list.projects.contains(where: { $0.id == project.id }) else { throw Failure.history }
        await list.reload()
        list.filter = .ordinary
        XCTAssertFalse(list.results.contains { $0.id == linked.id })
        list.filter = .projects
        XCTAssertTrue(list.results.contains { $0.id == linked.id })
        list.filter = .recent
        list.search = "TALOS_OK"
        list.searchMessages()
        let limit = ContinuousClock.now + .seconds(18)
        while list.searchingMessages, ContinuousClock.now < limit {
            try await Task.sleep(for: .milliseconds(100))
        }
        guard list.searched, list.searchFailure == nil, list.results.contains(where: { $0.projectID == nil })
        else { throw Failure.history }
        list.search = ""
        let draft = ConversationStore(scope: scope, session: nil)
        let scoped = try XCTUnwrap(draft.switching(to: project))
        XCTAssertEqual(scoped.projectID, project.id)
        try await render("project-scope", run: run) {
            ConversationScopePicker(store: scoped) { _ in }
        }
        print("PASS scoped filters, explicit message search and project draft switch")
        for mode in [AutomationMode.goal, .loop] {
            let chat = ConversationStore(scope: scope, session: nil, initialMode: mode)
            XCTAssertEqual(chat.draft.mode, mode)
            try await render("create-" + mode.rawValue, run: run) {
                NavigationStack { SessionConversationView(scope: scope, session: nil, initialMode: mode) }
            }
            chat.selectMode(nil)
            chat.flush()
        }
        try await render("workspace", run: run) {
            WorkspaceTools { _ in }
        }
        try await render("switcher", run: run) {
            ComputerPicker(computers: [computer], currentID: computer.id, choose: { _ in })
        }
        try await render("projects", run: run) {
            NavigationStack {
                ProjectDirectory(store: list.projectStore) { project in
                    ProjectSessions(scope: scope, project: project)
                }
            }
        }
        try await render("project-add", run: run) {
            ProjectEditor(store: list.projectStore, project: nil, onSaved: {})
        }
        try await render("project-editor", run: run) {
            ProjectEditor(store: list.projectStore, project: project, onSaved: {})
        }
        try await render("project-detail", run: run) {
            NavigationStack { ProjectSessions(scope: scope, project: project) }
        }
        try await render("automation", run: run) {
            NavigationStack {
                AutomationList(service: scope.service, ready: true, computer: computer.name) { _ in EmptyView() }
            }
        }
        try await render("home", run: run) {
            SessionHomeView(service: scope.service, drafts: scope.drafts, displayName: computer.name,
                            initials: "QA", onSelectComputer: {}, onAccount: {},
                            onUnauthorized: scope.onUnauthorized, onUnavailable: scope.onUnavailable)
        }
        try await render("new", run: run) {
            NavigationStack { SessionConversationView(scope: scope, session: nil) }
        }
        let fresh = ConversationStore(scope: scope, session: nil)
        await fresh.loadCatalog()
        try await render("model", run: run) {
            NavigationStack { SessionConversationView(scope: scope, session: nil) }
                .sheet(isPresented: .constant(true)) { SessionModelSheet(store: fresh) }
        }
        if let model = fresh.models.first(where: { !$0.efforts.isEmpty }) {
            fresh.selectModel(model)
            try await render("reasoning", run: run) {
                NavigationStack { SessionConversationView(scope: scope, session: nil) }
                    .sheet(isPresented: .constant(true)) { SessionModelSheet(store: fresh) }
            }
        }
        try await render("project", run: run) {
            NavigationStack { SessionConversationView(scope: scope, session: linked, project: project) }
        }
        try await render("language", run: run) { NavigationStack { LanguageSettingsView() } }
        UserDefaults.standard.set("en", forKey: "talos.language")
        try await render("language-en", run: run) { NavigationStack { LanguageSettingsView() } }
        try await render("new-en", run: run) {
            NavigationStack { SessionConversationView(scope: scope, session: nil) }
        }
    }

    // Uses an isolated Computer with a delayed Primary reply. Keep the same
    // window and observation tasks alive for both screenshots.
    private func checkTeamConversation(scope: SessionScope, team: AgentTeam, member: AgentMember, run: String) async throws {
        let id = try XCTUnwrap(member.conversationSessionID)
        let context = TeamChatContext(scope: scope, team: team, members: [member], member: member)
        let session = SessionSummary(id: id, title: member.name, lastActivity: .now,
                                     hasActiveTurn: false, providerKind: member.providerKind)
        let store = ConversationStore(scope: scope, session: session, primaryAgentID: member.id)
        store.prepareFirstContact()
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let previous = scene.keyWindow
        let window = UIWindow(windowScene: scene)
        let thread = NavigationStack { TeamThread(context: context, store: store, active: true, established: false) }
        window.rootViewController = UIHostingController(rootView: thread.talosLanguage()
            .environment(\.scenePhase, .active).preferredColorScheme(.light))
        window.makeKeyAndVisible()
        defer { window.isHidden = true; previous?.makeKey() }
        try await Task.sleep(for: .seconds(1))
        let prompt = "请帮我检查一下移动端的布局。"
        store.setText(prompt)
        await store.send()
        let deadline = ContinuousClock.now + .seconds(45)
        while store.snapshot?.activeTurnID == nil {
            guard ContinuousClock.now < deadline, store.timelineFailure == nil,
                  store.actionFailure == nil else { throw Failure.execution }
            try await Task.sleep(for: .milliseconds(150))
        }
        try await Task.sleep(for: .milliseconds(500))
        XCTAssertEqual(store.replyProgress, .thinking)
        XCTAssertEqual((store.snapshot?.messages.filter { $0.role == .user && $0.text == prompt }.count ?? 0)
                       + (store.outgoingText == prompt ? 1 : 0), 1)
        try save(window, page: "team-thinking", run: run)
        while store.snapshot?.completedTurnIDs.isEmpty != false {
            guard ContinuousClock.now < deadline, store.timelineFailure == nil else { throw Failure.execution }
            try await Task.sleep(for: .milliseconds(150))
        }
        try await Task.sleep(for: .milliseconds(500))
        XCTAssertNil(store.outgoingText)
        XCTAssertNil(store.replyProgress)
        XCTAssertEqual(store.snapshot?.messages.filter { $0.role == .user && $0.text == prompt }.count, 1)
        XCTAssertTrue(store.snapshot?.messages.contains { $0.role == .assistant && !$0.text.isEmpty } == true)
        try save(window, page: "team-replied", run: run)

        // Submit outside the view model, like a second client. Only the
        // foreground subscription can discover this new turn while idle.
        let service = try XCTUnwrap(context.service)
        let second = try await service.sendAgent(agentID: member.id, text: "再帮我检查一次。", requestID: UUID().uuidString.lowercased())
        let limit = ContinuousClock.now + .seconds(40)
        while store.snapshot?.completedTurnIDs.contains(second.turn.turnID) != true {
            guard ContinuousClock.now < limit, store.timelineFailure == nil else { throw Failure.execution }
            try await Task.sleep(for: .milliseconds(200))
        }
        XCTAssertEqual(store.snapshot?.messages.filter { $0.role == .user }.count, 2)
        XCTAssertNil(store.replyProgress)
        try await Task.sleep(for: .milliseconds(400))
        try save(window, page: "team-incoming", run: run)
    }

    func render<Content: View>(_ page: String, run: String, @ViewBuilder content: () -> Content) async throws {
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        let previous = scene.keyWindow
        // This auxiliary UIWindow is outside SwiftUI's WindowGroup. Supply
        // the foreground environment that the application scene normally owns.
        window.rootViewController = UIHostingController(rootView: content().talosLanguage().environment(\.scenePhase, .active))
        window.makeKeyAndVisible()
        defer {
            window.isHidden = true
            previous?.makeKey()
        }
        let details = ["conversation", "project", "approval", "project-detail", "preferences", "scheduled",
                       "goal", "loop", "goal-resumed", "job-paused", "j02-source", "j02-source-loop", "chat-queue", "chat-locked", "chat-scope", "files-browser"]
        let delay = page.hasPrefix("media-") ? 10 : (page.hasPrefix("team-") || page.hasPrefix("a0")) ? 6 :
            (page.hasPrefix("queue-") || page.hasPrefix("automation-") || page == "chat-queue-recalled") ? 6 : page.hasPrefix("swarm-") ? 5 : ["files-preview", "composer-r11-preview"].contains(page) ? 8 :
            (details.contains(page) || page.hasPrefix("composer-r11-") ? 4 : 2)
        try await Task.sleep(for: .seconds(delay))
        try save(window, page: page, run: run)
    }

    func save(_ window: UIWindow, page: String, run: String) throws {
        let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
            XCTAssertTrue(window.drawHierarchy(in: window.bounds, afterScreenUpdates: true), "Capture failed for \(page)")
        }
        try XCTUnwrap(image.pngData()).write(to: URL.cachesDirectory.appending(path: run + "-" + page + ".png"),
                                              options: .atomic)
    }
}

#endif
