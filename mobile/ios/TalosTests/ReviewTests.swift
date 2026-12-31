#if targetEnvironment(simulator)
@testable import ApprovalsFeature
import AutomationFeature
@testable import ExecutionFeature
import SubagentsFeature
import SwiftUI
import TalosModels
@testable import SessionStorage
import TalosSDK
@testable import TalosUI
import XCTest
@testable import AccountFeature
@testable import SessionsFeature

@MainActor
private final class ReviewVault: CredentialVault {
    var saved: Credential?
    var locked = false
    func read() throws -> Credential? {
        if locked { throw ServiceError.unavailable }
        return saved
    }
    func save(_ credential: Credential) throws {}
    func clear() throws {}
}

@MainActor
private final class ReviewConnection: ConnectionService {
    var result: LoginResult = .denied
    var hosts: [Computer] = []
    var offline = false
    func checkService() async throws { if offline { throw ServiceError.network } }
    func startLogin() async throws -> LoginAttempt {
        LoginAttempt(id: "review", url: URL(string: "https://example.invalid")!, userCode: "TEST",
                     expiresAt: .now.addingTimeInterval(60), interval: 1)
    }
    func pollLogin(id: String) async throws -> LoginResult { result }
    func cancelLogin(id: String) async throws {}
    func verify(_ credential: Credential) async throws -> Credential { credential }
    func computers(_ credential: Credential) async throws -> [Computer] { hosts }
    func logout(_ credential: Credential) async throws {}
}

private struct ReviewSettings: ComputerSettingsServing {
    func profileUsage() async throws -> ProfileUsage {
        let totals: [UInt32] = [8240, 12600, 6280, 18920, 14260, 21640, 12380]
        let days = totals.enumerated().map { ProfileUsage.Day(date: "2026-12-\(21 + $0.offset)", tokens: $0.element) }
        return try ProfileUsage(asOf: "2026-12-27", daily: days,
            models: [.init(provider: "OpenAI", name: "GPT-5", tokens: 68768),
                     .init(provider: "Anthropic", name: "Claude Sonnet", tokens: 25552)], cacheReads: 29239)
    }
    func sessionMessageSendPolicy() async throws -> SessionMessageSendPolicy { .queue }
    func updateMessagePolicy(_ value: SessionMessageSendPolicy, replacing previous: SessionMessageSendPolicy) async throws {}
    func workspaceIdentity() async throws -> WorkspaceIdentity { .init(path: "AGENTS.md", content: nil) }
}

/// Component review with synthetic inputs only. No network requests or real accounts.
@MainActor
final class ReviewTests: XCTestCase {
    private let computer = "MacBook Pro"
    private let command = "pnpm exec playwright test navigation.spec.ts --project=mobile"

    func testSessionActivityRows() async throws {
        let running = SessionSummary(id: "build", title: "Review Android build", lastActivity: .now,
                                     hasActiveTurn: true, providerKind: "kernel")
        let idle = SessionSummary(id: "docs", title: "Update documentation", lastActivity: .now,
                                  hasActiveTurn: false, providerKind: "kernel")
        for english in [true, false] {
            try await render("session-activity", english: english) {
                ForEach([SessionListRow.Style.compact, .project, .search], id: \.self) { style in
                    SessionListRow(session: running, project: nil, style: style, waiting: false)
                    SessionListRow(session: idle, project: nil, style: style, waiting: false)
                }
                SessionListRow(session: running, project: nil, style: .project, waiting: true)
            }
        }
    }

