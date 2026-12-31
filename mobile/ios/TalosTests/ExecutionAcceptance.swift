#if targetEnvironment(simulator)
@testable import ApprovalsFeature
@testable import AutomationFeature
@testable import ExecutionFeature
@testable import SessionsFeature
@testable import SessionStorage
import SwiftUI
import TalosModels
import TalosSDK
@testable import TalosUI
import XCTest

extension LiveConnectionsTests {
    private enum ExecutionFailure: Error {
        case admission, timeout, pagination, recovery, task, owner, firstOccurrence, controls, stop, unfinished, ended
    }

    /// Only used by the empty, disposable Computer probe in LiveConnectionsTests.
    func prepareTimeline(gateway: GatewayClient, model: SessionModel) async throws {
        let id = UUID().uuidString.lowercased()
        let file = "Palette-\(id.prefix(6)).swift"
        let text = """
        请按顺序用 ToolSearch 查找 Read，用 Write 在当前目录创建 \(file)（内容为 let accent = Color.blue），Read 读取，Edit 把 blue 换成 mint，Grep 查 mint，最后用 Bash 执行 cat \(file)。只操作这个文件，简短报告。
        """
        let request = TurnSubmission(sessionID: id, requestID: UUID().uuidString.lowercased(),
                                     text: text, providerKind: "kernel", model: model)
        let receipt = try await gateway.start(request)
        guard [.accepted, .pending].contains(receipt.status) else { throw ExecutionFailure.admission }
        let deadline = ContinuousClock.now + .seconds(140)
        repeat {
            try await Task.sleep(for: .seconds(1))
            let snapshot = try await gateway.snapshot(sessionID: id)
            guard !snapshot.waitingForInput else { throw ExecutionFailure.admission }
            if snapshot.completedTurnIDs.contains(receipt.turnID) {
                let steps = snapshot.executions.flatMap(\.steps)
                for name in ["ToolSearch", "Write", "Read", "Edit", "Grep", "Bash"] {
                    let result = steps.first { $0.tool == name && $0.state == .completed }
                    print("Timeline probe \(name) completed=\(result != nil), output=\(result?.output != nil)")
                }
                guard steps.contains(where: { $0.tool == "Read" && $0.output != nil }),
                      steps.contains(where: { $0.tool == "Bash" && $0.output != nil }) else {
                    throw ExecutionFailure.unfinished
                }
                return
            }
        } while ContinuousClock.now < deadline
        throw ExecutionFailure.timeout
    }

