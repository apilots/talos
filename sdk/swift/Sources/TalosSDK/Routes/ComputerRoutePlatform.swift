import Foundation
import TalosModels

public enum LocalNetworkPermissionState: Sendable, Equatable {
    case allowed
    case denied
    case verificationUnavailable
}

/// Monotonic + wall clock abstraction for deterministic time-budget and cache testing.
public protocol RouteClock: Sendable {
    var nowUnixSeconds: Int64 { get }
    var nowMonotonicMillis: UInt64 { get }
    func sleep(milliseconds: UInt64) async throws
}

public struct SystemRouteClock: RouteClock {
    public init() {}

    public var nowUnixSeconds: Int64 {
        Int64(Date().timeIntervalSince1970)
    }

    public var nowMonotonicMillis: UInt64 {
        DispatchTime.now().uptimeNanoseconds / 1_000_000
    }

    public func sleep(milliseconds: UInt64) async throws {
        try await Task.sleep(nanoseconds: milliseconds * 1_000_000)
    }
}

/// Context supplied to `RoutePlatformProvider.signSessionCreateProof(_:)` matching
/// `SessionCreateDeviceProof` in the Host restricted ingress verifier.
public struct RouteSessionCreateProofContext: Sendable, Equatable {
    public let challengeId: String
    public let clientNonce: String
    public let computerId: String
    public let hostIncarnation: String
    public let routeId: String
    public let routeKind: RouteKind
    public let origin: String
    public let bindingRevision: UInt64
    public let deviceKeyId: String
    public let grantId: String
    public let grantToken: String
    public let targetSessionId: String
    public let requestedOperations: [RouteOperation]
    public let issuedAt: Int64
    public let expiresAt: Int64
    public let nonce: String
}

/// Context supplied to `RoutePlatformProvider.signRequestProof(_:)` matching
/// `RequestDeviceProof` in the Host restricted ingress verifier.
/// `requestPath` carries the exact wire path and percent-encoded query spelling.
public struct RouteRequestProofContext: Sendable, Equatable {
    public let routeSessionId: String
    public let deviceKeyId: String
    public let computerId: String
    public let routeId: String
    public let routeKind: RouteKind
    public let origin: String
    public let requestPath: String
    public let operation: RouteOperation
    public let targetSessionId: String
    public let issuedAt: Int64
    public let expiresAt: Int64
    public let nonce: String
}

/// Platform injection for local network permissions, network generations, Host proof
/// verification, and device key signing. Keeps platform secrets and crypto outside the wire layer.
public protocol RoutePlatformProvider: Sendable {
    func localNetworkPermission() async -> LocalNetworkPermissionState
    func networkGeneration() async -> UInt64
    func deviceKeyID() async throws -> String
    func verifyHostProof(
        _ challenge: RouteSessionChallengeResponse,
        routeKind: RouteKind,
        expectedOrigin: String,
        expectedHostKeyRef: String,
        clientNonce: String,
        nowUnixSeconds: Int64
    ) async throws -> Bool
    func signSessionCreateProof(_ context: RouteSessionCreateProofContext) async throws -> String
    func signRequestProof(_ context: RouteRequestProofContext) async throws -> String
    func generateNonce() -> String
    func generateRequestID() -> String
}

public extension RoutePlatformProvider {
    func generateNonce() -> String { UUID().uuidString.lowercased() }
    func generateRequestID() -> String { UUID().uuidString.lowercased() }
}

/// Transport for restricted Direct and Tunnel HTTPS origins (strict origin + no redirects + no cookies).
public protocol AlternateOriginTransport: Sendable {
    func canVerifyDirectPeer(origin: String) -> Bool

    func send(
        origin: String,
        routeKind: RouteKind,
        method: String,
        path: String,
        query: [URLQueryItem],
        headers: [String: String],
        body: Data?
    ) async throws -> (Data, Int)

    func streamEvents(
        origin: String,
        routeKind: RouteKind,
        path: String,
        query: [URLQueryItem],
        headers: [String: String]
    ) -> AsyncThrowingStream<ServerEvent, Error>
}

public extension AlternateOriginTransport {
    func canVerifyDirectPeer(origin: String) -> Bool {
        RouteOriginValidator.isApprovedDirectIPLiteral(origin)
    }
}

final class AlternateResponseObserver: @unchecked Sendable {
    private let lock = NSLock()
    private var status: Int?
    private var errorBody = Data()

