import TalosModels
import TalosWire

extension GatewayClient {
    /// Follow persisted events after the latest stable history, or a previously applied cursor.
    /// Return false from the handler to stop. A clean end stops immediately. An interruption
    /// beyond the recovery budget is surfaced to the caller. Refresh non-replayed state separately.
    public func followTimeline(
        sessionID: String, afterEventID: String? = nil, maxRecoveries: Int = 3,
        receive: (Wire.TimelineEvent) async -> Bool
    ) async throws {
        guard maxRecoveries >= 0 else { throw ServiceError.invalidRequest }
        var cursor = afterEventID
        var completed: Int64?
        if cursor == nil {
            let history = try await api.sessionHistory(.init(sessionId: sessionID, sort: .value(.desc)))
            cursor = history.lastStableEventId.value
            completed = history.data.map(\.completedEventSeq).max()
        }
        // Seed the boundary even if the first stream closes before delivering a record.
        let boundary = cursor.flatMap { $0.hasPrefix("ev_") ? Int64($0.dropFirst(3)) : nil }
        var sequence = [boundary, completed].compactMap { $0 }.max()
        func apply(_ record: Wire.TimelineEvent) async throws -> Bool {
            try Task.checkCancellation()
            try record.validateSession(sessionID)
            // Event sequence is monotonic within a session, including across replay pages.
            if let sequence, record.eventSeq <= sequence { return true }
            sequence = record.eventSeq
            if record.eventId == cursor { return true }
            cursor = record.eventId
            return await receive(record)
        }

        var remaining = maxRecoveries
        while true {
            try Task.checkCancellation()
            let subscription = try subscribeTimeline(sessionID: sessionID, sinceEventID: cursor, closeWhenIdle: false)
            do {
                for try await notification in subscription.events {
                    if case .timeline(_, let event) = notification, try await !apply(event) {
                        try await subscription.unsubscribe()
                        return
                    }
                }
                try Task.checkCancellation()
                return
            } catch let end as TimelineTermination where remaining > 0 && end.canRecover {
                remaining -= 1
            } catch ServiceError.network where remaining > 0 {
                remaining -= 1
            }
            // Pagination tokens can differ from the last delivered event ID.
            var page = cursor
            var visited = Set([page].compactMap { $0 })
            while true {
                try Task.checkCancellation()
                let replay = try await api.timelineRecover(.init(
                    afterEventId: page.map(GatewayField.value) ?? .absent, sessionId: sessionID
                )).replay
                for event in replay.events {
                    if try await !apply(event) { return }
                }
                guard let next = replay.nextCursor.value else {
                    cursor = replay.highWaterMarkEventId.value ?? cursor
                    break
                }
                guard !next.isEmpty, visited.insert(next).inserted else { throw ServiceError.invalidResponse }
                page = next
            }
        }
    }
}
