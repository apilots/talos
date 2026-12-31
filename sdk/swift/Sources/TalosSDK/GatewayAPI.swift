import Foundation
import TalosModels
import TalosWire

/// Unprojected request and result types shared across HTTP and App Server.
public typealias Wire = GatewaySchema

public struct GatewayAPI: Sendable {
    let transport: any GatewayTransport

    public init(transport: any GatewayTransport) {
        self.transport = transport
    }
}

extension GatewayClient {
    /// All Computer-bound operations use the same authenticated client as the session facade.
    public var api: GatewayAPI { GatewayAPI(transport: HTTPGateway(http: http, access: .computer)) }
}

extension HTTPClient {
    /// Use with the explicit HTTPS origin of an individual Gateway. No Relay header is added.
    public func directGatewayAPI(credential: Credential) -> GatewayAPI {
        var client = scoped(token: credential.token, userID: credential.account.id)
        client.directEndpoint = true
        return GatewayAPI(transport: HTTPGateway(http: client, access: .account))
    }
}

struct HTTPGateway: GatewayTransport {
    enum Access { case anonymous, account, computer }
    let http: HTTPClient
    let access: Access

    init(http: HTTPClient, access: Access) {
        var client = http
        client.detailedErrors = true
        self.http = client
        self.access = access
    }

    static func checkOwner(_ owner: String, params: GatewayValue) throws {
        for value in [params["nodeId"], params["agentRef"]?["nodeId"], params["computerId"],
                      params["source"]?["nodeId"]] {
            if let value, value != .null, value.string != owner { throw ServiceError.invalidRequest }
        }
    }

    func call(_ method: String, params: GatewayValue) async throws -> GatewayValue {
        try Task.checkCancellation()
        let fields: [String: GatewayValue]
        switch params {
        case .object(let values): fields = values
        case .null: fields = [:]
        default: throw ServiceError.invalidRequest
        }
        if method.hasPrefix("auth/login/") {
            return try await http.anonymousScope().specialOperation(method, params: fields)
        }
        guard access != .anonymous else { throw ServiceError.unauthorized }
        func checkedClient() throws -> HTTPClient {
            if let owner = http.nodeID { try Self.checkOwner(owner, params: params) }
            return http
        }
        switch method {
        case "session/activity", "timeline/recover", "turn/start", "turn/retry":
            return try await checkedClient().eventOperation(method, params: fields)
        case "artifact/list", "artifact/publish", "file/list", "file/content", "file/upload",
             "file/preview/prepare", "file/preview/read", "file/preview/close":
            return try await checkedClient().transfer(method, params: fields)
        case "agent/read", "config/get", "config/update", "workspace/doc/read", "workspace/doc/write":
            return try await checkedClient().specialOperation(method, params: fields)
        default:
            return try await http.standardOperation(method, params: fields)
        }
    }
}
