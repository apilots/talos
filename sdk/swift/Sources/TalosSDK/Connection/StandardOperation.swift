import Foundation
import TalosModels

extension HTTPClient {
    /// Resolve path arguments before projecting the remainder into a query or JSON body.
    func standardOperation(_ method: String, params: [String: GatewayValue]) async throws -> GatewayValue {
        let request = try bind(method, params: params)
        if method == "computer/local", routeGuard != nil {
            // On a bound route this literal names the selected Gateway, not a directory entry.
            return try GatewayClient.decode(await self.request(request.route.verb, request.route.path))
        }
        let client = try request.route.scope == .root ? accountScope() : self
        if let owner = client.nodeID { try HTTPGateway.checkOwner(owner, params: .object(params)) }
        let data = try await client.request(request.route, query: request.query, body: request.body)
        return try GatewayClient.decode(data)
    }

    struct Binding {
        let route: GatewayRoute
        let query: [URLQueryItem]
        let body: Data?
    }

    func bind(_ method: String, params: [String: GatewayValue]) throws -> Binding {
        var pathKeys = Set<String>()
        let route = try GatewayRoute.resolve(method) { selector in
            let keys = selector.components(separatedBy: ".")
            pathKeys.insert(keys[0])
            var value = GatewayValue.object(params)
            for key in keys {
                guard let child = value[key] else { throw ServiceError.invalidRequest }
                value = child
            }
            guard let id = value.string else { throw ServiceError.invalidRequest }
            return id
        }
        var fields = params
        if route.mode == .jsonRest || route.mode == .queryRest {
            for key in pathKeys { fields.removeValue(forKey: key) }
        }
        if route.scope == .computer, let nodeID {
            if let explicit = fields["nodeId"], explicit != .null, explicit.string != nodeID {
                throw ServiceError.invalidRequest
            }
            fields["nodeId"] = .string(nodeID)
        }
        switch route.mode {
        case .none:
            return Binding(route: route, query: [], body: nil)
        case .query, .queryRest:
            let query = try fields.keys.sorted().compactMap { key -> URLQueryItem? in
                guard let value = fields[key], value != .null else { return nil }
                let text: String
                switch value {
                case .array(let kinds) where key == "kinds" && ["memory/entry/list", "memory/search"].contains(method):
                    guard !kinds.isEmpty else { return nil }
                    text = try kinds.map { item in
                        guard let kind = item.string, !kind.contains(",") else { throw ServiceError.invalidRequest }
                        return kind
                    }.joined(separator: ",")
                case .string(let v): text = v
                case .bool(let v): text = String(v)
                case .integer(let v): text = String(v)
                case .unsigned(let v): text = String(v)
                case .number(let v) where v.isFinite: text = String(v)
                default: throw ServiceError.invalidRequest
                }
                return URLQueryItem(name: key, value: text)
            }
            return Binding(route: route, query: query, body: nil)
        case .json, .jsonRest, .rpcDispatch:
            if route.mode == .rpcDispatch {
                fields = ["method": .string(method), "params": .object(fields)]
            }
            let encoder = JSONEncoder()
            encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
            return Binding(route: route, query: [], body: try encoder.encode(fields))
        }
    }
}