    func recordStatus(_ code: Int) {
        lock.withLock { status = code }
    }

    func appendErrorByte(_ byte: UInt8) {
        lock.withLock {
            if errorBody.count < 65_536 {
                errorBody.append(byte)
            }
        }
    }

    func snapshot() -> (status: Int, body: Data)? {
        lock.withLock {
            guard let status else { return nil }
            return (status, errorBody)
        }
    }
}

/// Default `URLSession`-backed transport for alternate origins. Rejects redirects,
/// cookies, and credential storage, and maps TLS/redirect/reachability errors strictly.
public final class URLSessionAlternateTransport: AlternateOriginTransport, @unchecked Sendable {
    let session: URLSession

    public init(configuration: URLSessionConfiguration = .ephemeral) {
        let options = configuration.copy() as? URLSessionConfiguration ?? .ephemeral
        options.httpCookieStorage = nil
        options.urlCredentialStorage = nil
        options.urlCache = nil
        options.requestCachePolicy = .reloadIgnoringLocalCacheData
        options.httpAdditionalHeaders = nil
        // Disable all OS/system HTTP, HTTPS, and SOCKS proxies on Direct/Tunnel transports.
        options.connectionProxyDictionary = [:]
        self.session = URLSession(configuration: options, delegate: StrictNoRedirectDelegate(), delegateQueue: nil)
    }

    public func canVerifyDirectPeer(origin: String) -> Bool {
        RouteOriginValidator.isApprovedDirectIPLiteral(origin)
    }

    deinit {
        session.invalidateAndCancel()
    }

    public func send(
        origin: String,
        routeKind: RouteKind,
        method: String,
        path: String,
        query: [URLQueryItem],
        headers: [String: String],
        body: Data?
    ) async throws -> (Data, Int) {
        try await send(
            origin: origin, routeKind: routeKind, method: method, path: path,
            query: query, headers: headers, body: body, observer: nil
        )
    }

    func send(
        origin: String,
        routeKind: RouteKind,
        method: String,
        path: String,
        query: [URLQueryItem],
        headers: [String: String],
        body: Data?,
        observer: AlternateResponseObserver?
    ) async throws -> (Data, Int) {
        let request = try Self.makeRequest(
            origin: origin, routeKind: routeKind, method: method, path: path,
            query: query, headers: headers, body: body
        )
        var receivedStatus: Int?
        var receivedBody = Data()
        do {
            // Only Direct probes need to observe headers before the probe timer fires.
            if observer == nil {
                let (data, response) = try await session.data(for: request)
                try Task.checkCancellation()
                guard let http = response as? HTTPURLResponse else {
                    throw RouteError(.ambiguousPlatformError, routeKind: routeKind)
                }
                guard !(300..<400).contains(http.statusCode) else {
                    throw RouteError(.redirectRejected, routeKind: routeKind)
                }
                return (data, http.statusCode)
            }
            let (bytes, response) = try await session.bytes(for: request)
            defer { bytes.task.cancel() }
            try Task.checkCancellation()
            guard let http = response as? HTTPURLResponse else {
                throw RouteError(.ambiguousPlatformError, routeKind: routeKind)
            }
            let status = http.statusCode
            receivedStatus = status
            observer?.recordStatus(status)
            if (300..<400).contains(status) {
                throw RouteError(.redirectRejected, routeKind: routeKind)
            }
            let isSuccess = (200..<300).contains(status)
            if isSuccess, http.expectedContentLength > 0, http.expectedContentLength <= 65_536 {
                receivedBody.reserveCapacity(Int(http.expectedContentLength))
            }
            for try await byte in bytes {
                try Task.checkCancellation()
                if isSuccess {
                    guard receivedBody.count < 65_536 else { throw RouteError(.hostProofInvalid, routeKind: routeKind) }
                    receivedBody.append(byte)
                } else if receivedBody.count < 65_536 {
                    receivedBody.append(byte)
                    observer?.appendErrorByte(byte)
                } else {
                    break
                }
            }
            try Task.checkCancellation()
            return (receivedBody, status)
        } catch let routeError as RouteError {
            throw routeError
        } catch {
            if Task.isCancelled || error is CancellationError || (error as? URLError)?.code == .cancelled {
                throw CancellationError()
            }
            if let status = receivedStatus {
                if !(200..<300).contains(status) {
                    throw Self.classifyHTTPErrorBody(receivedBody, status: status, routeKind: routeKind)
                }
                throw RouteError(.ambiguousPlatformError, routeKind: routeKind)
            }
            throw Self.classifyTransportError(error, routeKind: routeKind)
        }
    }

