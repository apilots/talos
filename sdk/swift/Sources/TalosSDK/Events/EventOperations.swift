import Foundation
import TalosModels

extension HTTPClient {
    func eventOperation(_ method: String, params: [String: GatewayValue]) async throws -> GatewayValue {
        func required(_ key: String) throws -> String {
            guard let value = params[key]?.string, !value.isEmpty else { throw ServiceError.invalidRequest }
            return value
        }
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        let sessionID = try required("sessionId")
        let data: Data
        switch method {
        case "session/activity":
            guard case .object(let action) = params["action"] else { throw ServiceError.invalidRequest }
            data = try await request("POST", "/v1/sessions/\(GatewayClient.component(sessionID))/activity",
                                     body: encoder.encode(action))
        case "timeline/recover":
            let cursor = try params["afterEventId"].flatMap { $0 == .null ? nil : try required("afterEventId") }
            var limit: UInt64?
            switch params["replayLimit"] {
            case .integer(let value) where value >= 0: limit = UInt64(value)
            case .unsigned(let value): limit = value
            case nil, .null: break
            default: throw ServiceError.invalidRequest
            }
            data = try await request("GET", "/v1/sessions/\(GatewayClient.component(sessionID))/timeline/recovery",
                                     query: Self.replayQuery(cursor: cursor, limit: limit))
        case "turn/start":
            var body = params
            if let nodeID, body["nodeId"] == nil || body["nodeId"] == .null { body["nodeId"] = .string(nodeID) }
            let key = try params["clientRequestId"].flatMap { $0 == .null ? nil : try required("clientRequestId") }
                ?? UUID().uuidString
            body["clientRequestId"] = .string(key)
            data = try await request("POST", "/v1/turns/start", body: encoder.encode(body),
                                     headers: ["idempotency-key": key])
        case "turn/retry":
            let key = try "retry_\(required("clientMessageId"))_\(required("retryOfMessageId"))"
            data = try await request("POST", "/v1/turns/retry", body: encoder.encode(params),
                                     headers: ["idempotency-key": key])
        default: throw GatewayTransportError.unsupported(method)
        }
        return try GatewayClient.decode(data)
    }

    static func replayQuery(cursor: String?, limit: UInt64?) -> [URLQueryItem] {
        var items: [URLQueryItem] = []
        if let cursor { items.append(URLQueryItem(name: "after_event_id", value: cursor)) }
        if let limit { items.append(URLQueryItem(name: "limit", value: String(limit))) }
        return items
    }
}
