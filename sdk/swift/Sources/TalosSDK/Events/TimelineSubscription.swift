import Foundation
import TalosModels
import TalosWire

/// Notifications share a single ordered stream. Only timeline records are replayed.
/// Reload queue and automation state when reconnecting.
public enum TimelineNotification: Sendable {
    case timeline(method: String, record: Wire.TimelineEvent)
    case activeTurnChanged(activeTurn: Wire.TimelineActiveTurn?, latestEventID: String?)
    case automationChanged
    case messageQueueChanged(revision: UInt64)
}

public struct TimelineTermination: Error, Equatable, Sendable, Decodable {
    public let reason: String
    public let message: String
    public let error: GatewayValue?

    var canRecover: Bool {
        ["interrupted", "lagged", "slow_consumer"].contains(reason)
            && (error == nil || error?["code"]?.string == "serviceUnavailable")
    }
}

public struct TimelineSubscription: Sendable {
    /// SSE has no server-issued ID or high-water mark. Its ID is local to this handle.
    public let subscriptionID: String
    public let sessionID: String
    public let highWaterMarkEventID: String?
    public let events: AsyncThrowingStream<TimelineNotification, Error>
    private let control: SubscriptionControl

    @discardableResult
    public func unsubscribe() async throws -> Bool {
        try await control.stop()
    }

    init(id: String, sessionID: String, highWaterMark: String? = nil,
         unsubscribe: @escaping @Sendable () async throws -> Bool = { true },
         read: @escaping @Sendable (TimelineSink) async throws -> Void) {
        subscriptionID = id
        self.sessionID = sessionID
        highWaterMarkEventID = highWaterMark
        let (stream, output) = AsyncThrowingStream<TimelineNotification, Error>.makeStream(
            bufferingPolicy: .bufferingOldest(256))
        events = stream
        let control = SubscriptionControl(unsubscribe: unsubscribe, output: output)
        self.control = control
        let task = Task {
            do {
                try await read(TimelineSink(sessionID: sessionID, output: output))
                await control.completed()
            } catch {
                output.finish(throwing: error)
            }
        }
        output.onTermination = { _ in
            task.cancel()
            Task { _ = try? await control.stop() }
        }
    }
}

private actor SubscriptionControl {
    let unsubscribe: @Sendable () async throws -> Bool
    var output: AsyncThrowingStream<TimelineNotification, Error>.Continuation?

    init(unsubscribe: @escaping @Sendable () async throws -> Bool,
         output: AsyncThrowingStream<TimelineNotification, Error>.Continuation) {
        self.unsubscribe = unsubscribe
        self.output = output
    }

    func completed() {
        let continuation = output
        output = nil
        continuation?.finish()
    }

    func stop() async throws -> Bool {
        guard output != nil else { return false }
        completed()
        return try await unsubscribe()
    }
}

struct TimelineSink: Sendable {
    let sessionID: String
    let output: AsyncThrowingStream<TimelineNotification, Error>.Continuation

    /// Return false only for a clean end. EOF without termination is an interruption.
    func receive(_ method: String, _ value: GatewayValue) throws -> Bool {
        let notification: TimelineNotification
        if let target = value["sessionId"], target != .string(sessionID) { throw ServiceError.invalidResponse }
        switch method {
        case "subscription/terminated":
            guard let end = try? value.decode(TimelineTermination.self) else { throw ServiceError.invalidResponse }
            if end.error == nil, end.reason == "completed" || end.reason == "session_deleted" { return false }
            throw end
        case "session/activeTurnChanged":
            struct Status: Decodable {
                let activeTurn: Wire.TimelineActiveTurn?
                let latestEventId: String?
            }
            guard value["sessionId"] != nil, let state = try? value["state"]?.decode(Status.self),
                  state.activeTurn.map({ $0.identity.sessionId == sessionID }) ?? true else {
                throw ServiceError.invalidResponse
            }
            notification = .activeTurnChanged(activeTurn: state.activeTurn, latestEventID: state.latestEventId)
        case "automation/changed":
            guard value["sessionId"] != nil else { throw ServiceError.invalidResponse }
            notification = .automationChanged
        case "messageQueue/changed":
            guard value["sessionId"] != nil, let revision = try? value["revision"]?.decode(UInt64.self) else {
                throw ServiceError.invalidResponse
            }
            notification = .messageQueueChanged(revision: revision)
        case let name where name.hasPrefix("timeline/"):
            guard let record = try? value.decode(Wire.TimelineEvent.self) else {
                throw ServiceError.invalidResponse
            }
            try record.validateSession(sessionID)
            notification = .timeline(method: name, record: record)
        default: return true
        }
        switch output.yield(notification) {
        case .enqueued: return true
        case .terminated: throw CancellationError()
        case .dropped: throw TimelineTermination(reason: "lagged", message: "Timeline consumer fell behind.", error: nil)
        @unknown default: throw ServiceError.invalidResponse
        }
    }

    static let interrupted = TimelineTermination(reason: "interrupted", message: "Timeline stream closed.", error: nil)
}

extension Wire.TimelineEvent {
    func validateSession(_ sessionID: String) throws {
        let identity: Wire.AgentTurnRef
        switch event {
        case .agent(let event): identity = event.identity
        case .systemNotice(let notice): identity = notice.identity
        }
        guard !eventId.isEmpty, identity.sessionId == sessionID else { throw ServiceError.invalidResponse }
    }
}