    public func streamEvents(
        origin: String,
        routeKind: RouteKind,
        path: String,
        query: [URLQueryItem],
        headers: [String: String]
    ) -> AsyncThrowingStream<ServerEvent, Error> {
        AsyncThrowingStream(bufferingPolicy: .bufferingOldest(256)) { continuation in
            let producer = Task {
                var responseReceived = false
                do {
                    var reqHeaders = headers
                    reqHeaders["Accept"] = "text/event-stream"
                    let request = try Self.makeRequest(
                        origin: origin, routeKind: routeKind, method: "GET", path: path,
                        query: query, headers: reqHeaders, body: nil
                    )
                    let (bytes, response) = try await session.bytes(for: request)
                    defer { bytes.task.cancel() }
                    guard let http = response as? HTTPURLResponse else {
                        throw RouteError(.ambiguousPlatformError, routeKind: routeKind)
                    }
                    if (300..<400).contains(http.statusCode) {
                        throw RouteError(.redirectRejected, routeKind: routeKind)
                    }
                    guard (200..<300).contains(http.statusCode) else {
                        var errorBody = Data()
                        do {
                            for try await byte in bytes {
                                try Task.checkCancellation()
                                guard errorBody.count < 65_536 else { break }
                                errorBody.append(byte)
                            }
                        } catch {
                            if Task.isCancelled || error is CancellationError || (error as? URLError)?.code == .cancelled {
                                throw CancellationError()
                            }
                        }
                        throw Self.classifyHTTPErrorBody(errorBody, status: http.statusCode, routeKind: routeKind)
                    }
                    guard http.mimeType == "text/event-stream" else {
                        throw RouteError(.ambiguousPlatformError, routeKind: routeKind)
                    }
                    responseReceived = true
                    var parser = EventParser()
                    for try await byte in bytes {
                        try Task.checkCancellation()
                        if let event = try parser.consume(byte) {
                            switch continuation.yield(event) {
                            case .enqueued: break
                            case .terminated: return
                            case .dropped: throw ServiceError.network
                            @unknown default: throw ServiceError.invalidResponse
                            }
                        }
                    }
                    continuation.finish()
                } catch let routeError as RouteError {
                    continuation.finish(throwing: routeError)
                } catch let serviceError as ServiceError {
                    continuation.finish(throwing: serviceError)
                } catch {
                    if Task.isCancelled || error is CancellationError || (error as? URLError)?.code == .cancelled {
                        continuation.finish(throwing: CancellationError())
                    } else if responseReceived {
                        continuation.finish(throwing: RouteError(.ambiguousPlatformError, routeKind: routeKind))
                    } else {
                        continuation.finish(throwing: Self.classifyTransportError(error, routeKind: routeKind))
                    }
                }
            }
            continuation.onTermination = { _ in producer.cancel() }
        }
    }

    /// Format the exact wire `requestPath` (percent-encoded path + optional `?query` with `+` as `%2B`)
    /// so `RequestDeviceProof.requestPath` matches the exact URI transmitted by `makeRequest`.
    static func wireRequestPath(_ path: String, query: [URLQueryItem], routeKind: RouteKind) throws -> String {
        guard let route = URLComponents(string: path), route.scheme == nil, route.host == nil,
              route.query == nil, route.fragment == nil, path.hasPrefix("/"), !path.hasPrefix("//"),
              !route.path.split(separator: "/").contains(where: { $0 == "." || $0 == ".." }) else {
            throw RouteError(.originOrPeerMismatch, routeKind: routeKind)
        }
        if query.isEmpty {
            return route.percentEncodedPath
        }
        var parts = URLComponents()
        parts.queryItems = query
        let encodedQuery = parts.percentEncodedQuery?.replacingOccurrences(of: "+", with: "%2B") ?? ""
        return encodedQuery.isEmpty ? route.percentEncodedPath : "\(route.percentEncodedPath)?\(encodedQuery)"
    }

