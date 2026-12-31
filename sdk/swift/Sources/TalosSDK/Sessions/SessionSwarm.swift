import Foundation
import TalosModels

extension GatewayClient: SwarmControlling {
    // Relay capabilities describe the relay, not the selected Computer. Only
    // the owner's session-scoped list establishes eligibility and visible tasks.
    public func swarms(sessionID: String) async throws -> [SessionSwarm] {
        guard !sessionID.isEmpty else { throw ServiceError.invalidRequest }
        let response = try await workspaceCall { try await api.swarmList(.init(sessionId: sessionID)) }
        guard response.enabled else { return [] }
        let tasks: [SessionSwarm] = try projectSwarm(response.tasks)
        var taskIDs = Set<String>()
        for task in tasks {
            guard taskIDs.insert(task.id).inserted else { throw ServiceError.invalidResponse }
            try validateSwarm(task)
        }
        return tasks
    }

    private func validateSwarm(_ task: SessionSwarm) throws {
        let members = Set(task.plan.members.map(\.id))
        let progress = Set(task.progress.map(\.memberId))
        guard !task.id.isEmpty, !members.contains(""), members.count == task.plan.members.count,
              progress.count == task.progress.count, progress.isSubset(of: members)
        else { throw ServiceError.invalidResponse }
    }

    public func decideSwarm(sessionID: String, task: SessionSwarm, action: SessionSwarm.Action,
                            requestID: UUID) async throws -> SessionSwarm {
        guard !sessionID.isEmpty, !task.id.isEmpty else { throw ServiceError.invalidRequest }
        let command: Wire.SwarmOwnerAction
        switch action {
        case .confirm where task.status == .pendingConfirmation:
            command = .confirm
        case .cancel where task.status.isLive:
            command = .cancel
        case .edit(let plan) where task.status == .pendingConfirmation && plan.hasValidText:
            let members = try plan.members.map { member -> Wire.SwarmPlanMember in
                guard let role = Wire.SwarmMemberRole(rawValue: member.role.rawValue) else { throw ServiceError.invalidRequest }
                return .init(dependsOn: member.dependsOn, memberId: member.id, name: member.name,
                             responsibility: member.responsibility, role: role)
            }
            command = .edit(.init(costWarning: plan.costWarning, members: members, successCriteria: plan.successCriteria))
        default: throw ServiceError.invalidRequest
        }
        let revision = Wire.SwarmRevision(objectiveRevision: task.revision.objectiveRevision,
                                          planRevision: task.revision.planRevision)
        let decision = Wire.SwarmPlanDecision(action: command, clientRequestId: requestID.uuidString.lowercased(),
                                              expectedRevision: revision, taskId: task.id)
        let receipt = try await workspaceCall {
            try await api.swarmDecide(.init(decision: decision, sessionId: sessionID))
        }
        guard receipt.taskId == task.id else { throw ServiceError.invalidResponse }
        let result: SessionSwarm = try projectSwarm(receipt)
        try validateSwarm(result)
        return result
    }

    public func swarmBoard(sessionID: String, taskID: String, before: UInt64?) async throws -> SwarmBoard {
        guard !sessionID.isEmpty, !taskID.isEmpty, before != 0 else { throw ServiceError.invalidRequest }
        let page = Wire.SwarmBoardPageRequest(afterSeq: .null, beforeSeq: before.map { .value($0) } ?? .null,
                                              limit: .value(10))
        let board = try await workspaceCall {
            try await api.swarmBoardList(.init(page: page, sessionId: sessionID, taskId: taskID))
        }
        let result: SwarmBoard = try projectSwarm(board)
        guard result.posts.count <= 10, !result.hasMore || !result.posts.isEmpty else { throw ServiceError.invalidResponse }
        var previous: UInt64 = 0
        for post in result.posts {
            guard post.seq > previous, post.seq <= result.latestSeq, before.map({ post.seq < $0 }) ?? true
            else { throw ServiceError.invalidResponse }
            previous = post.seq
        }
        return result
    }

    private func projectSwarm<T: Encodable, U: Decodable>(_ value: T) throws -> U {
        guard let result = try? JSONDecoder().decode(U.self, from: JSONEncoder().encode(value))
        else { throw ServiceError.invalidResponse }
        return result
    }
}
