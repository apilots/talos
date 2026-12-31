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
        if cursor == nil {
            cursor = try await api.sessionHistory(.init(sessionId: sessionID)).lastStableEventId.value
        }
        var sequence: Int64?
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
            let subscription = try subscribeTimeline(sessionID: sessionID, sinceEventID: cursor)
            do {
                for try await notification in subscription.events {
                    if case .timeline(_, let event) = notification, try await !apply(event) {
                        try await subscription.unsubscribe()
                        return
                    }
                }
                try Task.checkCancellation()
                return
            } catch let end as TimelineTermination where remaining > 0 && end.reason == "interrupted" {
                remaining -= 1
            } catch ServiceError.network where remaining > 0 {
                remaining -= 1
            }
            while true {
                try Task.checkCancellation()
                let previous = cursor
                let replay = try await api.timelineRecover(.init(
                    afterEventId: cursor.map(GatewayField.value) ?? .absent, sessionId: sessionID
                )).replay
                for event in replay.events {
                    if try await !apply(event) { return }
                }
                guard let next = replay.nextCursor.value else {
                    cursor = replay.highWaterMarkEventId.value ?? cursor
                    break
                }
                guard next != previous, next == cursor else { throw ServiceError.invalidResponse }
            }
        }
    }
}
