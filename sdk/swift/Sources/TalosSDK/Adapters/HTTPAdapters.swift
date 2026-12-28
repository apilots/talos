import Foundation
import TalosModels
import TalosWire

extension GatewayClient {
    public func getLLM() async throws -> Wire.ConfigResponse {
        try await http.productRequest("GET", "/v1/llm", params: [:])
    }

    public func updateLLM(_ config: Wire.LlmConfig) async throws -> Wire.ConfigResponse {
        try await http.productRequest("PUT", "/v1/llm", params: [:], body: GatewayValue.encode(config))
    }
}

extension HTTPClient {
    /// Handwritten routes whose HTTP body or query differs from the RPC request.
    func specialOperation(_ method: String, params: [String: GatewayValue]) async throws -> GatewayValue {
        func required(_ key: String) throws -> String {
            guard let value = params[key]?.string else { throw ServiceError.invalidRequest }
            return value
        }

        switch method {
        case "auth/login/start", "auth/login/cancel", "auth/login/status":
            let path = "/v1/" + method
            if method == "auth/login/status" {
                let query = [URLQueryItem(name: "login_id", value: try required("login_id"))]
                return try GatewayClient.decode(await request(GatewayRoute("GET", path, .query, .root), query: query))
            }
            let data = try JSONEncoder().encode(params)
            return try GatewayClient.decode(await request(GatewayRoute("POST", path, .json, .root), body: data))
        case "agent/read":
            guard let reference = params["agentRef"], let agent = reference["agentId"]?.string,
                  let node = reference["nodeId"]?.string, !node.isEmpty else { throw ServiceError.invalidRequest }
            let path = "/v1/agents/" + (try GatewayClient.component(agent))
            return try GatewayClient.decode(await request("GET", path, query: [URLQueryItem(name: "nodeId", value: node)]))
        case "config/get":
            let name = params["path"] == nil ? "llm" : try required("path")
            let path = "/v1/config/" + (try GatewayClient.component(name))
            return try await productRequest("GET", path, params: params)
        case "config/update":
            guard let config = params["value"] else { throw ServiceError.invalidRequest }
            return try await productRequest("PUT", "/v1/config", params: params, body: config)
        case "workspace/doc/read", "workspace/doc/write":
            let path = "/v1/workspace/docs/" + (try GatewayClient.component(required("kind")))
            if method == "workspace/doc/read" {
                return try await productRequest("GET", path, params: params)
            }
            let base: GatewayValue
            switch params["expected_version"] {
            case nil, .null: base = .object(["mode": .string("must_not_exist")])
            case .string(let token): base = .object(["mode": .string("match"), "version_token": .string(token)])
            default: throw ServiceError.invalidRequest
            }
            let body = GatewayValue.object(["content": .string(try required("content")), "base_version": base])
            return try await productRequest("PUT", path, params: params, body: body)
        default:
            throw GatewayTransportError.unsupported(method)
        }
    }

    fileprivate func productRequest<Response: Decodable>(
        _ verb: String, _ path: String, params: [String: GatewayValue], body: GatewayValue? = nil
    ) async throws -> Response {
        var query: [URLQueryItem] = []
        for key in ["nodeId", "agentId"] {
            let field = params[key]
            if let field, field != .null, field.string == nil { throw ServiceError.invalidRequest }
            if let target = field?.string ?? (key == "nodeId" ? nodeID : nil) {
                query.append(URLQueryItem(name: key, value: target))
            }
        }
        let bytes = try body.map { try JSONEncoder().encode($0) }
        return try GatewayClient.decode(await request(verb, path, query: query, body: bytes))
    }
}
