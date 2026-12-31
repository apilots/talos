import Foundation
import TalosModels

extension GatewayClient: SwarmControlling {
    // Relay capabilities describe the relay, not the selected Computer. Only
    // the owner's session-scoped list establishes eligibility and visible tasks.
    public func swarms(sessionID: String) async throws -> [SessionSwarm] {
        struct Response: Decodable {
            let enabled: Bool
            let tasks: [SessionSwarm]
        }
        let response: Response = try await swarmRead(.list, sessionID: sessionID)
        guard response.enabled else { return [] }
        var taskIDs = Set<String>()
        for task in response.tasks {
            guard taskIDs.insert(task.id).inserted else { throw ServiceError.invalidResponse }
            try validateSwarm(task)
        }
        return response.tasks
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
        guard receipt.taskId == task.id,
              let result = try? JSONDecoder().decode(SessionSwarm.self, from: JSONEncoder().encode(receipt))
        else { throw ServiceError.invalidResponse }
        try validateSwarm(result)
        return result
    }

    public func swarmBoard(sessionID: String, taskID: String, before: UInt64?) async throws -> SwarmBoard {
        guard !taskID.isEmpty, before != 0 else { throw ServiceError.invalidRequest }
        let result: SwarmBoard = try await swarmRead(.board, sessionID: sessionID, taskID: taskID, before: before)
        guard result.posts.count <= 10, !result.hasMore || !result.posts.isEmpty else { throw ServiceError.invalidResponse }
        var previous: UInt64 = 0
        for post in result.posts {
            guard post.seq > previous, post.seq <= result.latestSeq, before.map({ post.seq < $0 }) ?? true
            else { throw ServiceError.invalidResponse }
            previous = post.seq
        }
        return result
    }

    private enum SwarmRead: String {
        case list = "swarm/list"
        case board = "swarm/board/list"
    }

    private func swarmRead<Value: Decodable>(_ method: SwarmRead, sessionID: String,
                                              taskID: String? = nil, before: UInt64? = nil) async throws -> Value {
        guard !sessionID.isEmpty, !nodeID.isEmpty, !userID.isEmpty else { throw ServiceError.invalidRequest }
        var params: [String: Any] = ["sessionId": sessionID]
        if let taskID {
            params["taskId"] = taskID
            params["page"] = ["afterSeq": NSNull(), "beforeSeq": before as Any? ?? NSNull(), "limit": 10] as [String: Any]
        }
        let body = try JSONSerialization.data(withJSONObject: ["method": method.rawValue, "params": params])
        try Task.checkCancellation()
        return try Self.decode(await http.request("POST", "/v1/app/request", body: body))
    }
}
