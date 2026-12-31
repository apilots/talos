import TalosModels
import Observation

/// A single Computer's task list or the unfinished tasks of one Session.
@MainActor @Observable
package final class AutomationStore {
    private let service: any AutomationServing
    private let sessionID: String?
    private var generation = 0
    private var pages = 1
    private var current = false
    private(set) var scope: AutomationScope = .unfinished
    package private(set) var tasks: [AutomationTask] = []
    private(set) var more = false
    private(set) var loading = false
    private(set) var failure: String?
    package private(set) var notice: String?
    private(set) var pending: AutomationTask.ID?
    @ObservationIgnored private var submission: Task<Void, Never>?

    package init(service: any AutomationServing, sessionID: String? = nil) {
        self.service = service
        self.sessionID = sessionID
    }

    var canControl: Bool { current && pending == nil }
    package var canStartGoal: Bool { sessionID != nil && canControl && tasks.isEmpty }
    package var canStartLoop: Bool {
        sessionID != nil && canControl && tasks.allSatisfy { if case .loop = $0 { true } else { false } }
    }

    func suspend() {
        generation += 1
        submission?.cancel()
        submission = nil
        if pending != nil { notice = "操作结果待确认，请核对最新状态。" }
        pending = nil
        loading = false
        current = false
    }

    func select(_ scope: AutomationScope) {
        guard self.scope != scope, sessionID == nil, pending == nil else { return }
        suspend()
        tasks = []
        more = false
        pages = 1
        notice = nil
        failure = nil
        self.scope = scope
    }

    func observe(running: Bool = false) async {
        repeat {
            await reload()
            // Idle conversations and ended history can refresh on entry or by user action.
            guard scope == .unfinished, sessionID == nil || running || !tasks.isEmpty || failure != nil else { return }
            let seconds = failure != nil || sessionID == nil ? 20 : 5
            do { try await Task.sleep(for: .seconds(seconds)) } catch { return }
        } while !Task.isCancelled
    }

    package func reload() async {
        guard pending == nil, !Task.isCancelled else { return }
        generation += 1
        let revision = generation
        loading = true
        defer { if revision == generation { loading = false } }
        do {
            if let sessionID {
                let snapshot = try await service.automation(sessionID: sessionID)
                guard revision == generation, !Task.isCancelled else { return }
                guard snapshot.sessionID == sessionID else { throw ServiceError.invalidResponse }
                tasks = snapshot.activeTasks
            } else {
                // Refresh the visible range together so changes between pages cannot duplicate rows.
                var seen = Set<AutomationTask.ID>()
                var result = [AutomationTask]()
                var cursor: String?
                for _ in 0..<pages {
                    let page = try await service.automations(scope: scope, cursor: cursor)
                    guard revision == generation, !Task.isCancelled else { return }
                    result += page.tasks.filter { seen.insert($0.id).inserted }
                    cursor = page.nextCursor
                    if cursor == nil { break }
                }
                tasks = result
                more = cursor != nil
            }
            failure = nil
            current = true
        } catch {
            guard revision == generation, !Task.isCancelled else { return }
            current = false
            failure = (error as? ServiceError) == .forbidden ? "无权查看自动化任务。" : "状态刷新失败，请下拉重试。"
        }
    }

    func loadMore() async {
        guard more, !loading, canControl else { return }
        pages += 1
        await reload()
    }

    func dismissNotice() { notice = nil }

    @discardableResult
    func submit(_ task: AutomationTask) -> Task<Void, Never>? {
        submit(task, action: task.action)
    }

    /// Reuse the panel's exact-ID guard for commands resolved by the Computer.
    package func cancelResolved(_ input: AutomationSubmission) async -> Bool {
        guard sessionID != nil, pending == nil else { return false }
        await reload()
        guard canControl, !Task.isCancelled, let task = tasks.first(where: {
            switch (input, $0) {
            case (.clearGoal, .goal): true
            case (.stopLoop(let id), .loop(let loop)): loop.id == id
            default: false
            }
        }), let operation = cancel(task) else { return false }
        await operation.value
        return !Task.isCancelled && canControl && notice == nil && !tasks.contains { $0.id == task.id }
    }

    @discardableResult
    package func cancel(_ task: AutomationTask) -> Task<Void, Never>? {
        submit(task, action: task.cancellation)
    }

    private func submit(_ task: AutomationTask, action: AutomationAction?) -> Task<Void, Never>? {
        guard canControl, tasks.contains(task), let action else { return nil }
        generation += 1
        let revision = generation
        loading = false
        pending = task.id
        notice = nil
        submission = Task {
            do {
                try Task.checkCancellation()
                // Revalidate the exact object shown to the user before dispatching an ID-only command.
                let latest = try await service.automation(sessionID: task.sessionID)
                guard generation == revision, !Task.isCancelled else { return }
                if latest.sessionID == task.sessionID && latest.activeTasks.contains(task) {
                    let result = try await service.executeAutomation(sessionID: task.sessionID, action: action)
                    guard generation == revision, !Task.isCancelled else { return }
                    if result.pendingSettlement { notice = "操作已提交，等待本轮结束后更新。" }
                } else {
                    notice = "任务已变更，请核对最新状态。"
                }
            } catch {
                guard generation == revision, !Task.isCancelled else { return }
                notice = (error as? ServiceError) == .forbidden ? "无权操作此任务。" : "未能确认操作结果，请核对最新状态。"
            }
            pending = nil
            current = false
            await reload()
        }
        return submission
    }
}

extension AutomationTask {
    var cancellation: AutomationAction? {
        guard isUnfinished else { return nil }
        switch self {
        case .goal(let goal): return .clearGoal(goal.id)
        case .loop(let loop): return .stopLoop(loop.id)
        }
    }

    var action: AutomationAction? {
        switch self {
        case .goal(let goal) where goal.status == .active: .pauseGoal(goal.id)
        case .goal(let goal) where goal.status == .paused: .resumeGoal(goal.id)
        case .loop(let loop) where loop.status == .active: .stopLoop(loop.id)
        default: nil
        }
    }
}