    func testPrimaryHandoffAndReturn() async throws {
        let agent = AgentMember(id: "lead", nodeID: "mac", userID: "review", name: "小云", teamID: "studio",
            isLeader: true, providerKind: "kernel", enabled: true, available: true, system: false,
            avatar: .preset(shape: "orbit", color: "blue"))
        let root = URL.cachesDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let gateway = GatewayClient(http: HTTPClient(origin: try XCTUnwrap(URL(string: "https://example.invalid"))),
                                    token: "", userID: agent.userID, nodeID: agent.nodeID)
        let drafts = SessionDraftStore(userID: agent.userID, computerID: agent.nodeID, root: root)
        let scope = SessionScope(service: gateway, drafts: drafts, computerName: computer, onUnauthorized: {}, onUnavailable: {})
        let context = TeamChatContext(scope: scope, team: .init(id: "studio", nodeID: "mac", name: "Studio", isDefault: false),
                                      members: [agent], member: agent)
        let store = ConversationStore(scope: scope, session: nil, primaryAgentID: agent.id)
        let snapshot = SessionSnapshot(messages: [
            .init(id: "first", role: .user, text: "核对今天的订单，上午 18 单，下午 24 单。", turnID: "order"),
            .init(id: "second", role: .user, text: "怎么称呼你？", turnID: "chat")
        ], completedTurnIDs: ["order", "chat", "return"], agentReceipts: [
            .init(id: "ack", turnID: "order", requestID: "a", kind: "handoff", agentIDs: [],
                  text: "我正在核对两批订单，稍后把合计发到这里。"),
            .init(id: "direct", turnID: "chat", requestID: "b", kind: "reply", agentIDs: [], text: "叫我小云就好。"),
            .init(id: "result", turnID: "return", requestID: "a", kind: "reply", agentIDs: [],
                  text: "核对完成。上午 18 单，下午 24 单，今天共 **42 单**。")
        ])
        try await render("primary", english: false) {
            VStack(alignment: .leading, spacing: 18) {
                TeamChatTranscript(context: context, store: store, snapshot: snapshot, preview: .constant(nil))
            }
        }
    }

    func testAgentExchange() async throws {
        func member(_ id: String, shape: String, color: String) -> AgentMember {
            AgentMember(id: id, nodeID: "review", userID: "review", name: id, teamID: "studio",
                        isLeader: id == "Milo", providerKind: "kernel", enabled: true, available: true,
                        system: false, avatar: .preset(shape: shape, color: color))
        }
        let milo = member("Milo", shape: "orbit", color: "blue")
        let nova = member("Nova", shape: "clover", color: "orange")
        for english in [false, true] {
            let messages: [(AgentMember, String)] = [
                (milo, english ? "Can you draft a welcome line for the mobile sign-in page?" : "帮我给手机端登录页写一句欢迎语，简短一点。"),
                (nova, english ? "Welcome back. Pick up where you left off." : "欢迎回来，接着上次的进度继续吧。"),
                (milo, english ? "What if this is their first visit?" : "如果是第一次登录呢？"),
                (nova, english ? "Welcome to Talos." : "欢迎使用 Talos。"),
                (nova, english ? "We can put the next step right below it." : "下面再加一行提示，引导用户选择电脑。")
            ]
            let values = messages.map { AgentExchangeMessage(sender: $0.0.id,
                recipient: $0.0.id == milo.id ? nova.id : milo.id, text: $0.1) }
            let lines = ExchangeLine.transcript(values, source: milo.id, peer: nova.id)
            try await render("exchange", english: english, fullScreen: true) {
                NavigationStack(path: .constant(["exchange"])) {
                    Color.clear.navigationDestination(for: String.self) { _ in
                        TeamExchangePage(source: milo, peer: nova, peerID: nova.id,
                                         team: english ? "Product" : "产品研发", computer: self.computer,
                                         date: .now, lines: lines, retry: {}) { _ in EmptyView() }
                    }
                }
            }
        }
    }

    func testAccountPages() async throws {
        let service = ReviewConnection()
        let vault = ReviewVault()
        let computer = Computer(id: "review", name: "MacBook Pro", available: true)
        service.hosts = [computer, .init(id: "studio", name: "Mac Studio", available: true)]
        vault.saved = Credential(account: Account(id: "review", username: "Xu Jiang"), token: "review")
        let account = AccountCoordinator(service: service, vault: vault, clearDrafts: { _ in })
        account.restore()
        for _ in 0..<50 where account.phase != .directory { try await Task.sleep(for: .milliseconds(10)) }
        account.select(computer)
        XCTAssertTrue(account.sessionReady)
        let prefs = UserDefaults.standard
        let prior = prefs.object(forKey: AppLanguage.storageKey)
        let theme = prefs.object(forKey: PhoneAppearance.storageKey)
        defer {
            prefs.set(prior, forKey: AppLanguage.storageKey)
            prefs.set(theme, forKey: PhoneAppearance.storageKey)
        }
        for english in [false, true] {
            prefs.set(english ? "en" : "zh-Hans", forKey: AppLanguage.storageKey)
            prefs.set(english ? "light" : "dark", forKey: PhoneAppearance.storageKey)
            let store = SettingsStore(computer: computer) { _ in ReviewSettings() }
            await store.loadUsage()
            await store.loadPolicy()
            for page in ["profile", "usage", "settings"] {
                try await render(page, english: english, fullScreen: true) {
                    NavigationStack(path: .constant(page == "profile" ? [String]() : [page])) {
                        ProfileView(account: account, serviceName: "connections.talos.love",
                                    computer: computer) { _ in ReviewSettings() }
                            .navigationDestination(for: String.self) { destination in
                                if destination == "usage" {
                                    UsageView(account: account, store: store)
                                } else {
                                    SettingsView(account: account, serviceName: "connections.talos.love", store: store)
                                }
                            }
                    }
                }
            }
        }
    }

