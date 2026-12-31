import Foundation
import TalosModels

package enum TeamActivity: String, CaseIterable, Sendable {
    case idle, thinking, working, waiting, completed, failed, retrying, queued, collaborating, paused, offline

    package var label: String {
        switch self {
        case .idle: "空闲"
        case .thinking: "思考中"
        case .working: "执行中"
        case .waiting: "待确认"
        case .completed: "已完成"
        case .failed: "执行失败"
        case .retrying: "重试中"
        case .queued: "排队中"
        case .collaborating: "协作中"
        case .paused: "已暂停"
        case .offline: "不可用"
        }
    }

    package func resolved(for member: AgentMember, ready: Bool, team: Self? = nil) -> Self {
        guard member.enabled else { return .paused }
        guard member.available && ready else { return .offline }
        if [.thinking, .working, .waiting, .retrying, .paused].contains(self) || (self != .idle && (team == .queued || team == .completed)) { return self }
        return team ?? self
    }

    package static func live(_ snapshot: SessionSnapshot?, sending: Bool = false,
                             stopping: Bool = false, reconnecting: Bool = false, resuming: Bool = false) -> Self {
        let turn = snapshot?.activeTurnID
        let execution = turn.flatMap { id in snapshot?.executions.last { $0.turnID == id } }
        if !resuming && (snapshot?.pendingAction != nil || snapshot?.waitingForInput == true || execution?.state == .waiting) {
            return .waiting
        }
        if stopping || snapshot?.cancellationRequested == true || execution?.state == .cancelling { return .paused }
        if reconnecting { return .retrying }
        guard turn != nil || sending else { return .idle }
        return execution?.steps.contains { $0.state == .running || $0.state == .queued } == true ? .working : .thinking
    }

    package static func openRequests(_ receipts: [AgentReceipt]) -> Set<String> {
        var requests = Set<String>()
        for receipt in receipts where !receipt.requestID.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            switch receipt.kind {
            case "handoff": requests.insert(receipt.requestID)
            case "reply", "failed", "stopped": requests.remove(receipt.requestID)
            default: break
            }
        }
        return requests
    }

    package func primary(outstanding: Bool, branches: [AgentDelegation]) -> Self {
        guard [.idle, .completed, .failed].contains(self) else { return self }
        if branches.contains(where: { !$0.waitingSessionIDs.isEmpty }) { return .waiting }
        if outstanding || !branches.isEmpty { return .collaborating }
        return self
    }
}
