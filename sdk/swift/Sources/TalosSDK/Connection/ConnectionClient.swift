import Foundation
import TalosModels
import TalosWire

/// The host constrains the browser destination. The calling app chooses its login identity.
public struct BrowserLoginProfile: Sendable {
    public static let standard = BrowserLoginProfile(clientName: "Talos Swift", host: "cloud.talos.love")
    public let clientName: String
    public let host: String
    public let clientKind: Wire.CloudLoginClientKind

    public init(clientName: String, host: String) {
        self.init(clientName: clientName, host: host, clientKind: .web)
    }

    public init(clientName: String, host: String, clientKind: Wire.CloudLoginClientKind) {
        self.clientName = clientName
        self.host = host
        self.clientKind = clientKind
    }

    func accepts(_ url: URL) -> Bool {
        url.scheme == "https" && url.user == nil && url.password == nil
            && url.host?.lowercased() == host.lowercased() && (url.port == nil || url.port == 443)
    }
}

/// Health is returned directly by both the Gateway and Connections.
public struct GatewayHealth: Decodable, Sendable {
    public let status, service: String
    public let timestamp: String?
    public let authEnabled: Bool
    public let cloudAuthURL: URL?

    enum CodingKeys: String, CodingKey {
        case status, service, timestamp
        case authEnabled = "auth_enabled", cloudAuthURL = "cloud_auth_url"
    }
}

extension HTTPClient {
    public func health() async throws -> GatewayHealth {
        try await get("/health")
    }

    /// Build the browser destination without forwarding account credentials.
    public func mcpOAuthCallbackURL(state: String, result: OAuthResult, issuer: String? = nil) throws -> URL {
        var query = [URLQueryItem(name: "state", value: state)]
        switch result {
        case .code(let code): query.append(URLQueryItem(name: "code", value: code))
        case .error(let error): query.append(URLQueryItem(name: "error", value: error))
        }
        if let issuer { query.append(URLQueryItem(name: "iss", value: issuer)) }
        guard !state.isEmpty, let url = try makeRequest("GET", "/v1/mcp/oauth/callback", query, nil, [:]).url
        else { throw ServiceError.invalidRequest }
        return url
    }

    public enum OAuthResult: Sendable {
        case code(String)
        case error(String)
    }
}

/// Common cross-SDK name for a deployment-scoped client with account operations.
/// Preserves full compatibility with `ConnectionClient` and `ConnectionService`.
public typealias TalosClient = ConnectionClient

public struct ConnectionClient: ConnectionService {
    private let http: HTTPClient
    private let profile: BrowserLoginProfile

    public init(http: HTTPClient = HTTPClient(), profile: BrowserLoginProfile = .standard) {
        self.http = http
        self.profile = profile
    }

    public var loginAPI: GatewayAPI { GatewayAPI(transport: HTTPGateway(http: http, access: .anonymous)) }

    public func api(credential: Credential) -> GatewayAPI {
        GatewayAPI(transport: HTTPGateway(http: authenticated(credential), access: .account))
    }

    /// Bind the same transport and credential to a single directory entry.
    public func gateway(for computer: Computer, credential: Credential) -> GatewayClient {
        GatewayClient(http: http, token: credential.token, userID: credential.account.id, nodeID: computer.id)
    }

    /// Bind the same transport and credential to a Computer ID without probing or provisioning.
    public func forComputer(_ id: String, credential: Credential) throws -> GatewayClient {
        guard HTTPClient.safeHeader(id), id.count <= 128,
              HTTPClient.safeHeader(credential.token), !credential.account.id.isEmpty else {
            throw ServiceError.invalidRequest
        }
        return GatewayClient(http: http, token: credential.token, userID: credential.account.id, nodeID: id)
    }

    /// Bind the same transport and credential to a directory Computer entry.
    public func forComputer(_ computer: Computer, credential: Credential) throws -> GatewayClient {
        try forComputer(computer.id, credential: credential)
    }

    public func checkService() async throws {
        let health = try await http.health()
        guard health.status == "healthy", health.service == "talos-connections",
              health.authEnabled, let url = health.cloudAuthURL, profile.accepts(url) else { throw ServiceError.unavailable }
        let capabilities = try await http.capabilities()
        guard capabilities.relay else { throw ServiceError.unavailable }
    }

    public func startLogin() async throws -> LoginAttempt {
        struct Start: Decodable {
            let login_id: String
            let login_url: URL
            let user_code: String
            let expires_at_ms: Int64
            let interval_ms: UInt64
        }
        let result: Start = try await http.post("/v1/auth/login/start", [
            "client_name": profile.clientName, "client_kind": profile.clientKind.rawValue
        ])
        guard !result.login_id.isEmpty, !result.user_code.isEmpty,
              profile.accepts(result.login_url) else { throw ServiceError.invalidResponse }
        return LoginAttempt(
            id: result.login_id, url: result.login_url, userCode: result.user_code,
            expiresAt: Date(timeIntervalSince1970: Double(result.expires_at_ms) / 1000),
            interval: try interval(result.interval_ms)
        )
    }

