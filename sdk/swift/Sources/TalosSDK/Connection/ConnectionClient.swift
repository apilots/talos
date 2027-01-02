import TalosModels
import Foundation

/// The Gateway and Cloud 0.1.3 support browser login, but no native mobile kind.
/// Identify the initiating app explicitly while using the browser ceremony.
public struct BrowserLoginProfile: Sendable {
    public static let standard = BrowserLoginProfile(clientName: "Talos Swift", host: "cloud.talos.love")
    public let clientName: String
    public let host: String

    public init(clientName: String, host: String) {
        self.clientName = clientName
        self.host = host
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

public struct ConnectionDevice: Decodable, Sendable, Equatable {
    public let deviceKeyId: String
    public let current: Bool
    public let createdAt: Int64
    public let revokedAt: Int64?
}

public struct ConnectionClient: ConnectionService {
    private let http: HTTPClient
    private let profile: BrowserLoginProfile
    private let routeManagers = BoundRouteManagers()
    private let routes: (any ComputerRequestPlatform)?

    private let network: DeviceNetwork?

    /// Explicit pins take precedence over automatic same-account device authorization.
    public init(
        http: HTTPClient = HTTPClient(), profile: BrowserLoginProfile = .standard,
        routes: (any ComputerRequestPlatform)? = nil, automaticDevice: Bool = false
    ) {
        self.routes = routes
        network = automaticDevice && routes == nil ? DeviceNetwork(managers: routeManagers) : nil
        var client = http
        client.routeOwners = routeManagers
        self.http = client
        self.profile = profile
    }

    /// Fence existing bindings when the app restores, replaces or clears its saved login.
    public func updateSession(_ credential: Credential?) {
        routeManagers.retainSession(credential)
    }

    public var loginAPI: GatewayAPI { GatewayAPI(transport: HTTPGateway(http: http, access: .anonymous)) }

    public func api(credential: Credential) -> GatewayAPI {
        GatewayAPI(transport: HTTPGateway(http: authenticated(credential), access: .account))
    }

    /// Bind the same transport and credential to a single directory entry.
    public func gateway(for computer: Computer, credential: Credential) -> GatewayClient {
        boundGateway(computer.id, credential: credential)
    }

    private func boundGateway(_ id: String, credential: Credential) -> GatewayClient {
        let automatic = network.map { network in
            let storage = AutomaticDeviceKey(origin: http.originURL, accountID: credential.account.id)
            return RouteDevice(loadKey: { try storage.load() }, network: network,
                               isCurrent: routeManagers.login.guardFor(credential))
        }
        let manager = (routes ?? automatic).map { platform in
            routeManagers.manager(http: http, credential: credential, computerID: id, platform: platform)
        }
        return GatewayClient(
            http: http, token: credential.token, userID: credential.account.id, nodeID: id, routeManager: manager
        )
    }

    /// Bind the same transport and credential to a Computer ID without probing or provisioning.
    public func forComputer(_ id: String, credential: Credential) throws -> GatewayClient {
        guard HTTPClient.safeHeader(id), id.count <= 128,
              HTTPClient.safeHeader(credential.token), !credential.account.id.isEmpty else {
            throw ServiceError.invalidRequest
        }
        return boundGateway(id, credential: credential)
    }

    /// Bind the same transport and credential to a directory Computer entry.
    public func forComputer(_ computer: Computer, credential: Credential) throws -> GatewayClient {
        try forComputer(computer.id, credential: credential)
    }

    /// Opt-in feat-075 Stage 5 binding attaching a scoped `ComputerConnectionManager`.
    public func forComputer(
        _ id: String, credential: Credential, routes: ComputerConnectionManager
    ) throws -> GatewayClient {
        guard HTTPClient.safeHeader(id), id.count <= 128,
              HTTPClient.safeHeader(credential.token), !credential.account.id.isEmpty,
              self.routes == nil, network == nil, routes.computerID == id,
              routes.accountID == credential.account.id,
              routes.controlOrigin == http.originURL,
              routes.matchesCredential(credential) else {
            throw ServiceError.invalidRequest
        }
        try routeManagers.register(routes)
        return GatewayClient(
            http: http, token: credential.token, userID: credential.account.id, nodeID: id, routeManager: routes
        )
    }

    /// Opt-in feat-075 Stage 5 binding for a directory Computer entry.
    public func forComputer(
        _ computer: Computer, credential: Credential, routes: ComputerConnectionManager
    ) throws -> GatewayClient {
        try forComputer(computer.id, credential: credential, routes: routes)
    }

    /// Negotiated discovery supporting `relay: false` with `computerRoutes` v1 while preserving strict checks.
    public func checkServiceNegotiated(
        policy: ClientNegotiationPolicy = .v1Remote(lanDirect: true, nativeControl: false)
    ) async throws -> NegotiatedRouteMode {
        let health = try await http.health()
        guard health.status == "healthy", health.service == "talos-connections",
              health.authEnabled, let url = health.cloudAuthURL, profile.accepts(url) else {
            throw RouteError(.malformedDiscovery)
        }
        // Only the policy used by the automatic Computer bindings can populate their cache.
        let shared = (routes != nil || network != nil) && policy == .v1Remote(lanDirect: true, nativeControl: false)
        let discovery = shared ? routeManagers.discovery : RouteDiscovery()
        return try await discovery.negotiate(http, policy: policy, refresh: true)
    }

    public func checkService() async throws {
        if routes != nil || network != nil {
            do {
                _ = try await checkServiceNegotiated()
                return
            } catch {
                throw HTTPClient.failure(error)
            }
        }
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
            "client_name": profile.clientName, "client_kind": "web"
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

    public func listDevices(_ credential: Credential) async throws -> [ConnectionDevice] {
        struct Directory: Decodable { let devices: [ConnectionDevice] }
        let directory: Directory = try await authenticated(credential).get("/v1/connections/devices")
        return directory.devices
    }

    public func revokeDevice(_ credential: Credential, deviceKeyId: String) async throws {
        struct Confirmation: Decodable { let revoked: Bool }
        let prefix = "ed25519-pub:"
        let key = deviceKeyId.dropFirst(prefix.count)
        guard deviceKeyId.hasPrefix(prefix), !key.isEmpty, deviceKeyId.utf8.count <= 80,
              key.allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "-" || $0 == "_") }) else {
            throw ServiceError.invalidRequest
        }
        let path = "/v1/connections/devices/" + (try GatewayClient.component(deviceKeyId))
        let data = try await authenticated(credential).request("DELETE", path)
        let result: Confirmation = try GatewayClient.decode(data)
        guard result.revoked else { throw ServiceError.invalidResponse }
        await routeManagers.revoke(accountID: credential.account.id, deviceKeyID: deviceKeyId)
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

/// Pin one negotiated mode across discovery and all Computers of a configured client.
actor RouteDiscovery {
    private var mode: NegotiatedRouteMode?

    func negotiate(
        _ http: HTTPClient, policy: ClientNegotiationPolicy, refresh: Bool = false
    ) async throws -> NegotiatedRouteMode {
        if !refresh, let mode { return mode }
        struct DiscoveryCapabilities: Decodable {
            let relay: Bool
            let computerRoutes: ComputerRouteCapabilities?
        }
        let data: Data
        do {
            data = try await http.unauthenticatedCapabilitiesData()
        } catch let error as ServiceError {
            switch error {
            case .unauthorized: throw RouteError(.unauthenticated)
            case .forbidden: throw RouteError(.accessDenied)
            case .unavailable: throw RouteError(.leaseUnavailableOrExpired)
            case .network: throw RouteError(.transportLostBeforeDispatch)
            default: throw RouteError(.malformedDiscovery)
            }
        }
        let caps: DiscoveryCapabilities
        do {
            caps = try JSONDecoder().decode(DiscoveryCapabilities.self, from: data)
        } catch let routeError as RouteError {
            throw routeError
        } catch {
            throw RouteError(.malformedDiscovery)
        }
        let candidate = try negotiateComputerRoutes(relay: caps.relay, advertised: caps.computerRoutes, policy: policy)
        if let mode, mode != candidate { throw RouteError(.conflictingRouteMode) }
        mode = candidate
        return candidate
    }
}

/// Instance-scoped ownership table for `ComputerConnectionManager`s bound via a `ConnectionClient`.
/// Avoids any global/static leakage while enforcing shared manager ownership per `(issuer, account, computer)`.
final class BoundRouteManagers: @unchecked Sendable {
    private struct Key: Hashable {
        let issuer: String
        let accountID: String
        let computerID: String
    }

    let discovery = RouteDiscovery()
    let login = DeviceLogin()
    private let lock = NSLock()
    private var managers: [Key: ComputerConnectionManager] = [:]

    func manager(
        http: HTTPClient, credential: Credential, computerID: String, platform: any ComputerRequestPlatform
    ) -> ComputerConnectionManager {
        let key = Key(issuer: http.originURL.absoluteString, accountID: credential.account.id, computerID: computerID)
        return lock.withLock {
            if let existing = managers[key], existing.matchesCredential(credential) { return existing }
            let manager = ComputerConnectionManager(
                issuer: key.issuer, controlHTTP: http, credential: credential, computerID: computerID, platform: platform
            )
            if let device = platform as? RouteDevice, !device.isCurrent() { return manager }
            if let previous = managers.updateValue(manager, forKey: key) {
                Task { await previous.onLogout() }
            }
            return manager
        }
    }

    func revoke(accountID: String, deviceKeyID: String) async {
        let scoped = lock.withLock { managers.values.filter { $0.accountID == accountID } }
        await withTaskGroup(of: Void.self) { group in
            for manager in scoped {
                group.addTask { await manager.revokeDevice(deviceKeyID) }
            }
        }
    }

    func networkChanged(_ generation: UInt64) {
        for manager in lock.withLock({ Array(managers.values) }) {
            Task { await manager.observedNetworkChange(generation) }
        }
    }

    func retainSession(_ credential: Credential?) {
        lock.withLock {
            login.replace(credential)
            for (key, manager) in managers where credential.map(manager.matchesCredential) != true {
                managers.removeValue(forKey: key)
                Task { await manager.onLogout() }
            }
        }
    }

    func register(_ manager: ComputerConnectionManager) throws {
        let key = Key(issuer: manager.issuer, accountID: manager.accountID, computerID: manager.computerID)
        try lock.withLock {
            if let existing = managers[key], existing !== manager {
                throw ServiceError.invalidRequest
            }
            managers[key] = manager
        }
    }

    func drain(accountID: String, token: String) -> [ComputerConnectionManager] {
        lock.withLock {
            login.end(accountID, token)
            var removed: [ComputerConnectionManager] = []
            for (key, manager) in managers where key.accountID == accountID && manager.matchesToken(token) {
                removed.append(manager)
                managers.removeValue(forKey: key)
            }
            return removed
        }
    }
}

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
