import TalosModels
import Foundation

/// The credential and route are immutable for the lifetime of one request or stream.
public struct HTTPClient: Sendable {
    public static let production = URL(string: "https://connections.talos.love")!

    private let origin: URL
    var originURL: URL { origin }
    private let transport: SessionTransport
    var session: URLSession { transport.session }
    private let actor: Actor?
    var desktopAccessToken: String? { actor?.token }
    let nodeID: String?
    private let allowLoopbackHTTP: Bool
    let routeGuard: ComputerConnectionManager?
    var selectedNative: ComputerConnectionManager?
    var routeOwners: BoundRouteManagers?
    var detailedErrors = false
    var externalModelCatalog = false
    var directEndpoint = false

    private struct Actor: Sendable, CustomStringConvertible {
        var description: String { "HTTP actor (redacted)" }
        let token: String
        let userID: String
    }

    public init(origin: URL = production, configuration: URLSessionConfiguration = .ephemeral) {
        self.init(origin: origin, configuration: configuration, delegate: RejectRedirects())
    }

    init(origin: URL, configuration: URLSessionConfiguration, delegate: any URLSessionTaskDelegate,
         allowLoopbackHTTP: Bool = false) {
        self.origin = origin
        let options = configuration.copy() as? URLSessionConfiguration ?? .ephemeral
        options.httpCookieStorage = nil
        options.urlCredentialStorage = nil
        options.urlCache = nil
        options.requestCachePolicy = .reloadIgnoringLocalCacheData
        options.httpAdditionalHeaders = nil
        transport = SessionTransport(options, delegate: delegate)
        actor = nil
        nodeID = nil
        self.allowLoopbackHTTP = allowLoopbackHTTP
        self.routeGuard = nil
    }

    /// Loopback-only HTTP initializer for the package's S3 conformance runner.
    package init(loopbackHTTPOrigin: URL, configuration: URLSessionConfiguration = .ephemeral) throws {
        guard loopbackHTTPOrigin.scheme == "http", loopbackHTTPOrigin.host == "127.0.0.1",
              loopbackHTTPOrigin.port != nil else {
            throw ServiceError.invalidRequest
        }
        self.init(origin: loopbackHTTPOrigin, configuration: configuration, delegate: RejectRedirects(),
                  allowLoopbackHTTP: true)
    }

    private init(root: HTTPClient, actor: Actor?, nodeID: String?, routeGuard: ComputerConnectionManager? = nil) {
        origin = root.origin
        transport = root.transport
        self.actor = actor
        self.nodeID = nodeID
        self.allowLoopbackHTTP = root.allowLoopbackHTTP
        self.routeGuard = routeGuard
        self.routeOwners = root.routeOwners
    }

    func scoped(
        token: String, userID: String, nodeID: String? = nil, routeGuard: ComputerConnectionManager? = nil
    ) -> HTTPClient {
        HTTPClient(root: self, actor: Actor(token: token, userID: userID), nodeID: nodeID, routeGuard: routeGuard)
    }

    /// Credential-free discovery read on the fixed Control origin.
    func unauthenticatedCapabilitiesData() async throws -> Data {
        let root = anonymousScope()
        return try await root.request(GatewayRoute("GET", "/v1/capabilities", .none, .root))
    }

    func anonymousScope() -> HTTPClient {
        var client = HTTPClient(root: self, actor: nil, nodeID: nil)
        client.detailedErrors = detailedErrors
        return client
    }

    func accountScope() throws -> HTTPClient {
        guard let actor else { throw ServiceError.unauthorized }
        var account = scoped(token: actor.token, userID: actor.userID)
        account.detailedErrors = detailedErrors
        return account
    }

    private func cancelEventStreams() async {
        guard let actor else { return }
        // Generated auth/logout and the account facade share the same local invalidation.
        let managers = routeOwners?.drain(accountID: actor.userID, token: actor.token) ?? []
        await withTaskGroup(of: Void.self) { group in
            for manager in managers { group.addTask { await manager.onLogout() } }
        }
        for task in await session.allTasks {
            guard let original = task.originalRequest,
                  original.value(forHTTPHeaderField: "Accept") == "text/event-stream",
                  original.value(forHTTPHeaderField: "Authorization") == "Bearer \(actor.token)"
            else { continue }
            task.cancel()
        }
    }

    func request(_ route: GatewayRoute, query: [URLQueryItem] = [], body: Data? = nil) async throws -> Data {
        guard route.scope != .computer || nodeID != nil || directEndpoint, route.scope != .root || nodeID == nil else {
            throw ServiceError.invalidRequest
        }
        switch route.mode {
        case .none: guard body == nil, query.isEmpty else { throw ServiceError.invalidRequest }
        case .query, .queryRest: guard body == nil else { throw ServiceError.invalidRequest }
        case .json, .jsonRest, .rpcDispatch: guard body != nil, query.isEmpty else { throw ServiceError.invalidRequest }
        }
        if route.path == GatewayRoute.authLogout.path { await cancelEventStreams() }
        return try await request(route.verb, route.path, query: query, body: body)
    }