    public func pollLogin(id: String) async throws -> LoginResult {
        struct Status: Decodable {
            let status: String
            let interval_ms: UInt64?
            let access_token: String?
            let token_type: String?
            let user: User?
        }
        let status: Status = try await http.get("/v1/auth/login/status", [
            URLQueryItem(name: "login_id", value: id)
        ])
        switch status.status {
        case "pending":
            guard let wait = status.interval_ms else { throw ServiceError.invalidResponse }
            return .pending(interval: try interval(wait))
        case "authenticated":
            guard let token = status.access_token, HTTPClient.safeHeader(token),
                  status.token_type?.lowercased() == "bearer", let user = status.user,
                  !user.user_id.isEmpty else { throw ServiceError.invalidResponse }
            guard !user.disabled else { throw ServiceError.forbidden }
            return .authenticated(Credential(account: user.account, token: token))
        case "denied": return .denied
        case "expired": return .expired
        default: throw ServiceError.invalidResponse
        }
    }

    public func cancelLogin(id: String) async throws {
        let result: Acknowledgement = try await http.post("/v1/auth/login/cancel", ["login_id": id])
        guard result.success else { throw ServiceError.invalidResponse }
    }

    public func verify(_ credential: Credential) async throws -> Credential {
        let account = try await authenticated(credential).verifiedAccount(expectedID: credential.account.id)
        return Credential(account: account, token: credential.token)
    }

    public func computers(_ credential: Credential) async throws -> [Computer] {
        struct Node: Decodable {
            let nodeId: String
            let displayName: String
            let ownerUserId: String?
            let available: Bool
        }
        struct Page: Decodable {
            let data: [Node]
            let nextCursor: String?
        }

        let client = authenticated(credential)
        var computers: [Computer] = []
        var seen = Set<String>()
        var cursors = Set<String>()
        var query: [URLQueryItem] = []
        while true {
            try Task.checkCancellation()
            let page: Page = try await client.call(.computerList, query)
            for node in page.data {
                if let owner = node.ownerUserId, owner != credential.account.id { throw ServiceError.forbidden }
                guard seen.insert(node.nodeId).inserted else { continue }
                guard HTTPClient.safeHeader(node.nodeId), node.nodeId.count <= 128 else {
                    throw ServiceError.invalidResponse
                }
                computers.append(Computer(id: node.nodeId, name: node.displayName, available: node.available))
            }
            guard let cursor = page.nextCursor else { return computers }
            guard !cursor.isEmpty, cursors.insert(cursor).inserted else { throw ServiceError.invalidResponse }
            query = [URLQueryItem(name: "cursor", value: cursor)]
        }
    }

    public func logout(_ credential: Credential) async throws {
        let result: Acknowledgement = try await authenticated(credential).call(.authLogout)
        guard result.success else { throw ServiceError.invalidResponse }
    }

    private func authenticated(_ credential: Credential) -> HTTPClient {
        http.scoped(token: credential.token, userID: credential.account.id)
    }

    private func interval(_ milliseconds: UInt64) throws -> TimeInterval {
        guard milliseconds > 0, milliseconds <= 86_400_000 else { throw ServiceError.invalidResponse }
        return Double(milliseconds) / 1000
    }
}

private struct Acknowledgement: Decodable { let success: Bool }

private struct User: Decodable {
    let user_id: String
    let username: String
    let disabled: Bool

    var account: Account { Account(id: user_id, username: username) }
}

extension HTTPClient {
    func verifiedAccount(expectedID: String) async throws -> Account {
        struct Current: Decodable { let user: User }
        let current: Current = try await call(.userCurrent)
        guard current.user.user_id == expectedID else { throw ServiceError.unauthorized }
        guard !current.user.disabled else { throw ServiceError.forbidden }
        return current.user.account
    }

    fileprivate func call<T: Decodable>(_ route: GatewayRoute, _ query: [URLQueryItem] = []) async throws -> T {
        try decode(await request(route, query: query))
    }

    fileprivate func get<T: Decodable>(_ path: String, _ query: [URLQueryItem] = []) async throws -> T {
        try decode(await request("GET", path, query: query))
    }

    fileprivate func post<T: Decodable>(_ path: String, _ body: [String: String]? = nil) async throws -> T {
        let data = try body.map { try JSONEncoder().encode($0) }
        return try decode(await request("POST", path, body: data))
    }

    private func decode<T: Decodable>(_ bytes: Data) throws -> T {
        do { return try JSONDecoder().decode(T.self, from: bytes) }
        catch { throw ServiceError.invalidResponse }
    }
}