    func testRecoveryAndCompactLayouts() async throws {
        let service = ReviewConnection()
        let vault = ReviewVault()
        let account = AccountCoordinator(service: service, vault: vault, clearDrafts: { _ in }, wait: { _ in })
        let authorization = AuthorizationView(account: account, serviceName: "connections.talos.love",
                                              open: { _ in false }, onLogout: {})
        for (name, failure) in [("denied", AccountCoordinator.Failure.denied), ("expired", .expired), ("service", .service)] {
            service.result = failure == .expired ? .expired : .denied
            service.offline = failure == .service
            account.signIn { _ in true }
            for _ in 0..<30 where account.phase != .failure(failure) {
                try await Task.sleep(for: .milliseconds(20))
            }
            XCTAssertEqual(account.phase, .failure(failure))
            try await render("auth-" + name, english: false, fullScreen: true) { authorization }
        }
        vault.locked = true
        account.restore()
        XCTAssertEqual(account.phase, .failure(.storage))
        try await render("auth-locked", english: false, fullScreen: true) { authorization }
        vault.locked = false
        account.retry { _ in false }
        XCTAssertEqual(account.phase, .signedOut)
        try await render("large-type", english: true, fullScreen: true) {
            WorkspaceTools { _ in }.environment(\.dynamicTypeSize, .accessibility1)
                .frame(width: 320)
        }
    }