    static func makeRequest(
        origin: String, routeKind: RouteKind, method: String, path: String,
        query: [URLQueryItem], headers: [String: String], body: Data?
    ) throws -> URLRequest {
        try RouteOriginValidator.validateHTTPSOrigin(origin, kind: routeKind)
        if routeKind == .direct && !RouteOriginValidator.isApprovedDirectIPLiteral(origin) {
            throw RouteError(.platformVerificationUnavailable, routeKind: .direct)
        }
        let exactPath = try wireRequestPath(path, query: query, routeKind: routeKind)
        guard let url = URL(string: origin + exactPath) else {
            throw RouteError(.originOrPeerMismatch, routeKind: routeKind)
        }
        var request = URLRequest(url: url)
        request.httpMethod = method
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        if let body {
            request.httpBody = body
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        for (field, value) in headers {
            let lower = field.lowercased()
            // Strict boundary: never send Authorization or Native fallback markers to alternate origins.
            guard lower != "authorization",
                  lower != "x-talos-route-fallback",
                  lower != "x-talos-device-key" else {
                throw RouteError(.originOrPeerMismatch, routeKind: routeKind)
            }
            request.setValue(value, forHTTPHeaderField: field)
        }
        return request
    }

    static func classifyHTTPStatus(_ status: Int, routeKind: RouteKind) -> RouteError {
        switch status {
        case 401: return RouteError(.unauthenticated, routeKind: routeKind)
        case 403: return RouteError(.accessDenied, routeKind: routeKind)
        case 404, 405: return RouteError(.operationNotAllowed, routeKind: routeKind)
        case 409, 410: return RouteError(.grantInvalidOrConsumed, routeKind: routeKind)
        case 502...504: return RouteError(.leaseUnavailableOrExpired, routeKind: routeKind)
        default: return RouteError(.ambiguousPlatformError, routeKind: routeKind)
        }
    }

    static func classifyHTTPErrorBody(_ body: Data, status: Int, routeKind: RouteKind) -> Error {
        if let object = try? JSONSerialization.jsonObject(with: body) as? [String: Any],
           let code = (object["error"] as? [String: Any])?["code"] as? String {
            switch code {
            case "eventCursorExpired": return ServiceError.server(code: "eventCursorExpired")
            case "unauthenticated", "unauthorized": return RouteError(.unauthenticated, routeKind: routeKind)
            case "permissionDenied": return RouteError(.accessDenied, routeKind: routeKind)
            case "accessRevoked": return RouteError(.accessRevoked, routeKind: routeKind)
            case "staleAuthorityEpoch": return RouteError(.staleAuthorityEpoch, routeKind: routeKind)
            case "operationNotAllowed": return RouteError(.operationNotAllowed, routeKind: routeKind)
            case "resourceExpired": return RouteError(.grantInvalidOrConsumed, routeKind: routeKind)
            case "conflict": return RouteError(.conflictingRouteMode, routeKind: routeKind)
            case "serviceUnavailable": return RouteError(.leaseUnavailableOrExpired, routeKind: routeKind)
            default: break
            }
        }
        return classifyHTTPStatus(status, routeKind: routeKind)
    }

    static func classifyTransportError(_ error: Error, routeKind: RouteKind) -> Error {
        if Task.isCancelled || error is CancellationError { return CancellationError() }
        if let urlError = error as? URLError {
            switch urlError.code {
            case .cancelled:
                return CancellationError()
            case .timedOut:
                return RouteError(.reachabilityTimeout, routeKind: routeKind)
            case .cannotConnectToHost:
                return RouteError(.connectionRefused, routeKind: routeKind)
            case .cannotFindHost, .notConnectedToInternet, .dnsLookupFailed:
                return RouteError(.noLocalRoute, routeKind: routeKind)
            case .serverCertificateUntrusted, .serverCertificateHasBadDate,
                 .serverCertificateHasUnknownRoot, .serverCertificateNotYetValid,
                 .clientCertificateRejected, .clientCertificateRequired, .secureConnectionFailed,
                 .appTransportSecurityRequiresSecureConnection:
                return RouteError(.tlsVerificationFailed, routeKind: routeKind)
            case .httpTooManyRedirects, .redirectToNonExistentLocation:
                return RouteError(.redirectRejected, routeKind: routeKind)
            default:
                // Mid-connection drops (including .networkConnectionLost) are ambiguous and fail closed.
                return RouteError(.ambiguousPlatformError, routeKind: routeKind)
            }
        }
        return RouteError(.ambiguousPlatformError, routeKind: routeKind)
    }
}

private final class StrictNoRedirectDelegate: NSObject, URLSessionTaskDelegate {
    func urlSession(
        _ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void
    ) {
        completionHandler(nil)
    }
}