    func request(
        _ method: String, _ path: String, query: [URLQueryItem] = [],
        body: Data? = nil, headers: [String: String] = [:]
    ) async throws -> Data {
        do {
            if let routeGuard {
                if let data = try await routeGuard.routedRead(method: method, path: path, query: query, body: body) {
                    return data
                }
            }
            let request = try makeRequest(method, path, query, body, headers)
            if let routeGuard, path == GatewayRoute.desktopOpen.path, method == GatewayRoute.desktopOpen.verb {
                return try await routeGuard.openDesktop(request, http: self)
            }
            let (bytes, response) = try await sendProduct(request) { try await $0.data(for: $1) }
            try Task.checkCancellation()
            return try payload(bytes, response, raw: path == "/health")
        } catch {
            throw Self.failure(error)
        }
    }

    func events(
        _ path: String, query: [URLQueryItem] = [], headers: [String: String] = [:]
    ) -> AsyncThrowingStream<ServerEvent, Error> {
        AsyncThrowingStream(bufferingPolicy: .bufferingOldest(256)) { continuation in
            let producer = Task {
                do {
                    var request = try makeRequest("GET", path, query, nil, headers)
                    request.setValue("text/event-stream", forHTTPHeaderField: "Accept")
                    let (bytes, response) = try await sendProduct(request) { try await $0.bytes(for: $1) }
                    defer { bytes.task.cancel() }
                    guard (200..<300).contains(response.statusCode) else {
                        var errorBody = Data()
                        for try await byte in bytes {
                            guard errorBody.count < 65536 else { break }
                            errorBody.append(byte)
                        }
                        throw Self.statusError(response.statusCode, code: Self.errorCode(errorBody))
                    }
                    guard response.mimeType == "text/event-stream" else { throw ServiceError.invalidResponse }
                    var parser = EventParser()
                    for try await byte in bytes {
                        try Task.checkCancellation()
                        if let event = try parser.consume(byte) {
                            // Never silently discard a delta. Resume from the consumer's last applied cursor.
                            switch continuation.yield(event) {
                            case .enqueued: break
                            case .terminated: return
                            case .dropped: throw ServiceError.network
                            @unknown default: throw ServiceError.invalidResponse
                            }
                        }
                    }
                    continuation.finish()
                } catch {
                    continuation.finish(throwing: Self.failure(error))
                }
            }
            continuation.onTermination = { _ in producer.cancel() }
        }
    }

    func sendProduct<T: Sendable>(
        _ request: URLRequest, body: Data? = nil, perform: @escaping @Sendable (URLSession, URLRequest) async throws -> (T, URLResponse)
    ) async throws -> (T, HTTPURLResponse) {
        guard let manager = routeGuard ?? selectedNative else {
            return try await send(request) { try await perform(session, request) }
        }
        // Re-sign each Native read attempt. Keep alternate credentials isolated.
        do {
            return try await send(request) {
                try await manager.executeProduct(
                    request, session: session, body: body, nativeSelected: selectedNative != nil, perform: perform
                )
            }
        } catch let error as RouteError
            where error.kind == .unauthenticated
            && (error.routeKind == .direct || error.routeKind == .tunnel)
            && externalModelCatalog
            && request.httpMethod == "GET"
            && request.url?.path == GatewayRoute.modelList.path {
            guard let actor else { throw error }
            let root = scoped(token: actor.token, userID: actor.userID)
            _ = try await root.verifiedAccount(expectedID: actor.userID)
            try Task.checkCancellation()
            // The verified Cloud account remains signed in. Do not replay a denied call.
            throw ServiceError.server(code: "providerAuthenticationRequired")
        }
    }

    /// Connections can forget a verified actor during a restart.
    /// Re-establish it once before retrying a read. A write requires reconciliation.
    func send<T>(_ request: URLRequest, perform: () async throws -> (T, URLResponse)) async throws
        -> (T, HTTPURLResponse) {
        try Task.checkCancellation()
        let (result, response) = try await perform()
        guard let http = response as? HTTPURLResponse else { throw ServiceError.invalidResponse }
        guard http.statusCode == 401, let actor, request.httpMethod == "GET",
              request.url?.path != GatewayRoute.userCurrent.path else { return (result, http) }
        (result as? URLSession.AsyncBytes)?.task.cancel()
        let root = scoped(token: actor.token, userID: actor.userID)
        _ = try await root.verifiedAccount(expectedID: actor.userID)
        try Task.checkCancellation()
        let (retry, retryResponse) = try await perform()
        guard let http = retryResponse as? HTTPURLResponse else { throw ServiceError.invalidResponse }
        // An ACP catalog can still require provider login after Talos verified this account.
        if externalModelCatalog, http.statusCode == 401, request.url?.path == GatewayRoute.modelList.path {
            throw ServiceError.server(code: "providerAuthenticationRequired")
        }
        return (retry, http)
    }