    func testSessionProviderHeaders() async throws {
        let names = ["kernel": "Talos", "codex": "Codex", "claude": "Claude Code",
                     "antigravity": "Antigravity", "pi": "Pi"]
        for english in [false, true] {
            let reply = SessionMessage(id: "answer", role: .assistant,
                                       text: english ? "No build errors found." : "构建日志中没有发现错误。")
            try await render("providers", english: english) {
                VStack(alignment: .leading, spacing: 24) {
                    ForEach(["kernel", "codex", "claude", "antigravity", "pi"], id: \.self) { id in
                        Transcript(snapshot: .init(messages: [reply]), author: names[id] ?? id,
                                   providerID: id) { _ in EmptyView() }
                    }
                }.frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }

    func testCompactReplyFooter() async throws {
        for english in [false, true] {
            let answer = SessionMessage(id: "answer", role: .assistant,
                text: "### Result\n\n- **Command:** `sleep 6 && echo READY`\n- **Exit code:** `0`\n- **Output:** `READY`\n- **Elapsed:** ~6.0 seconds",
                turnID: "turn", isFinalAnswer: true, isLastFinalAnswer: true, completedAt: .now,
                metrics: .init(outputTokens: 144, totalTokens: 33100, modelRounds: 2, toolCalls: 1, durationMS: 8210))
            let snapshot = SessionSnapshot(messages: [
                .init(id: "request", role: .user, text: "Run the command and summarize the result.", turnID: "turn"),
                answer
            ], completedTurnIDs: ["turn"], executions: [
                .init(turnID: "turn", state: .completed, steps: [.init(id: "command", tool: "Bash", state: .completed)])
            ], processTimings: ["turn": .init(durationMS: 8210)])
            try await render("footer", english: english) {
                VStack(alignment: .leading, spacing: 12) {
                    Transcript(snapshot: snapshot, fork: { _ in })
                }.frame(maxWidth: english ? 288 : 362)
            }
        }
    }

    func testProcessHeaders() async throws {
        let fixtures: [(TurnProcessTiming.Outcome, Bool, Bool, UInt64)] = [
            (.worked, true, false, 6_000), (.worked, true, true, 34_000),
            (.worked, false, false, 62_000), (.failed, false, false, 8_000),
            (.interrupted, false, false, 15_500), (.stopped, false, false, 4_200)
        ]
        for english in [false, true] {
            try await render("process", english: english) {
                VStack(alignment: .leading, spacing: 12) {
                    ForEach(fixtures.indices, id: \.self) { index in
                        let (outcome, live, paused, duration) = fixtures[index]
                        let timing = TurnProcessTiming(durationMS: duration, outcome: outcome)
                        let item = TranscriptItem.execution(TurnExecution(
                            turnID: "turn", state: live ? .running : .completed, steps: [], hasReasoning: true))
                        let state = SessionSnapshot(messages: [], activeTurnID: live ? "turn" : nil,
                                                    completedTurnIDs: live ? [] : ["turn"], processTimings: ["turn": timing])
                        if case .activity(let activity) = TurnActivityRow.rows([item], snapshot: state).first {
                            TurnActivityView(activity: activity, paused: paused) { _ in EmptyView() }
                        }
                    }
                }
            }
        }
    }

    func testCompactReplies() async throws {
        let sample = """
        ## 登录检查

        只需在电脑上完成一次绑定，手机会记住**上次选择的电脑**。

        1. 在电脑上打开 Talos。
        2. 确认两端使用相同账号。

        > 电脑休眠时，请先唤醒再重试。

        ### 查看状态

        读取 `status`，确认连接已恢复。

        ```swift
        if computer.available {
            connect(to: computer)
        }
        ```
        """
        for english in [false, true] {
            try await render("markdown", english: english) {
                conversation(prompt: "手机怎么连接电脑？", reply: sample)
            }
        }
        let answer = """
        | 场景 | 步骤 | 预期 |
        | --- | --- | --- |
        | 验证码登录 | 1. 输入手机号<br>2. 获取验证码<br>3. 提交有效验证码 | 登录成功，进入电脑列表。 |
        | 电脑离线 | 1. 断开电脑网络<br>2. 刷新设备 | 保留设备名称，提供重新检查入口。 |
        """
        try await render("reply-table", english: false) {
            conversation(prompt: "列出两个登录流程的检查场景。", reply: answer)
        }
    }

    func testActivitySurfaces() async throws {
        for english in [false, true] {
            try await captureAutomation(english: english)
            try await captureExecution(english: english)
        }
    }

    private func captureAutomation(english: Bool) async throws {
        let goal = english ? "Reduce the initial script bundle by 80 kB and verify sign-in." : "首屏脚本减少 80 kB，验证登录流程并记录结果。"
        for status in [SessionGoal.Status.active, .paused] {
            let task = AutomationTask.goal(.init(id: "goal", sessionID: "session", objective: goal, status: status))
            let title: LocalizedStringKey = status == .active ? "Goal · 进行中" : "Goal · 已暂停"
            try await render(status == .active ? "goal" : "goal-paused", english: english) {
                conversation(prompt: goal, reply: english ? "I found an extra script in the sign-in bundle." : "登录页额外加载了一段兼容脚本。")
                AutomationPanel(tasks: [task], computer: computer)
                ActivityPill(title, symbol: SessionIcons.goal, showing: .constant(true))
            }
        }

        let prompts = english ? ["Check the latest CI build", "Review failing tests"] : ["检查 CI 构建", "跟进失败用例"]
        let loops = prompts.enumerated().map { index, text in
            AutomationTask.loop(.init(id: "loop-\(index)", sessionID: "session", prompt: text,
                                      schedule: .fixedInterval(minutes: (index + 1) * 30), status: .active,
                                      nextDueAt: Date.now.addingTimeInterval(Double(index + 1) * 1800)))
        }
        for detail in [false, true] {
            try await render(detail ? "loop" : "loops", english: english) {
                conversation(prompt: english ? "Check CI every 30 minutes." : "每 30 分钟检查一次 CI 构建。",
                             reply: english ? "The latest build passed." : "最新构建已通过。")
                AutomationPanel(tasks: loops, computer: computer, selectedID: detail ? loops[0].id : nil)
                ActivityPill("\(loops.count) 个 Loop", symbol: SessionIcons.loop, showing: .constant(true))
            }
        }
    }

    private func captureExecution(english: Bool) async throws {
        let names = english ? ["Mobile regression", "Layout review", "Build log analysis"] : ["移动端回归", "布局复核", "构建日志分析"]
        let children = names.enumerated().map { index, name in
            SessionChild(id: "child-\(index)", path: "/root/" + name, status: index == 0 ? .running : .completed,
                         statusAt: Date.now.addingTimeInterval(-[86.0, 120.0, 240.0][index]))
        }
        let prompt = english ? "Check navigation on small screens and in landscape." : "验证小屏和横屏下的导航栏布局。"
        let reply = english ? "The navigation buttons fit at 320 px. Running the regression suite." : "320 px 宽度下按钮未超出屏幕，正在运行回归测试。"
        let execution = TurnExecution(turnID: "turn", state: .running, steps: [
            .init(id: "config", tool: "Read", state: .completed, input: "playwright.config.ts",
                  output: english ? "Mobile configuration loaded." : "已加载 mobile 配置。"),
            .init(id: "run", tool: "Bash", state: .running, input: command,
                  output: english ? "8 / 12 passed · Checking landscape layout…" : "8 / 12 项通过 · 正在检查横屏布局…")
        ])
        let snapshot = SessionSnapshot(messages: [.init(id: "prompt", role: .user, text: prompt, turnID: "turn")],
                                       activeTurnID: "turn", executions: [execution])
        for detail in [false, true] {
            try await render(detail ? "subagent" : "subagents", english: english) {
                conversation(prompt: prompt, reply: reply)
                if detail { Transcript(snapshot: snapshot) } else { SubagentPanel(children: children) }
                HStack(spacing: 6) {
                    ActivityPill(subagents: "\(children.filter(\.status.active).count) 个子代理", showing: .constant(true))
                    ActivityPill("Loop · 已安排", symbol: SessionIcons.loop, showing: .constant(false))
                }
            }
        }
        let request = PendingAction(sessionID: "session", turnID: "turn", actionID: "approval", callID: "call",
            request: .sandbox(tool: "Bash", reason: .sandboxBypass,
                              scope: .command(command: command, directory: "~/Projects/talos",
                                              risk: english ? "Starts a local test browser." : "将启动本地测试浏览器。"),
                              decisions: [.deny, .allowOnce]))
        try await render("approval", english: english) {
            conversation(prompt: prompt, reply: english ? "The tests need a local browser." : "回归测试需要启动本地浏览器。")
            PendingActionView(action: request, submitting: false, context: computer) { _ in
                XCTFail("A review image cannot approve an action")
            }
        }
        try await render("execution", english: english) {
            VStack(alignment: .leading, spacing: 20) {
                Transcript(snapshot: snapshot)
            }
        }
    }

    @ViewBuilder private func conversation(prompt: String, reply: String) -> some View {
        VStack(alignment: .leading, spacing: 20) {
            Transcript(snapshot: .init(messages: [
                .init(id: "request", role: .user, text: prompt),
                .init(id: "reply", role: .assistant, text: reply)
            ]))
        }
        Spacer(minLength: 10)
    }

    private func render<Content: View>(_ page: String, english: Bool, fullScreen: Bool = false,
                                      @ViewBuilder content: () -> Content) async throws {
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let previous = scene.keyWindow
        let window = UIWindow(windowScene: scene)
        window.overrideUserInterfaceStyle = english ? .light : .dark
        let root = VStack(spacing: 5) { content() }
            .padding(.horizontal, fullScreen ? 0 : 15).padding(.vertical, fullScreen ? 0 : 20)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
            .foregroundStyle(TalosPalette.ink)
            .background(TalosPalette.base.ignoresSafeArea())
            .environment(\.scenePhase, .active)
            .environment(\.locale, Locale(identifier: english ? "en" : "zh-Hans"))
        window.rootViewController = UIHostingController(rootView: root)
        window.makeKeyAndVisible()
        defer {
            window.isHidden = true
            previous?.makeKey()
        }
        try await Task.sleep(for: .milliseconds(400))
        let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
            XCTAssertTrue(window.drawHierarchy(in: window.bounds, afterScreenUpdates: true))
        }
        let name = "review-\(page)-\(english ? "en" : "zh").png"
        try XCTUnwrap(image.pngData()).write(to: URL.cachesDirectory.appending(path: name), options: .atomic)
    }
}
#endif
