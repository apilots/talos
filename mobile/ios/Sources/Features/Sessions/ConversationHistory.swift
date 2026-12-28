import TalosModels

extension SessionSnapshot {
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
            processTimings: processTimings.merging(page.processTimings.filter { included.contains($0.key) }) { current, _ in current }
        )
    }
}