    func checkExecution(scope: SessionScope, gateway: GatewayClient, model: SessionModel, run: String) async throws {
        do {
            try await checkTaskSource(scope: scope, gateway: gateway, model: model, run: run)
        } catch {
            XCTFail("J02/J03 task source: \(error as? ExecutionFailure ?? .task)")
        }
        let small = try gateway.withHistoryPageSize(2)
        let reader = SessionScope(service: small, drafts: scope.drafts, computerName: scope.computerName,
                                  onUnauthorized: scope.onUnauthorized, onUnavailable: scope.onUnavailable)
        let id = UUID().uuidString.lowercased()
        let first = TurnSubmission(sessionID: id, requestID: UUID().uuidString.lowercased(),
                                   text: "只回复「已准备好」，不要调用工具。", providerKind: "kernel", model: model)
        // Persist the real request before admission and recreate the composer at the
        // receipt boundary, before it has observed any event from the admitted turn.
        var pending = SessionDraft()
        pending.text = first.text
        pending.model = model
        pending.pending = first
        try scope.drafts.save(pending, for: nil)
        let receipt = try await gateway.start(first)
        guard [.accepted, .pending].contains(receipt.status) else { throw ExecutionFailure.admission }
        pending.pendingTurnID = receipt.turnID
        try scope.drafts.save(pending, for: nil)
        let restored = ConversationStore(scope: reader, session: nil)
        // Mirror SessionConversationView.task(id: refreshID). Accepting a pending
        // admission starts a new revision, including when the first snapshot is live.
        let observation = Task {
            while !Task.isCancelled {
                let revision = restored.refreshID
                await restored.observe()
                guard restored.refreshID != revision else { break }
            }
        }
        defer { observation.cancel() }
        try await waitExecution { restored.snapshot?.completedTurnIDs == [receipt.turnID] }
        guard restored.sessionID == id, restored.draft.pending == nil,
              try scope.drafts.load(nil).pending == nil,
              restored.snapshot?.messages.filter({ $0.role == .user }).count == 1 else {
            throw ExecutionFailure.recovery
        }
        let session = try await gateway.session(id: id)
        try await render("r04-recovered", run: run) {
            NavigationStack { SessionConversationView(scope: reader, session: session) }
        }
        print("PASS R04 restored persisted admission and observed exactly one completed turn and one user message")

        let read = "请调用 Read 工具读取 /tmp/Talos/link.txt 一次。若被拒绝或取消则只回答「已停止」，不要重试。"
        let prompts = [("deny", read), ("cancel", "这是新的请求。" + read),
                       ("question", "请务必调用 AskUserQuestion 工具让我选择茶或咖啡，收到选择后只回复所选饮料。")]
        var covered = [String]()
        for (name, prompt) in prompts {
            let request = TurnSubmission(sessionID: id, requestID: UUID().uuidString.lowercased(), text: prompt)
            let turn = try await gateway.start(request)
            guard [.accepted, .pending].contains(turn.status) else { throw ExecutionFailure.admission }
            let chat = ConversationStore(scope: reader, session: session)
            let watcher = Task { await chat.observe() }
            defer { watcher.cancel() }
            try await waitExecution {
                chat.approval.current?.turnID == turn.turnID || chat.snapshot?.completedTurnIDs.contains(turn.turnID) == true
            }
            var anchor: String?
            if name == "question", let snapshot = chat.snapshot, snapshot.olderCursor != nil {
                anchor = TranscriptItem.ordered(snapshot).first?.id
                await chat.loadOlder()
                guard chat.historyFailure == nil, chat.snapshot?.completedTurnIDs.first == receipt.turnID else {
                    throw ExecutionFailure.pagination
                }
                guard let expanded = chat.snapshot else { throw ExecutionFailure.pagination }
                try await render("r03-older", run: run) {
                    NavigationStack {
                        ScrollView {
                            LazyVStack(alignment: .leading, spacing: 20) {
                                Transcript(snapshot: expanded)
                            }.padding(20)
                        }.navigationTitle(session.title).navigationBarTitleDisplayMode(.inline)
                    }
                }
            }
            if let action = chat.approval.current {
                let response: ActionResponse
                switch (name, action.request) {
                case ("question", .question): response = .answer("茶")
                case ("deny", .sandbox): response = .decision(.deny)
                case ("cancel", .sandbox): response = .decision(.cancel)
                case (_, .permission): response = .cancelPermission
                default:
                    print("PARTIAL R08 unexpected action for \(name)")
                    try await gateway.interrupt(sessionID: id, turnID: turn.turnID)
                    try await waitExecution { chat.snapshot?.activeTurnID == nil }
                    continue
                }
                try await render("r08-\(name)", run: run) {
                    NavigationStack { SessionConversationView(scope: reader, session: session) }
                }
                if action.allows(response) {
                    try await gateway.resolve(action, response: response)
                    covered.append(name)
                    do {
                        try await small.resolve(action, response: response)
                        XCTFail("R08 stale resolution unexpectedly accepted")
                    } catch ServiceError.invalidRequest {
                        print("PASS R08 stale \(name) rejected by second client")
                    }
                } else {
                    print("PARTIAL R08 \(name) not offered")
                    try await gateway.interrupt(sessionID: id, turnID: turn.turnID)
                }
                try await waitExecution {
                    chat.snapshot?.completedTurnIDs.contains(turn.turnID) == true || chat.approval.current.map { $0 != action } == true
                }
                if chat.approval.current != nil {
                    try await gateway.interrupt(sessionID: id, turnID: turn.turnID)
                    try await waitExecution { chat.snapshot?.activeTurnID == nil }
                }
            }
            if name == "question" {
                guard let anchor, let streamed = chat.snapshot,
                      streamed.completedTurnIDs.first == receipt.turnID,
                      streamed.completedTurnIDs.last == turn.turnID else { throw ExecutionFailure.pagination }
                await chat.observe()
                guard let latest = chat.snapshot, latest.completedTurnIDs.count == 4,
                      Set(latest.completedTurnIDs).count == 4,
                      TranscriptItem.ordered(latest).filter({ $0.id == anchor }).count == 1 else {
                    throw ExecutionFailure.pagination
                }
                try await render("r03-refreshed", run: run) {
                    NavigationStack { SessionConversationView(store: chat, lastActivity: session.lastActivity) }
                }
                print("PASS R03 two-turn pages, four unique turns and stable transcript anchor after refresh")
            }
        }
        print("PARTIAL R08 observed \(covered.joined(separator: ", ")), external provider permission requires ACP")
    }

