import TalosModels
import Foundation

extension GatewayClient {
    public func automation(sessionID: String) async throws -> AutomationSnapshot {
        guard validID(sessionID) else { throw ServiceError.invalidRequest }
        let body = try JSONEncoder().encode(["sessionId": sessionID])
        let snapshot: WireSnapshot = try Self.decode(try await http.request(.automationRead, body: body))
        return try snapshot.domain(sessionID: sessionID)
    }

    public func automations(scope: AutomationScope, cursor: String?) async throws -> AutomationPage {
        let body = try JSONSerialization.data(withJSONObject: [
            "sessionId": NSNull(), "scope": scope.rawValue, "cursor": cursor as Any? ?? NSNull(), "limit": 50
        ] as [String: Any])
        let page: ListResponse = try Self.decode(try await http.request(.automationList, body: body))
        let tasks = try page.data.map { try $0.domain() }
        guard tasks.allSatisfy({ $0.isUnfinished == (scope == .unfinished) }),
              Set(tasks.map(\.id)).count == tasks.count,
              page.nextCursor.map({ validID($0) && $0 != cursor }) ?? true else {
            throw ServiceError.invalidResponse
        }
        return AutomationPage(tasks: tasks, nextCursor: page.nextCursor)
    }

    public func executeAutomation(sessionID: String, action: AutomationAction) async throws -> AutomationSnapshot {
        struct Result: Decodable {
            enum Effect: String, Decodable { case applied, pendingSettlement }
            let effect: Effect
            let snapshot: WireSnapshot
        }

        let target: String
        let operation: String
        let id: String
        switch action {
        case .pauseGoal(let goal): (target, operation, id) = ("goal", "pause", goal)
        case .resumeGoal(let goal): (target, operation, id) = ("goal", "resume", goal)
        case .clearGoal(let goal): (target, operation, id) = ("goal", "clear", goal)
        case .stopLoop(let loop): (target, operation, id) = ("loop", "stop", loop)
        }
        guard validID(sessionID), validID(id) else { throw ServiceError.invalidRequest }
        let command: [String: Any] = ["target": target, "action": ["type": operation, target + "Id": id]]
        let body = try JSONSerialization.data(withJSONObject: ["sessionId": sessionID, "action": command])
        let result: Result = try Self.decode(try await http.request(.automationExecute, body: body))
        return try result.snapshot.domain(sessionID: sessionID, pending: result.effect == .pendingSettlement)
    }
}

private func validID(_ id: String) -> Bool {
    !id.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
}

private struct WireSnapshot: Decodable {
    let sessionId: String
    let goal: WireGoal?
    let loops: [WireLoop]

    func domain(sessionID: String, pending: Bool = false) throws -> AutomationSnapshot {
        guard sessionId == sessionID, goal.map({ $0.sessionId == sessionID }) ?? true,
              loops.allSatisfy({ $0.sessionId == sessionID }), Set(loops.map(\.id)).count == loops.count
        else { throw ServiceError.invalidResponse }
        let sorted = loops.sorted { ($0.createdAt, $0.id) < ($1.createdAt, $1.id) }
        return try AutomationSnapshot(sessionID: sessionID, goal: goal?.domain(),
                                      loops: sorted.map { try $0.domain() }, pendingSettlement: pending)
    }
}

private struct WireGoal: Decodable {
    let id: String
    let sessionId: String
    let objective: String
    let status: SessionGoal.Status

    func domain() throws -> SessionGoal {
        guard validID(id), validID(sessionId) else { throw ServiceError.invalidResponse }
        return SessionGoal(id: id, sessionID: sessionId, objective: objective, status: status)
    }
}

private struct WireLoop: Decodable {
    struct Schedule: Decodable {
        enum Kind: String, Decodable { case fixedInterval, modelDecided }
        let type: Kind
        let minutes: UInt32?
    }

    let id: String
    let sessionId: String
    let prompt: String
    let schedule: Schedule
    let status: SessionLoop.Status
    let nextDueAt: Int64?
    let createdAt: Int64

    func domain() throws -> SessionLoop {
        guard validID(id), validID(sessionId) else { throw ServiceError.invalidResponse }
        let interval: LoopSchedule
        switch schedule.type {
        case .fixedInterval:
            guard let minutes = schedule.minutes, minutes > 0 else { throw ServiceError.invalidResponse }
            interval = .fixedInterval(minutes: Int(minutes))
        case .modelDecided: interval = .modelDecided
        }
        return SessionLoop(id: id, sessionID: sessionId, prompt: prompt, schedule: interval, status: status,
                           nextDueAt: nextDueAt.map { Date(timeIntervalSince1970: Double($0)) })
    }
}

private struct ListResponse: Decodable {
    struct Entry: Decodable {
        enum Kind: String, Decodable { case goal, loop }
        let type: Kind
        let goal: WireGoal?
        let loopTask: WireLoop?

        func domain() throws -> AutomationTask {
            switch (type, goal, loopTask) {
            case (.goal, let goal?, nil): return try .goal(goal.domain())
            case (.loop, nil, let loop?): return try .loop(loop.domain())
            default: throw ServiceError.invalidResponse
            }
        }
    }

    let data: [Entry]
    let nextCursor: String?
}
