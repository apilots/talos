import Foundation

/// All reads and controls belong to one account and Computer.
public protocol AutomationServing: Sendable {
    func automation(sessionID: String) async throws -> AutomationSnapshot
    func automations(scope: AutomationScope, cursor: String?) async throws -> AutomationPage
    func executeAutomation(sessionID: String, action: AutomationAction) async throws -> AutomationSnapshot
}

public enum AutomationScope: String, Hashable, Sendable {
    case unfinished, ended
}

public enum AutomationAction: Equatable, Sendable {
    case pauseGoal(String)
    case resumeGoal(String)
    case clearGoal(String)
    case stopLoop(String)
}

public enum LoopSchedule: Codable, Hashable, Sendable {
    case fixedInterval(minutes: Int)
    case modelDecided
}

public struct SessionGoal: Equatable, Sendable, Identifiable {
    public enum Status: String, Decodable, Sendable { case active, paused, complete, cleared }

    public let id: String
    public let sessionID: String
    public let objective: String
    public let status: Status

    public init(id: String, sessionID: String, objective: String, status: Status) {
        self.id = id
        self.sessionID = sessionID
        self.objective = objective
        self.status = status
    }
}

public struct SessionLoop: Equatable, Sendable, Identifiable {
    public enum Status: String, Decodable, Sendable { case active, stopped }

    public let id: String
    public let sessionID: String
    public let prompt: String
    public let schedule: LoopSchedule
    public let status: Status
    public let nextDueAt: Date?

    public init(id: String, sessionID: String, prompt: String, schedule: LoopSchedule,
                status: Status, nextDueAt: Date? = nil) {
        self.id = id
        self.sessionID = sessionID
        self.prompt = prompt
        self.schedule = schedule
        self.status = status
        self.nextDueAt = nextDueAt
    }
}

public enum AutomationTask: Equatable, Sendable, Identifiable {
    case goal(SessionGoal)
    case loop(SessionLoop)

    public enum ID: Hashable, Sendable {
        case goal(sessionID: String, id: String)
        case loop(sessionID: String, id: String)
    }

    public var id: ID {
        switch self {
        case .goal(let goal): .goal(sessionID: sessionID, id: goal.id)
        case .loop(let loop): .loop(sessionID: sessionID, id: loop.id)
        }
    }

    public var sessionID: String {
        switch self {
        case .goal(let goal): goal.sessionID
        case .loop(let loop): loop.sessionID
        }
    }

    public var text: String {
        switch self {
        case .goal(let goal): goal.objective
        case .loop(let loop): loop.prompt
        }
    }

    public var isUnfinished: Bool {
        switch self {
        case .goal(let goal): goal.status == .active || goal.status == .paused
        case .loop(let loop): loop.status == .active
        }
    }
}

public struct AutomationSnapshot: Equatable, Sendable {
    public let sessionID: String
    public let goal: SessionGoal?
    public let loops: [SessionLoop]
    public let pendingSettlement: Bool

    public init(sessionID: String, goal: SessionGoal? = nil, loops: [SessionLoop] = [],
                pendingSettlement: Bool = false) {
        self.sessionID = sessionID
        self.goal = goal
        self.loops = loops
        self.pendingSettlement = pendingSettlement
    }

    public var activeTasks: [AutomationTask] {
        var tasks = loops.filter { $0.status == .active }.map(AutomationTask.loop)
        if let goal, AutomationTask.goal(goal).isUnfinished { tasks.insert(.goal(goal), at: 0) }
        return tasks
    }
}

public struct AutomationPage: Equatable, Sendable {
    public let tasks: [AutomationTask]
    public let nextCursor: String?

    public init(tasks: [AutomationTask], nextCursor: String? = nil) {
        self.tasks = tasks
        self.nextCursor = nextCursor
    }
}
