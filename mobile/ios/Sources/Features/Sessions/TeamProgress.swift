import AgentsFeature
import Foundation
import TalosModels

extension AgentDelegation {
    func distinguishingID(in items: [AgentDelegation]) -> String? {
        guard items.contains(where: { $0.requestID == requestID && $0.agentID == agentID && $0.id != id }) else { return nil }
        let tail = id.suffix(6).drop(while: { $0 == "_" })
        return tail.isEmpty ? id : String(tail)
    }
}

struct TeamProgress {
    private(set) var items: [AgentDelegation] = []
    private(set) var members: [String: TeamActivity] = [:]
    private var expirations: [String: Date] = [:]
    private var outcome: (status: TeamActivity, until: Date)?

    struct Request: Identifiable {
        let id: String
        let branches: [AgentDelegation]
    }

    func requests(including open: Set<String>) -> [Request] {
        var grouped = Dictionary(grouping: items, by: \.requestID)
        let unassigned = open.subtracting(grouped.keys).sorted().map { Request(id: $0, branches: []) }
        return unassigned + items.compactMap { item in
            grouped.removeValue(forKey: item.requestID).map { Request(id: item.requestID, branches: $0) }
        }
    }

    var nextExpiration: Date? { (Array(expirations.values) + [outcome?.until].compactMap { $0 }).min() }
    var result: TeamActivity { outcome?.status ?? .idle }

    mutating func expire(at now: Date) {
        if let outcome, outcome.until <= now { self.outcome = nil }
        for (id, until) in expirations where until <= now {
            members[id] = nil
            expirations[id] = nil
        }
    }

    mutating func apply(_ snapshot: AgentDelegationSnapshot, primary: String, now: Date = .now) {
        var busy: [String: TeamActivity] = [:]
        for branch in snapshot.items {
            let id = branch.agentID
            if !branch.waitingSessionIDs.isEmpty { busy[id] = .waiting }
            else if busy[id] != .waiting && !branch.queued { busy[id] = .working }
            else if busy[id] == nil { busy[id] = .queued }
        }
        let completed = Set(snapshot.completedIDs)
        for item in items where item.agentID != primary && busy[item.agentID] == nil && completed.contains(item.id) {
            expirations[item.agentID] = now.addingTimeInterval(2.6)
        }
        for id in busy.keys { expirations[id] = nil }
        for id in expirations.keys { busy[id] = .completed }
        members = busy
        items = snapshot.items
        expire(at: now)
    }

    // Compare identifiers instead of traversing the transcript for every streamed token.
    struct Cursor: Equatable {
        let generation: UInt64?
        let active: String?
        let completed: String?

        init(_ snapshot: SessionSnapshot) {
            generation = snapshot.historyGeneration
            active = snapshot.activeTurnID
            completed = snapshot.completedTurnIDs.last
        }
    }

    // A loaded history is a baseline. Only a fresh transition can animate a terminal outcome.
    mutating func transition(from previous: Cursor?, to snapshot: SessionSnapshot?, now: Date = .now) {
        guard let previous, let snapshot, snapshot.historyGeneration == previous.generation,
              snapshot.activeTurnID == nil else { outcome = nil; return }
        guard let id = snapshot.completedTurnIDs.last, previous.completed != id else { return }
        outcome = nil
        guard let result = snapshot.primaryCompletion, result.turnID == id,
              abs(now.timeIntervalSince(result.occurredAt)) <= 10 else { return }
        outcome = (result.failed ? .failed : .completed, now.addingTimeInterval(result.failed ? 6 : 2.6))
    }
}

extension ConversationStore {
    func primaryActivity(_ progress: TeamProgress) -> TeamActivity {
        let live = TeamActivity.live(snapshot, sending: sending || submittedText != nil || draft.pendingTurnID != nil,
                                     stopping: interrupting, reconnecting: reconnecting, resuming: approval.acknowledged)
        return (live == .idle ? progress.result : live)
            .primary(outstanding: outstanding, branches: progress.items)
    }
}