    private func waitExecution(_ done: () -> Bool) async throws {
        let limit = ContinuousClock.now + .seconds(40)
        while !done() {
            guard ContinuousClock.now < limit else { throw ExecutionFailure.timeout }
            try await Task.sleep(for: .milliseconds(200))
        }
    }

    private func checkTaskSource(scope: SessionScope, gateway: GatewayClient, model: SessionModel, run: String) async throws {
        let chat = ConversationStore(scope: scope, session: nil)
        await chat.loadCatalog()
        chat.selectModel(model)
        chat.selectMode(.loop)
        chat.setText("每 30 分钟发一句喝水提醒。每次只回复「喝水休息一下」，不需要检查时间、文件或调用命令。")
        await chat.send()
        guard let id = chat.sessionID ?? chat.draft.pending?.sessionID else { throw ExecutionFailure.admission }
        let observer = Task { await chat.observe() }
        defer { observer.cancel() }
        try await waitExecution { chat.snapshot?.completedTurnIDs.isEmpty == false && chat.snapshot?.activeTurnID == nil }
        let list = AutomationStore(service: gateway)
        await list.reload()
        guard let task = list.tasks.first(where: { $0.sessionID == id }), case .loop = task else {
            throw ExecutionFailure.task
        }
        let home = SessionListStore(scope: scope)
        guard home.sessions.isEmpty else { throw ExecutionFailure.task }
        try await render("j03-loop-details", run: run) {
            NavigationStack {
                AutomationList(service: gateway, ready: true, computer: scope.computerName) {
                    AutomationSource(store: home, sessionID: $0)
                }
            }.sheet(isPresented: .constant(true)) {
                AutomationPanel(tasks: [task], computer: scope.computerName, selectedID: task.id,
                                store: list, readOnly: false, close: {}, openSource: { _ in }).padding(14).presentationDetents([.medium])
            }
        }
        list.suspend()
        try await render("j02-source", run: run) {
            NavigationStack { AutomationSource(store: home, sessionID: task.sessionID) }
        }
        let source = try await gateway.session(id: task.sessionID)
        guard source.id == id, let controls = ConversationStore(scope: scope, session: source).automation else {
            throw ExecutionFailure.owner
        }
        // The initial occurrence runs after a short cancellation window. Its
        // claim clears nextDueAt and settlement replaces it, invalidating the
        // original row. Read the current controls before confirming the stop.
        let limit = ContinuousClock.now + .seconds(50)
        var current: AutomationTask?
        repeat {
            await controls.reload()
            guard let row = controls.tasks.first(where: { $0.id == task.id }),
                  case .loop(let loop) = row, loop.prompt == task.text else { throw ExecutionFailure.controls }
            if let due = loop.nextDueAt, due.timeIntervalSinceNow > 60 {
                current = row
                break
            }
            try await Task.sleep(for: .seconds(1))
        } while ContinuousClock.now < limit
        guard let current else { throw ExecutionFailure.firstOccurrence }
        print("PASS J02 source identified by ID after first occurrence, schedule changed: \(current != task)")
        let dock = ActivityDock()
        dock.selected = .loop
        try await render("j02-source-loop", run: run) {
            NavigationStack { SessionConversationView(scope: scope, session: source, dock: dock) }
        }
        guard let stop = controls.submit(current) else { throw ExecutionFailure.controls }
        await stop.value
        guard controls.canControl, controls.tasks.isEmpty else { throw ExecutionFailure.stop }
        await list.reload()
        guard list.canControl, !list.tasks.contains(where: { $0.id == task.id }) else { throw ExecutionFailure.unfinished }
        print("PASS J02 resolved owner with no Home page loaded and reconciled unfinished list on return")
        list.select(.ended)
        await list.reload()
        guard let ended = list.tasks.first(where: { $0.id == task.id }), ended.action == nil else {
            throw ExecutionFailure.ended
        }
        try await render("j03-loop-ended", run: run) {
            NavigationStack { SessionConversationView(scope: scope, session: source) }
                .sheet(isPresented: .constant(true)) {
                    AutomationPanel(tasks: [ended], computer: scope.computerName, selectedID: ended.id,
                                    store: list, readOnly: true, close: {}, openSource: { _ in }).padding(14).presentationDetents([.medium])
                }
        }
        print("PASS J03 matched active detail and conversation, stopped Loop, verified read-only ended detail")
    }
}
#endif
