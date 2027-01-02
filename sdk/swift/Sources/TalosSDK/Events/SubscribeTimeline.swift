import Foundation
import TalosModels
import TalosWire

extension GatewayClient {
    public func subscribeTimeline(
        sessionID: String, turnID: String? = nil, sinceEventID: String? = nil,
        replayLimit: UInt64? = nil, closeWhenIdle: Bool? = nil, closeOnTerminal: Bool? = nil
    ) throws -> TimelineSubscription {
        let path = "/v1/sessions/\(try Self.component(sessionID))/events"
        var query = HTTPClient.replayQuery(cursor: sinceEventID, limit: replayLimit)
        if let turnID { query.append(URLQueryItem(name: "turn_id", value: turnID)) }
        if let closeWhenIdle { query.append(URLQueryItem(name: "close_when_idle", value: String(closeWhenIdle))) }
        if let closeOnTerminal { query.append(URLQueryItem(name: "close_on_terminal", value: String(closeOnTerminal))) }

        return TimelineSubscription(id: UUID().uuidString, sessionID: sessionID) { [query, routeManager, http] sink in
            do {
                let frames: AsyncThrowingStream<ServerEvent, Error>
                if let routeManager {
                    frames = try await routeManager.subscribeEvents(sessionID: sessionID, query: query)
                } else {
                    frames = http.events(path, query: query)
                }
                for try await frame in frames {
                    try Task.checkCancellation()
                    if frame.data == "[DONE]" { return }
                    guard let method = frame.event else { throw ServiceError.invalidResponse }
                    let record: GatewayValue = try Self.decode(Data(frame.data.utf8))
                    if try !sink.receive(method, record) { return }
                }
            } catch let termination as TimelineTermination {
                throw termination
            } catch {
                throw HTTPClient.failure(error)
            }
            throw TimelineSink.interrupted
        }
    }
}

extension JSONRPCTransport {
    public func subscribeTimeline(
        sessionID: String, turnID: String? = nil, sinceEventID: String? = nil,
        replayLimit: UInt64? = nil, closeWhenIdle: Bool? = nil, closeOnTerminal: Bool? = nil
    ) async throws -> TimelineSubscription {
        guard !sessionID.isEmpty else { throw ServiceError.invalidRequest }
        // Replay can arrive before the subscribe response. Register first and then filter by ID.
        let frames = notifications()
        let response = try await GatewayAPI(transport: self).eventSubscribe(.init(
            closeOnTerminal: closeOnTerminal.map(GatewayField.value) ?? .null,
            closeWhenIdle: closeWhenIdle.map(GatewayField.value) ?? .null,
            replayLimit: replayLimit.map(GatewayField.value) ?? .null, sessionId: sessionID,
            sinceEventId: sinceEventID.map(GatewayField.value) ?? .null,
            turnId: turnID.map(GatewayField.value) ?? .null))
        let id = response.subscriptionId
        guard !id.isEmpty else { throw ServiceError.invalidResponse }
        guard response.sessionId == sessionID else {
            _ = try? await unsubscribeTimeline(id)
            throw ServiceError.invalidResponse
        }
        var highWaterMark: String?
        if case .value(let cursor) = response.highWaterMarkEventId { highWaterMark = cursor }
        return TimelineSubscription(id: id, sessionID: sessionID, highWaterMark: highWaterMark,
                                    unsubscribe: { try await self.unsubscribeTimeline(id) }) { sink in
            for try await frame in frames {
                try Task.checkCancellation()
                guard let params = frame["params"], params["subscriptionId"] == .string(id) else { continue }
                guard let method = frame["method"]?.string else { throw ServiceError.invalidResponse }
                let record = method.hasPrefix("timeline/") ? params["event"] : params
                guard let record else { throw ServiceError.invalidResponse }
                if try !sink.receive(method, record) { return }
            }
            throw TimelineSink.interrupted
        }
    }

    private func unsubscribeTimeline(_ id: String) async throws -> Bool {
        let response = try await GatewayAPI(transport: self).eventUnsubscribe(.init(subscriptionId: id))
        guard response.subscriptionId == id else { throw ServiceError.invalidResponse }
        return response.unsubscribed
    }
}