    func makeRequest(
        _ method: String, _ path: String, _ query: [URLQueryItem], _ body: Data?, _ headers: [String: String]
    ) throws -> URLRequest {
        guard var parts = URLComponents(url: origin, resolvingAgainstBaseURL: false),
              (parts.scheme == "https" || (allowLoopbackHTTP && parts.scheme == "http" && parts.host == "127.0.0.1")),
              parts.host?.isEmpty == false, parts.user == nil, parts.password == nil,
              parts.query == nil, parts.fragment == nil, parts.path == "" || parts.path == "/",
              let route = URLComponents(string: path), route.scheme == nil, route.host == nil,
              route.query == nil, route.fragment == nil, path.hasPrefix("/"), !path.hasPrefix("//"),
              !route.path.split(separator: "/").contains(where: { $0 == "." || $0 == ".." }) else {
            throw ServiceError.invalidRequest
        }
        parts.percentEncodedPath = route.percentEncodedPath
        if !query.isEmpty {
            parts.queryItems = query
            parts.percentEncodedQuery = parts.percentEncodedQuery?.replacingOccurrences(of: "+", with: "%2B")
        }
        guard let url = parts.url else { throw ServiceError.invalidRequest }
        var request = URLRequest(url: url)
        request.httpMethod = method
        if path == "/v1/plugin/install" || path == "/v1/plugin/update" {
            request.timeoutInterval = 900
        }
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        if let body {
            request.httpBody = body
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        for (field, value) in headers {
            let lower = field.lowercased()
            guard (lower == "idempotency-key" || lower == "x-talos-route-fallback" || lower == "x-talos-device-key"
                   || (lower == "x-talos-device-proof" && method == "POST" && actor != nil && nodeID == nil
                       && path.hasPrefix("/v1/computers/") && path.hasSuffix("/resolve"))),
                  Self.safeHeader(value) else {
                throw ServiceError.invalidRequest
            }
            request.setValue(value, forHTTPHeaderField: field)
        }
        if let actor {
            guard Self.safeHeader(actor.token), !actor.userID.isEmpty else { throw ServiceError.invalidRequest }
            request.setValue("Bearer " + actor.token, forHTTPHeaderField: "Authorization")
        }
        if let nodeID {
            guard Self.safeHeader(nodeID), nodeID.count <= 128,
                  query.allSatisfy({ $0.name != "nodeId" || $0.value == nodeID }) else {
                throw ServiceError.invalidRequest
            }
            if let body, let fields = try? JSONSerialization.jsonObject(with: body) as? [String: Any],
               let target = fields["nodeId"], target as? String != nodeID {
                throw ServiceError.invalidRequest
            }
            request.setValue(nodeID, forHTTPHeaderField: "x-talos-computer")
        }
        return request
    }

    static func safeHeader(_ value: String) -> Bool {
        !value.isEmpty && value.utf8.allSatisfy { (33...126).contains($0) }
    }

    func payload(_ data: Data, _ response: HTTPURLResponse, raw: Bool) throws -> Data {
        let success = (200..<300).contains(response.statusCode)
        if raw && success { return data }
        let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        let status = object?["status"] as? String
        if !success || status == "error" {
            if detailedErrors, let envelope = try? JSONDecoder().decode(GatewayValue.self, from: data),
               let failure = GatewayAPIError.decode(envelope["error"], status: response.statusCode) {
                throw failure
            }
            throw Self.statusError(response.statusCode, code: Self.errorCode(data))
        }
        guard status == "success", let result = object?["data"],
              let bytes = try? JSONSerialization.data(withJSONObject: result, options: [.fragmentsAllowed])
        else { throw ServiceError.invalidResponse }
        return bytes
    }

    static func errorCode(_ body: Data) -> String? {
        let object = try? JSONSerialization.jsonObject(with: body) as? [String: Any]
        return (object?["error"] as? [String: Any])?["code"] as? String
    }

    static func statusError(_ status: Int, code: String?) -> ServiceError {
        switch status {
        case 400 where code == nil: return .invalidRequest
        case 401: return .unauthorized
        case 403: return .forbidden
        case 404 where code == nil: return .server(code: "resourceNotFound")
        case 502...504: return .unavailable
        default: break
        }
        switch code {
        case "unauthenticated", "unauthorized": return .unauthorized
        case "permissionDenied", "accessRevoked": return .forbidden
        case "serviceUnavailable": return .unavailable
        case let code? where code.count <= 96 && code.allSatisfy({ $0.isLetter || $0.isNumber || $0 == "_" }):
            return .server(code: code)
        default: return .invalidResponse
        }
    }

    static func failure(_ error: Error) -> Error {
        if Task.isCancelled || error is CancellationError || (error as? URLError)?.code == .cancelled {
            return CancellationError()
        }
        if let routeError = error as? RouteError { return routeError.serviceError }
        if let failure = error as? GatewayAPIError { return failure }
        return error as? ServiceError ?? .network
    }
}

private final class SessionTransport: Sendable {
    let session: URLSession

    init(_ configuration: URLSessionConfiguration, delegate: any URLSessionTaskDelegate) {
        session = URLSession(configuration: configuration, delegate: delegate, delegateQueue: nil)
    }

    deinit { session.invalidateAndCancel() }
}

private final class RejectRedirects: NSObject, URLSessionTaskDelegate {
    func urlSession(
        _ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void
    ) {
        completionHandler(nil)
    }
}
