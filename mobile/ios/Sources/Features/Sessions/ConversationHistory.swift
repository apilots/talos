import AgentsFeature
import TalosModels

extension SessionSnapshot {
    var activeSteerIDs: Set<String> {
        guard let activeTurnID else { return [] }
        return Set(messages.compactMap { message in
            guard message.turnID == activeTurnID, message.role == .user,
                  case .pending = message.steering else { return nil }
            return message.id
        })
    }

    // A stop may rewrite a handoff on an older page. Only page back after a targeted stop.
    func refreshHandoff(turn: String, sessionID: String, service: any SessionHistoryServing) async throws -> Self {
        var result = self
        var visited = Set<String>()
        while !result.completedTurnIDs.contains(turn), let cursor = result.olderCursor,
              visited.insert(cursor).inserted {
            try Task.checkCancellation()
            let page = try await service.olderHistory(sessionID: sessionID, cursor: cursor)
            guard page.historyGeneration == historyGeneration, page.olderCursor != cursor,
                  Set(page.completedTurnIDs).isDisjoint(with: result.completedTurnIDs) else { break }
            result = result.prepending(page, turns: page.completedTurnIDs)
        }
        return result
    }

    // A late background result does not resolve an unrelated live turn.
    func primaryUpdate(previous: SessionSnapshot?) -> SessionSnapshot {
        let settled = activeTurnID.flatMap { id in
            agentReceipts.contains(where: { $0.turnID == id }) ? id : nil
        }
        let previous = previous.flatMap { historyGeneration == $0.historyGeneration ? $0 : nil } ?? self
        guard settled != nil || agentReceipts != previous.agentReceipts else { return self }
        var receipts = agentReceipts
        for index in receipts.indices {
            let row = receipts[index]
            guard row.kind == "activity" || row.kind == "stopped", row.publicText == nil,
                  let old = previous.agentReceipts.first(where: {
                      $0.id == row.id && $0.turnID == row.turnID && $0.requestID == row.requestID
                  }), let text = old.publicText else { continue }
            receipts[index] = AgentReceipt(id: row.id, turnID: row.turnID, requestID: row.requestID,
                kind: row.kind, agentIDs: row.agentIDs, fileIDs: row.fileIDs, text: text,
                occurredAt: old.occurredAt, messageID: row.messageID ?? old.messageID)
        }
        let live = previous.activeTurnID.flatMap { turn -> String? in
            guard activeTurnID == nil, !completedTurnIDs.contains(turn),
                  !receipts.contains(where: { $0.turnID == turn }),
                  receipts.contains(where: { !previous.agentReceipts.contains($0) }) else { return nil }
            return turn
        }
        guard settled != nil || live != nil || receipts != agentReceipts else { return self }
        let source = live == nil ? self : previous
        let completed = settled.flatMap { completedTurnIDs.contains($0) ? nil : [$0] } ?? []
        return SessionSnapshot(
            messages: messages + (live.map { id in previous.messages.filter { $0.turnID == id } } ?? []),
            activeTurnID: settled == nil ? source.activeTurnID : nil,
            waitingForInput: settled == nil && source.waitingForInput, lastEventID: lastEventID,
            completedTurnIDs: completedTurnIDs + completed,
            executions: executions + (live.map { id in previous.executions.filter { $0.turnID == id } } ?? []),
            pendingAction: settled == nil ? source.pendingAction : nil, historyGeneration: historyGeneration, olderCursor: olderCursor,
            acceptsSteering: settled == nil && source.acceptsSteering, queueRevision: source.queueRevision, agentReceipts: receipts,
            processTimings: processTimings, compaction: settled == nil ? source.compaction : nil, turnFailures: turnFailures,
            primaryCompletion: primaryCompletion, cancellationRequested: settled == nil && source.cancellationRequested
        )
    }

    /// Merge only a contiguous window from the same generation. Older pages never own the live tail.
    func preservingHistory(from previous: SessionSnapshot) -> SessionSnapshot {
        guard historyGeneration == previous.historyGeneration, olderCursor != nil,
              let first = completedTurnIDs.first, let index = previous.completedTurnIDs.firstIndex(of: first),
              previous.completedTurnIDs[index...].elementsEqual(completedTurnIDs.prefix(previous.completedTurnIDs.count - index))
        else { return self }
        return prepending(previous, turns: Array(previous.completedTurnIDs.prefix(index)))
    }

    func prepending(_ page: SessionSnapshot, turns: [String]) -> SessionSnapshot {
        let included = Set(turns)
        return SessionSnapshot(
            messages: page.messages.filter { included.contains($0.turnID ?? "") } + messages,
            activeTurnID: activeTurnID, waitingForInput: waitingForInput, lastEventID: lastEventID,
            completedTurnIDs: turns + completedTurnIDs,
            executions: page.executions.filter { included.contains($0.turnID) } + executions,
            pendingAction: pendingAction, historyGeneration: historyGeneration, olderCursor: page.olderCursor,
            acceptsSteering: acceptsSteering, queueRevision: queueRevision,
            agentReceipts: page.agentReceipts.filter { included.contains($0.turnID) } + agentReceipts,
            processTimings: processTimings.merging(page.processTimings.filter { included.contains($0.key) }) { current, _ in current },
            compaction: compaction,
            turnFailures: turnFailures.merging(page.turnFailures.filter { included.contains($0.key) }) { current, _ in current },
            primaryCompletion: primaryCompletion, cancellationRequested: cancellationRequested
        )
    }
}
