import CryptoKit
import Foundation
import TalosModels

/// Scoped per `(issuer, accountID, computerID)` manager implementing feat-075 Stage 5
/// route negotiation, LAN Direct selection, coalesced probing/demand, trust enforcement,
/// and fail-closed isolation across Native and Cloudflare deployments.
public actor ComputerConnectionManager {
    public struct ActiveRouteObservation: Sendable, Equatable {
        public let routeKind: RouteKind
        public let origin: String?
        public let routeID: String?
        public let sessionID: String?
    }

    private struct ResolveKey: Hashable {
        let scopeGeneration: UInt64
        let deviceKeyID: String
        let sessionID: String
        let operations: [RouteOperation]
        let lanDirectVersion: UInt32?
        let networkGeneration: UInt64
    }

    fileprivate struct SuppressionKey: Hashable, Sendable {
        let routeID: String
        let revision: UInt64
        let networkGeneration: UInt64
    }

    fileprivate struct SessionKey: Hashable, Sendable {
        let deviceKeyID: String
        let sessionID: String
        let operation: RouteOperation
        let routeKind: RouteKind
        let origin: String
        let deploymentRevision: UInt64
        let bindingRevision: UInt64
        let hostIncarnation: String
        let authorityEpoch: String
        let hostKeyRef: String?
        let routeID: String
        let networkGeneration: UInt64
    }

    private enum DirectAdmissionError: Error {
        case probeMissed(RouteError)
        case hardStop(Error)
    }

    private struct ActiveStreamHandle {
        let routeKind: RouteKind
        let task: Task<Void, Never>
        let finish: @Sendable (Error) -> Void
    }

    private struct CachedResolveEntry {
        let response: ResolveComputerRouteResponse
        var lastAccess: UInt64
    }

    private struct CachedSession {
        let response: CreateRouteSessionResponse
        let origin: String
        let scopeGeneration: UInt64
        var lastAccess: UInt64
    }

    private struct SuppressionEntry {
        let untilMs: UInt64
        var lastAccess: UInt64
    }

    private struct DemandKey: Hashable {
        let scopeGeneration: UInt64
        let deviceKeyID: String
        let sessionID: String
        let operations: [RouteOperation]
    }

    private struct InflightResolve {
        let id: UUID
        var waiters: [UUID: CheckedContinuation<ResolveComputerRouteResponse, Error>]
        var task: Task<Void, Never>?
    }

    private struct InflightAdmission {
        let id: UUID
        var waiters: [UUID: CheckedContinuation<CreateRouteSessionResponse, Error>]
        var task: Task<Void, Never>?
    }

    private struct InflightDemand {
        let id: UUID
        let deviceKeyID: String
        let scopeGeneration: UInt64
        var waiters: [UUID: CheckedContinuation<AcquireRouteDemandResponse, Error>]
        var task: Task<Void, Never>?
    }

    private struct ActiveDemand {
        let key: DemandKey
        let response: AcquireRouteDemandResponse
        let deviceKeyID: String
        let scopeGeneration: UInt64
        var holders: Set<UUID>
        var expiresAt: Int64
    }

    public let issuer: String
    private let controlHTTP: HTTPClient
    private var nativeHTTP: HTTPClient {
        var client = controlHTTP.scoped(token: credential.token, userID: accountID, nodeID: computerID)
        client.selectedNative = self
        return client
    }
    private let credential: Credential
    public let accountID: String
    public let computerID: String
    let controlOrigin: URL
    private let policy: ClientNegotiationPolicy
    private let platform: any RoutePlatformProvider
    private var automaticDevice: RouteDevice? {
        guard let device = platform as? RouteDevice, device.automatic else { return nil }
        return device
    }

    private let alternateTransport: any AlternateOriginTransport
    private let clock: any RouteClock
    private let coldProbeBudgetMs: UInt64
    private let suppressionTTLMs: UInt64
    private let operationDeadlineMs: UInt64
    private let maxCacheEntries: Int

    private let discovery: RouteDiscovery
    private var negotiatedMode: NegotiatedRouteMode?
    private var scopeGeneration: UInt64 = 1
    private var loggedOut = false
    private var negotiatedDeviceID: String?
    private var knownNetworkGeneration: UInt64?
    private var cacheTick: UInt64 = 0

    private var cachedResolves: [ResolveKey: CachedResolveEntry] = [:]
    private var inflightResolves: [ResolveKey: InflightResolve] = [:]
    private var inflightAdmissions: [SessionKey: InflightAdmission] = [:]
    private var inflightDemands: [DemandKey: InflightDemand] = [:]
    private var abandonedDemandTasks: [UUID: Task<Void, Never>] = [:]
    private var suppressedDirectUntilMs: [SuppressionKey: SuppressionEntry] = [:]
    private var sessions: [SessionKey: CachedSession] = [:]
    private var activeDemands: [String: ActiveDemand] = [:]
    private struct ProductCancellation {
        var networkBound: Bool
        let cancel: @Sendable () -> Void
    }
    private struct DesktopIssuer {
        let streamID: String
        let generation: String
        let ticketDigest: SHA256.Digest
        let path: SelectedPath
        let network: UInt64
    }
    private var pendingDesktop: [DesktopIssuer] = []
    private var activeProducts: [UUID: ProductCancellation] = [:]
    private var activeStreams: [UUID: ActiveStreamHandle] = [:]
    public private(set) var lastRoute: ActiveRouteObservation?

    public init(
        issuer: String,
        controlHTTP: HTTPClient,
        credential: Credential,
        computerID: String,
        policy: ClientNegotiationPolicy = .v1Remote(lanDirect: true, nativeControl: false),
        platform: any RoutePlatformProvider,
        alternateTransport: any AlternateOriginTransport = URLSessionAlternateTransport(),
        clock: any RouteClock = SystemRouteClock(),
        coldProbeBudgetMs: UInt64 = ComputerRoutesConstants.defaultColdProbeBudgetMs,
        suppressionTTLMs: UInt64 = ComputerRoutesConstants.defaultSuppressionTTLMs,
        operationDeadlineMs: UInt64 = ComputerRoutesConstants.defaultOperationDeadlineMs,
        maxCacheEntries: Int = 64
    ) {
        self.issuer = issuer
        discovery = controlHTTP.routeOwners?.discovery ?? RouteDiscovery()
        var control = controlHTTP.scoped(token: credential.token, userID: credential.account.id)
        control.routeOwners = nil
        self.controlHTTP = control
        self.credential = credential
        self.accountID = credential.account.id
        self.computerID = computerID
        self.controlOrigin = controlHTTP.originURL
        self.policy = policy
        self.platform = platform
        self.alternateTransport = alternateTransport
        self.clock = clock
        self.coldProbeBudgetMs = coldProbeBudgetMs
        self.suppressionTTLMs = suppressionTTLMs
        self.operationDeadlineMs = operationDeadlineMs
        self.maxCacheEntries = max(1, maxCacheEntries)
    }

    var cacheCounts: (resolves: Int, sessions: Int, suppressions: Int, activeDemands: Int, inflightDemands: Int) {
        (cachedResolves.count, sessions.count, suppressedDirectUntilMs.count, activeDemands.count, inflightDemands.count)
    }

    nonisolated func matchesToken(_ token: String) -> Bool { credential.token == token }

    nonisolated func matchesCredential(_ other: Credential) -> Bool {
        accountID == other.account.id && matchesToken(other.token)
    }

    // MARK: - Discovery

    public func discover() async throws -> NegotiatedRouteMode {
        try ensureActiveScope()
        if let pinned = negotiatedMode { return pinned }
        let mode = try await discovery.negotiate(controlHTTP, policy: policy)
        try ensureActiveScope()
        negotiatedMode = mode
        return mode
    }

    // MARK: - Lifecycle & Fencing

    public func invalidate() {
        scopeGeneration &+= 1
        pendingDesktop.removeAll()
        cachedResolves.removeAll()
        suppressedDirectUntilMs.removeAll()
        sessions.removeAll()
        activeDemands.removeAll()
        let resolves = inflightResolves
        inflightResolves.removeAll()
        for entry in resolves.values {
            entry.task?.cancel()
            for continuation in entry.waiters.values {
                continuation.resume(throwing: RouteError(.accessRevoked))
            }
        }
        let admissions = inflightAdmissions
        inflightAdmissions.removeAll()
        for entry in admissions.values {
            entry.task?.cancel()
            for continuation in entry.waiters.values {
                continuation.resume(throwing: DirectAdmissionError.hardStop(RouteError(.accessRevoked)))
            }
        }
        let demands = inflightDemands
        inflightDemands.removeAll()
        for entry in demands.values {
            entry.task?.cancel()
            for continuation in entry.waiters.values {
                continuation.resume(throwing: RouteError(.accessRevoked))
            }
        }
        for task in abandonedDemandTasks.values { task.cancel() }
        abandonedDemandTasks.removeAll()
        let pending = activeProducts
        activeProducts.removeAll()
        for handle in pending.values { handle.cancel() }
        let streams = activeStreams
        activeStreams.removeAll()
        for handle in streams.values {
            handle.task.cancel()
            handle.finish(RouteError(.accessRevoked))
        }
    }

    func revokeDevice(_ deviceKeyID: String) async {
        if negotiatedDeviceID == deviceKeyID { await onLogout() }
    }

    public func onLogout() async {
        let demands = activeDemands.map { ($0.key, $0.value.deviceKeyID) }
        activeDemands.removeAll()
        loggedOut = true
        invalidate()
        for (demandID, deviceKeyID) in demands {
            await releaseDemandBestEffort(demandID, deviceKeyID: deviceKeyID)
        }
    }

    func observedNetworkChange(_ generation: UInt64) {
        guard generation > (knownNetworkGeneration ?? 0) else { return }
        onNetworkChange(generation: generation)
    }

    public func onNetworkChange(generation: UInt64) {
        knownNetworkGeneration = generation
        pendingDesktop.removeAll()
        cachedResolves.removeAll()
        suppressedDirectUntilMs.removeAll()
        sessions = sessions.filter { $0.key.routeKind != .direct }
        pruneSessions(nowUnix: clock.nowUnixSeconds)
        var cancelledAdmissions: [InflightAdmission] = []
        for (key, entry) in inflightAdmissions where key.routeKind == .direct {
            cancelledAdmissions.append(entry)
            inflightAdmissions.removeValue(forKey: key)
        }
        for entry in cancelledAdmissions {
            entry.task?.cancel()
            for continuation in entry.waiters.values {
                continuation.resume(throwing: DirectAdmissionError.hardStop(
                    RouteError(.transportLostBeforeDispatch, routeKind: .direct)
                ))
            }
        }
        for (id, handle) in activeProducts where handle.networkBound {
            activeProducts.removeValue(forKey: id)
            handle.cancel()
        }
        var cancelledStreams: [ActiveStreamHandle] = []
        for (id, handle) in activeStreams where handle.routeKind == .direct {
            cancelledStreams.append(handle)
            activeStreams.removeValue(forKey: id)
        }
        for handle in cancelledStreams {
            handle.task.cancel()
            handle.finish(RouteError(.transportLostBeforeDispatch, routeKind: .direct))
        }
    }

    // MARK: - Pilot Operations & Non-Pilot Isolation

    private func checkNativeAccess(_ mode: NegotiatedRouteMode) throws {
        switch mode {
        case .legacyNative:
            return
        case .standalone:
            throw RouteError(.upgradeRequired)
        case .routeAware(_, let forwarder, _, _):
            switch forwarder {
            case .native:
                return
            case .cloudflare:
                throw RouteError(.operationNotAllowed, routeKind: .tunnel)
            }
        }
    }

    /// Match only generated read routes. Queue listing uses POST on Native and a scoped GET on restricted ingress.
    func routedRead(method: String, path: String, query: [URLQueryItem], body: Data?) async throws -> Data? {
        if method == "POST", path == GatewayRoute.messageQueueList.path, let body {
            let request = try GatewayClient.decode(body) as Wire.MessageQueueListRequest
            let sessionID = request.sessionId
            return try await executePilotRead(
                operation: .sessionQueueRead, sessionID: sessionID,
                path: GatewayRoute.sessionGet(sessionID).path + "/message-queue", query: []
            )
        }
        guard method == "GET", path.hasPrefix("/v1/sessions/"),
              let id = path.split(separator: "/").dropFirst(2).first?.removingPercentEncoding else { return nil }
        let operation: RouteOperation
        switch path {
        case try GatewayRoute.sessionGet(id).path: operation = .sessionDetailRead
        case try GatewayRoute.sessionActiveTurn(id).path: operation = .sessionActiveTurnRead
        case try GatewayRoute.sessionHistory(id).path: operation = .sessionHistoryRead
        case "/v1/sessions/\(try GatewayClient.component(id))/timeline/recovery": operation = .sessionTimelineRecoveryRead
        default: return nil
        }
        return try await executePilotRead(operation: operation, sessionID: id, path: path, query: query)
    }

    func subscribeEvents(
        sessionID: String, query: [URLQueryItem] = []
    ) async throws -> AsyncThrowingStream<ServerEvent, Error> {
        let startGen = try ensureActiveScope()
        let path = "/v1/sessions/\(try GatewayClient.component(sessionID))/events"
        let selected = try await selectPath(
            operation: .sessionEventsSubscribe, sessionID: sessionID, startGen: startGen, skipDirect: false
        )
        try ensureSameScope(startGen)
        return try await openEventStream(
            selected: selected, sessionID: sessionID, path: path, query: query, startGen: startGen, allowWarmFallback: true
        )
    }

    private func openEventStream(
        selected: SelectedPath,
        sessionID: String,
        path: String,
        query: [URLQueryItem],
        startGen: UInt64,
        allowWarmFallback: Bool
    ) async throws -> AsyncThrowingStream<ServerEvent, Error> {
        switch selected {
        case .legacyNative:
            lastRoute = ActiveRouteObservation(routeKind: .native, origin: nil, routeID: nil, sessionID: nil)
            return fenceStream(nativeHTTP.events(path, query: query), expectedGeneration: startGen)
        case .nativeFallback(let deviceKeyID):
            lastRoute = ActiveRouteObservation(routeKind: .native, origin: nil, routeID: nil, sessionID: nil)
            let headers = Self.nativeFallbackHeaders(deviceKeyID: deviceKeyID)
            return fenceStream(nativeHTTP.events(path, query: query, headers: headers), expectedGeneration: startGen)
        case .alternate(let alt):
            let headers = try await alternateAuthHeaders(
                session: alt.session, origin: alt.origin, deviceKeyID: alt.deviceKeyID,
                operation: .sessionEventsSubscribe, targetSessionID: sessionID, path: path, query: query
            )
            try ensureSameScope(startGen)
            if alt.session.routeKind == .direct {
                guard await platform.networkGeneration() == alt.sessionKey.networkGeneration,
                      knownNetworkGeneration == alt.sessionKey.networkGeneration else {
                    evictSession(alt.sessionKey)
                    throw RouteError(.transportLostBeforeDispatch, routeKind: .direct)
                }
            }
            lastRoute = ActiveRouteObservation(
                routeKind: alt.session.routeKind, origin: alt.origin,
                routeID: alt.session.routeId, sessionID: alt.session.routeSessionId
            )
            let raw = alternateTransport.streamEvents(
                origin: alt.origin, routeKind: alt.session.routeKind, path: path, query: query, headers: headers
            )
            let streamID = UUID()
            let (stream, continuation) = AsyncThrowingStream<ServerEvent, Error>.makeStream(
                bufferingPolicy: .bufferingOldest(256)
            )
            let forwarder = Task {
                defer { self.unregisterStream(streamID) }
                var yieldedAny = false
                do {
                    for try await event in raw {
                        try self.ensureSameScope(startGen)
                        if alt.session.routeKind == .direct {
                            let currentNet = await self.platform.networkGeneration()
                            guard currentNet == alt.sessionKey.networkGeneration,
                                  self.knownNetworkGeneration == alt.sessionKey.networkGeneration else {
                                throw RouteError(.transportLostBeforeDispatch, routeKind: .direct)
                            }
                        }
                        yieldedAny = true
                        if case .dropped = continuation.yield(event) { throw ServiceError.network }
                    }
                    try self.ensureSameScope(startGen)
                    if alt.session.routeKind == .direct {
                        let currentNet = await self.platform.networkGeneration()
                        guard currentNet == alt.sessionKey.networkGeneration,
                              self.knownNetworkGeneration == alt.sessionKey.networkGeneration else {
                            throw RouteError(.transportLostBeforeDispatch, routeKind: .direct)
                        }
                    }
                    continuation.finish()
                } catch {
                    if (try? self.ensureSameScope(startGen)) == nil {
                        self.evictSession(alt.sessionKey)
                        continuation.finish(throwing: RouteError(.accessRevoked))
                        return
                    }
                    if alt.session.routeKind == .direct {
                        let currentNet = await self.platform.networkGeneration()
                        if currentNet != alt.sessionKey.networkGeneration || self.knownNetworkGeneration != alt.sessionKey.networkGeneration {
                            self.evictSession(alt.sessionKey)
                            continuation.finish(throwing: RouteError(.transportLostBeforeDispatch, routeKind: .direct))
                            return
                        }
                    }
                    if case ServiceError.server(code: "eventCursorExpired") = error {
                        continuation.finish(throwing: error)
                        return
                    }
                    if Task.isCancelled || error is CancellationError || (error as? URLError)?.code == .cancelled {
                        continuation.finish(throwing: CancellationError())
                        return
                    }
                    self.evictSession(alt.sessionKey)
                    if allowWarmFallback, !yieldedAny, alt.isWarm, alt.session.routeKind == .direct,
                       let routeError = error as? RouteError, routeError.kind.permitsReachabilitySuppression {
                        if let suppKey = alt.suppressionKey {
                            self.suppressDirect(suppKey)
                        }
                        do {
                            try self.ensureSameScope(startGen)
                            let fallback = try await self.selectPath(
                                operation: .sessionEventsSubscribe, sessionID: sessionID,
                                startGen: startGen, skipDirect: true
                            )
                            try self.ensureSameScope(startGen)
                            let fallbackStream = try await self.openEventStream(
                                selected: fallback, sessionID: sessionID, path: path,
                                query: query, startGen: startGen, allowWarmFallback: false
                            )
                            for try await event in fallbackStream {
                                try self.ensureSameScope(startGen)
                                if case .dropped = continuation.yield(event) { throw ServiceError.network }
                            }
                            try self.ensureSameScope(startGen)
                            continuation.finish()
                        } catch {
                            continuation.finish(throwing: error)
                        }
                    } else {
                        continuation.finish(throwing: error)
                    }
                }
            }
            registerStream(
                streamID, routeKind: alt.session.routeKind, task: forwarder,
                finish: { err in continuation.finish(throwing: err) }
            )
            continuation.onTermination = { _ in
                forwarder.cancel()
                Task { await self.unregisterStream(streamID) }
            }
            return stream
        }
    }

    private func executePilotRead(
        operation: RouteOperation, sessionID: String, path: String, query: [URLQueryItem]
    ) async throws -> Data {
        let startGen = try ensureActiveScope()
        let selected = try await selectPath(
            operation: operation, sessionID: sessionID, startGen: startGen, skipDirect: false
        )
        try ensureSameScope(startGen)
        let data = try await performPilotRead(
            selected: selected, operation: operation, sessionID: sessionID,
            path: path, query: query, startGen: startGen, allowWarmFallback: true
        )
        try ensureSameScope(startGen)
        return data
    }

    private func nativeRead(
        _ operation: RouteOperation, sessionID: String, path: String, query: [URLQueryItem],
        headers: [String: String] = [:]
    ) async throws -> Data {
        if operation == .sessionQueueRead {
            let body = try JSONEncoder().encode(Wire.MessageQueueListRequest(sessionId: sessionID))
            return try await nativeHTTP.request("POST", GatewayRoute.messageQueueList.path, body: body, headers: headers)
        }
        return try await nativeHTTP.request("GET", path, query: query, headers: headers)
    }

    private func performPilotRead(
        selected: SelectedPath,
        operation: RouteOperation,
        sessionID: String,
        path: String,
        query: [URLQueryItem],
        startGen: UInt64,
        allowWarmFallback: Bool
    ) async throws -> Data {
        switch selected {
        case .legacyNative:
            lastRoute = ActiveRouteObservation(routeKind: .native, origin: nil, routeID: nil, sessionID: nil)
            let data = try await nativeRead(operation, sessionID: sessionID, path: path, query: query)
            try ensureSameScope(startGen)
            return data
        case .nativeFallback(let deviceKeyID):
            lastRoute = ActiveRouteObservation(routeKind: .native, origin: nil, routeID: nil, sessionID: nil)
            let headers = Self.nativeFallbackHeaders(deviceKeyID: deviceKeyID)
            let data = try await nativeRead(operation, sessionID: sessionID, path: path, query: query, headers: headers)
            try ensureSameScope(startGen)
            return data
        case .alternate(let alt):
            let headers = try await alternateAuthHeaders(
                session: alt.session, origin: alt.origin, deviceKeyID: alt.deviceKeyID,
                operation: operation, targetSessionID: sessionID, path: path, query: query
            )
            try ensureSameScope(startGen)
            if alt.session.routeKind == .direct {
                guard await platform.networkGeneration() == alt.sessionKey.networkGeneration,
                      knownNetworkGeneration == alt.sessionKey.networkGeneration else {
                    evictSession(alt.sessionKey)
                    throw RouteError(.transportLostBeforeDispatch, routeKind: .direct)
                }
            }
            lastRoute = ActiveRouteObservation(
                routeKind: alt.session.routeKind, origin: alt.origin,
                routeID: alt.session.routeId, sessionID: alt.session.routeSessionId
            )
            do {
                let (raw, status) = try await alternateTransport.send(
                    origin: alt.origin, routeKind: alt.session.routeKind, method: "GET", path: path,
                    query: query, headers: headers, body: nil
                )
                try ensureSameScope(startGen)
                if alt.session.routeKind == .direct {
                    guard await platform.networkGeneration() == alt.sessionKey.networkGeneration,
                          knownNetworkGeneration == alt.sessionKey.networkGeneration else {
                        evictSession(alt.sessionKey)
                        throw RouteError(.transportLostBeforeDispatch, routeKind: .direct)
                    }
                }
                guard (200..<300).contains(status) else {
                    throw URLSessionAlternateTransport.classifyHTTPErrorBody(
                        raw, status: status, routeKind: alt.session.routeKind
                    )
                }
                return try unwrapEnvelope(raw, status: status, routeKind: alt.session.routeKind)
            } catch {
                try ensureSameScope(startGen)
                if alt.session.routeKind == .direct {
                    guard await platform.networkGeneration() == alt.sessionKey.networkGeneration,
                          knownNetworkGeneration == alt.sessionKey.networkGeneration else {
                        evictSession(alt.sessionKey)
                        throw RouteError(.transportLostBeforeDispatch, routeKind: .direct)
                    }
                }
                if Task.isCancelled || error is CancellationError || (error as? URLError)?.code == .cancelled {
                    throw CancellationError()
                }
                evictSession(alt.sessionKey)
                if allowWarmFallback, alt.isWarm, alt.session.routeKind == .direct,
                   let routeError = error as? RouteError, routeError.kind.permitsReachabilitySuppression {
                    if let suppKey = alt.suppressionKey {
                        suppressDirect(suppKey)
                    }
                    try ensureSameScope(startGen)
                    let fallback = try await selectPath(
                        operation: operation, sessionID: sessionID, startGen: startGen, skipDirect: true
                    )
                    try ensureSameScope(startGen)
                    return try await performPilotRead(
                        selected: fallback, operation: operation, sessionID: sessionID,
                        path: path, query: query, startGen: startGen, allowWarmFallback: false
                    )
                }
                throw error
            }
        }
    }

    struct ProductRequest: Sendable {
        let request: URLRequest
        let session: URLSession
        let generation: UInt64
        let network: UInt64?
        let kind: RouteKind
        fileprivate let sessionKey: SessionKey?
        let isWarm: Bool
        fileprivate let suppressionKey: SuppressionKey?

        var afterDesktopAdmission: ProductRequest {
            ProductRequest(
                request: request,
                session: session,
                generation: generation,
                network: kind == .direct ? network : nil,
                kind: kind,
                sessionKey: sessionKey,
                isWarm: isWarm,
                suppressionKey: suppressionKey
            )
        }
    }

    func prepareProduct(
        _ request: URLRequest, session: URLSession, body: Data? = nil,
        nativeSelected: Bool = false
    ) async throws -> ProductRequest {
        try await prepare(request, session: session, body: body, nativeSelected: nativeSelected).0
    }

    func executeProduct<T: Sendable>(
        _ request: URLRequest,
        session: URLSession,
        body: Data? = nil,
        nativeSelected: Bool = false,
        perform: @escaping @Sendable (URLSession, URLRequest) async throws -> (T, URLResponse)
    ) async throws -> (T, URLResponse) {
        let (product, _) = try await prepare(
            request, session: session, body: body, nativeSelected: nativeSelected, skipDirect: false
        )
        do {
            return try await performProduct(product, perform: perform)
        } catch {
            guard !nativeSelected,
                  try await shouldFallbackWarmDirectProduct(request, product: product, error: error) else {
                throw error
            }
            if let suppKey = product.suppressionKey {
                suppressDirect(suppKey)
            }
            let (fallback, _) = try await prepare(
                request, session: session, body: body, nativeSelected: false, skipDirect: true
            )
            try ensureSameScope(product.generation)
            return try await performProduct(fallback, perform: perform)
        }
    }

    private func shouldFallbackWarmDirectProduct(
        _ request: URLRequest, product: ProductRequest, error: Error
    ) async throws -> Bool {
        guard product.isWarm, product.kind == .direct,
              let routeError = error as? RouteError else {
            return false
        }
        try ensureSameScope(product.generation)
        if let network = product.network {
            guard await platform.networkGeneration() == network,
                  knownNetworkGeneration == network else {
                throw RouteError(.transportLostBeforeDispatch, routeKind: .direct)
            }
        }
        let method = request.httpMethod?.uppercased() ?? ""
        let safeRead = method == "GET" || method == "HEAD"
        if safeRead {
            return routeError.kind.permitsReachabilitySuppression
        }
        return routeError.kind.permitsPreDispatchWriteFallback
    }

    // Keep only a bounded, single-use binding for the split desktopOpen / connectDesktop API.
    func openDesktop(_ request: URLRequest, http: HTTPClient) async throws -> Data {
        let network = await platform.networkGeneration()
        if knownNetworkGeneration != network { onNetworkChange(generation: network) }
        var (product, path) = try await prepare(request, session: http.session, network: network)
        let data: Data
        let response: URLResponse
        do {
            (data, response) = try await performProduct(product) { try await $0.data(for: $1) }
        } catch {
            guard try await shouldFallbackWarmDirectProduct(request, product: product, error: error) else {
                throw error
            }
            if let suppKey = product.suppressionKey { suppressDirect(suppKey) }
            (product, path) = try await prepare(request, session: http.session, network: network, skipDirect: true)
            try ensureSameScope(product.generation)
            (data, response) = try await performProduct(product) { try await $0.data(for: $1) }
        }
        try Task.checkCancellation()
        try ensureSameScope(product.generation)
        guard knownNetworkGeneration == network else { throw RouteError(.transportLostBeforeDispatch) }
        guard let response = response as? HTTPURLResponse else { throw ServiceError.invalidResponse }
        let payload = try http.payload(data, response, raw: false)
        let grant: Wire.DesktopViewGrant = try GatewayClient.decode(payload)
        guard !grant.streamId.isEmpty, !grant.ticket.isEmpty else { throw ServiceError.invalidResponse }
        if pendingDesktop.count >= 64 { pendingDesktop.removeFirst() }
        pendingDesktop.append(DesktopIssuer(
            streamID: grant.streamId, generation: grant.generation,
            ticketDigest: SHA256.hash(data: Data(grant.ticket.utf8)),
            path: path, network: network
        ))
        return payload
    }

    func prepareDesktop(
        _ request: URLRequest, session: URLSession, grant: Wire.DesktopViewGrant
    ) async throws -> ProductRequest {
        let ticket = Data(grant.ticket.utf8)
        let digest = SHA256.hash(data: ticket)
        guard let index = pendingDesktop.firstIndex(where: {
            $0.streamID == grant.streamId && $0.generation == grant.generation && $0.ticketDigest == digest
        }) else { throw RouteError(.grantInvalidOrConsumed) }
        let issuer = pendingDesktop.remove(at: index)
        let (product, _) = try await prepare(
            request, session: session, body: ticket, pinned: issuer.path, network: issuer.network
        )
        try await checkProduct(product)
        if case .alternate(let alt) = issuer.path {
            guard sessions[alt.sessionKey]?.response.routeSessionId == alt.session.routeSessionId,
                  alt.session.expiresAt > clock.nowUnixSeconds else {
                throw RouteError(.leaseUnavailableOrExpired, routeKind: alt.session.routeKind)
            }
        }
        return product
    }

    private func prepare(
        _ request: URLRequest, session: URLSession, body: Data? = nil,
        nativeSelected: Bool = false, pinned: SelectedPath? = nil, network: UInt64? = nil,
        skipDirect: Bool = false
    ) async throws -> (ProductRequest, SelectedPath) {
        let desktop = pinned != nil
        let gen = try ensureActiveScope()
        let mode = try await discover()
        try ensureSameScope(gen)
        guard let signer = platform as? any ComputerRequestPlatform,
              case .routeAware(_, let forwarder, let lanVersion, _) = mode else {
            if desktop, case .routeAware = mode { throw RouteError(.unauthenticated) }
            // Keep injected read-only adapters isolated from new restricted operations.
            try checkNativeAccess(mode)
            return (ProductRequest(
                request: request, session: session, generation: gen, network: network, kind: .native,
                sessionKey: nil, isWarm: false, suppressionKey: nil
            ), .legacyNative)
        }
        let selected: SelectedPath
        if let pinned {
            selected = pinned
        } else if nativeSelected || (forwarder == .native && lanVersion == nil && automaticDevice == nil) {
            guard forwarder == .native else { throw RouteError(.conflictingRouteMode) }
            selected = .nativeFallback(deviceKeyID: try await platform.deviceKeyID())
        } else {
            selected = try await selectPath(
                operation: .computerRequest, sessionID: "@computer", startGen: gen, skipDirect: skipDirect
            )
        }
        try ensureSameScope(gen)
        switch selected {
        case .legacyNative:
            throw RouteError(.conflictingRouteMode)
        case .nativeFallback(let deviceID):
            var signed = request
            let proof = try await signer.signNative(
                computerID: computerID, deviceKeyID: deviceID, binding: request.computerBinding(body: body)
            )
            guard HTTPClient.safeHeader(proof), HTTPClient.safeHeader(deviceID) else {
                throw RouteError(.unauthenticated)
            }
            signed.setValue(proof, forHTTPHeaderField: "x-talos-device-proof")
            if !desktop {
                signed.setValue(deviceID, forHTTPHeaderField: "x-talos-device-key")
                signed.setValue(lanVersion == nil ? "native" : "lan-miss", forHTTPHeaderField: "x-talos-route-fallback")
            }
            try ensureSameScope(gen)
            lastRoute = ActiveRouteObservation(routeKind: .native, origin: nil, routeID: nil, sessionID: nil)
            return (ProductRequest(
                request: signed, session: session, generation: gen, network: network, kind: .native,
                sessionKey: nil, isWarm: false, suppressionKey: nil
            ), selected)
        case .alternate(let alt):
            let kind = alt.session.routeKind
            guard let transport = alternateTransport as? URLSessionAlternateTransport,
                  let url = request.url, let parts = URLComponents(url: url, resolvingAgainstBaseURL: false),
                  let target = URL(string: alt.origin + parts.percentEncodedPath +
                       (parts.percentEncodedQuery.map { "?" + $0 } ?? "")) else {
                throw RouteError(.platformVerificationUnavailable, routeKind: kind)
            }
            let auth = try await alternateAuthHeaders(
                session: alt.session, origin: alt.origin, deviceKeyID: alt.deviceKeyID, operation: .computerRequest,
                targetSessionID: "@computer", path: parts.percentEncodedPath, query: [],
                binding: request.computerBinding(body: body)
            )
            // Only product metadata may cross the origin boundary.
            var signed = URLRequest(url: target, timeoutInterval: request.timeoutInterval)
            signed.httpMethod = request.httpMethod
            signed.httpBody = request.httpBody
            for name in ["Accept", "Accept-Encoding", "Content-Type", "Range"] {
                signed.setValue(request.value(forHTTPHeaderField: name), forHTTPHeaderField: name)
            }
            signed.setValue("computerRequest", forHTTPHeaderField: "x-talos-route-operation")
            for (name, value) in auth { signed.setValue(value, forHTTPHeaderField: name) }
            let product = ProductRequest(
                request: signed, session: transport.session, generation: gen,
                network: kind == .direct ? alt.sessionKey.networkGeneration : network, kind: kind,
                sessionKey: alt.sessionKey, isWarm: alt.isWarm, suppressionKey: alt.suppressionKey
            )
            try await checkProduct(product)
            lastRoute = ActiveRouteObservation(routeKind: kind, origin: alt.origin, routeID: alt.session.routeId,
                                               sessionID: alt.session.routeSessionId)
            return (product, selected)
        }
    }

    func trackProduct(_ product: ProductRequest, cancel: @escaping @Sendable () -> Void) throws -> UUID {
        try ensureSameScope(product.generation)
        if let network = product.network, network != knownNetworkGeneration {
            throw RouteError(.transportLostBeforeDispatch, routeKind: product.kind)
        }
        let id = UUID()
        activeProducts[id] = ProductCancellation(networkBound: product.network != nil, cancel: cancel)
        return id
    }

    // A network change during the send must not resurrect a cancelled socket.
    // After admission public media remains account-bound, Direct also stays network-bound.
    func desktopAdmitted(_ id: UUID, product: ProductRequest) async throws {
        try await checkProduct(product)
        guard activeProducts[id] != nil else {
            throw RouteError(.transportLostBeforeDispatch, routeKind: product.kind)
        }
        activeProducts[id]?.networkBound = product.kind == .direct
    }

    func finishProduct(_ id: UUID) { activeProducts.removeValue(forKey: id) }

    func performProduct<T: Sendable>(
        _ product: ProductRequest,
        perform: @escaping @Sendable (URLSession, URLRequest) async throws -> (T, URLResponse)
    ) async throws -> (T, URLResponse) {
        try Task.checkCancellation()
        try await checkProduct(product)
        let task = Task {
            try Task.checkCancellation()
            return try await perform(product.session, product.request)
        }
        let id = try trackProduct(product) { task.cancel() }
        defer { finishProduct(id) }
        return try await withTaskCancellationHandler {
            let result: T
            let response: URLResponse
            do {
                (result, response) = try await task.value
            } catch {
                throw await failProduct(product, error: error)
            }
            do {
                guard let http = response as? HTTPURLResponse else {
                    if product.kind != .native {
                        evictProductSession(product)
                        throw RouteError(.ambiguousPlatformError, routeKind: product.kind)
                    }
                    throw ServiceError.invalidResponse
                }
                try await checkProduct(product, status: http.statusCode, body: result as? Data)
            } catch {
                (result as? URLSession.AsyncBytes)?.task.cancel()
                throw error
            }
            return (result, response)
        } onCancel: { task.cancel() }
    }

    func failProduct(_ product: ProductRequest, error: Error) async -> Error {
        if (try? ensureSameScope(product.generation)) == nil {
            if product.kind != .native { evictProductSession(product) }
            return RouteError(.accessRevoked)
        }
        if let network = product.network,
           await platform.networkGeneration() != network || knownNetworkGeneration != network {
            if product.kind != .native { evictProductSession(product) }
            return RouteError(.transportLostBeforeDispatch, routeKind: product.kind)
        }
        if Task.isCancelled || error is CancellationError || (error as? URLError)?.code == .cancelled {
            return CancellationError()
        }
        if product.kind != .native {
            evictProductSession(product)
            if let routeError = error as? RouteError {
                return routeError
            }
            return URLSessionAlternateTransport.classifyTransportError(error, routeKind: product.kind)
        }
        return error
    }

    private func evictProductSession(_ product: ProductRequest) {
        if let key = product.sessionKey {
            evictSession(key)
        } else if let token = product.request.value(forHTTPHeaderField: "x-talos-route-session") {
            sessions = sessions.filter { $0.value.response.sessionToken != token }
        }
    }

    func checkProduct(_ product: ProductRequest, status: Int? = nil, body: Data? = nil) async throws {
        if let network = product.network,
           await platform.networkGeneration() != network || knownNetworkGeneration != network {
            if product.kind != .native { evictProductSession(product) }
            throw RouteError(.transportLostBeforeDispatch, routeKind: product.kind)
        }
        try ensureSameScope(product.generation)
        if product.kind != .native, let status {
            if (300..<400).contains(status) {
                evictProductSession(product)
                throw RouteError(.redirectRejected, routeKind: product.kind)
            }
            if status == 401 || status == 403 {
                evictProductSession(product)
                if let body {
                    throw URLSessionAlternateTransport.classifyHTTPErrorBody(
                        body, status: status, routeKind: product.kind
                    )
                }
                throw URLSessionAlternateTransport.classifyHTTPStatus(status, routeKind: product.kind)
            }
            if (502...504).contains(status) {
                evictProductSession(product)
            }
            if status == 410, body.flatMap(HTTPClient.errorCode) != "eventCursorExpired" {
                evictProductSession(product)
            }
            if status == 409, body.flatMap(HTTPClient.errorCode) == "conflict" {
                evictProductSession(product)
            }
        }
    }

    // MARK: - Selection Policy

    private struct SelectedAlternate: Sendable {
        let session: CreateRouteSessionResponse
        let origin: String
        let deviceKeyID: String
        let sessionKey: SessionKey
        let isWarm: Bool
        let suppressionKey: SuppressionKey?
    }

    private enum SelectedPath {
        case legacyNative
        case nativeFallback(deviceKeyID: String)
        case alternate(SelectedAlternate)
    }

    private static func nativeFallbackHeaders(deviceKeyID: String) -> [String: String] {
        [
            "x-talos-route-fallback": "lan-miss",
            "x-talos-device-key": deviceKeyID
        ]
    }

    private func selectPath(
        operation: RouteOperation, sessionID: String, startGen: UInt64, skipDirect: Bool = false
    ) async throws -> SelectedPath {
        let currentNetGen = await platform.networkGeneration()
        if let known = knownNetworkGeneration, known != currentNetGen {
            onNetworkChange(generation: currentNetGen)
        } else if knownNetworkGeneration == nil {
            knownNetworkGeneration = currentNetGen
        }

        let mode = try await discover()
        try ensureSameScope(startGen)

        switch mode {
        case .legacyNative:
            return .legacyNative
        case .standalone:
            throw RouteError(.upgradeRequired)
        case .routeAware(_, let forwarder, let lanDirectVersion, _):
            let deviceKeyID = try await platform.deviceKeyID()
            try ensureSameScope(startGen)

            negotiatedDeviceID = deviceKeyID
            let resolved = try await resolveCoalesced(
                deviceKeyID: deviceKeyID,
                sessionID: sessionID,
                operations: [operation],
                lanDirectVersion: lanDirectVersion,
                networkGeneration: currentNetGen,
                bypassCache: false,
                startGen: startGen
            )

            // 1. Prefer verified LAN Direct when advertised, negotiated, and peer-verifiable.
            if !skipDirect, lanDirectVersion != nil, let direct = resolved.direct,
               direct.capabilities.contains(operation), let directOrigin = direct.origin,
               alternateTransport.canVerifyDirectPeer(origin: directOrigin) {
                let suppKey = SuppressionKey(
                    routeID: direct.routeId, revision: direct.revision, networkGeneration: currentNetGen
                )
                if let (warm, sessionKey) = warmSession(
                    deviceKeyID: deviceKeyID, sessionID: sessionID, operation: operation,
                    descriptor: direct, resolved: resolved, networkGeneration: currentNetGen
                ) {
                    return .alternate(SelectedAlternate(
                        session: warm.response, origin: warm.origin, deviceKeyID: deviceKeyID,
                        sessionKey: sessionKey, isWarm: true, suppressionKey: suppKey
                    ))
                }

                let permission = await platform.localNetworkPermission()
                try ensureSameScope(startGen)
                if permission == .allowed {
                    let suppressed = isDirectSuppressed(suppKey)
                    if !suppressed {
                        let sessionKey = makeSessionKey(
                            deviceKeyID: deviceKeyID, sessionID: sessionID, operation: operation,
                            descriptor: direct, resolved: resolved, networkGeneration: currentNetGen, origin: directOrigin
                        )
                        do {
                            let session = try await admitCoalesced(
                                sessionKey: sessionKey,
                                descriptor: direct,
                                resolved: resolved,
                                deviceKeyID: deviceKeyID,
                                sessionID: sessionID,
                                operation: operation,
                                networkGeneration: currentNetGen,
                                startGen: startGen,
                                useProbeBudget: true
                            )
                            return .alternate(SelectedAlternate(
                                session: session, origin: directOrigin, deviceKeyID: deviceKeyID,
                                sessionKey: sessionKey, isWarm: false, suppressionKey: suppKey
                            ))
                        } catch DirectAdmissionError.probeMissed(let routeError) {
                            // Never fall back to public if scope was cancelled/revoked or network changed.
                            try ensureSameScope(startGen)
                            guard await platform.networkGeneration() == currentNetGen,
                                  knownNetworkGeneration == currentNetGen else {
                                throw RouteError(.transportLostBeforeDispatch, routeKind: .direct)
                            }
                            if routeError.kind.permitsReachabilitySuppression {
                                suppressDirect(suppKey)
                            }
                            if !routeError.kind.permitsPublicFallback {
                                throw routeError
                            }
                        } catch DirectAdmissionError.hardStop(let error) {
                            throw error
                        }
                    }
                }
            }

            try ensureSameScope(startGen)

            // 2. Single configured deployment-wide public forwarder (never crossover).
            switch forwarder {
            case .native:
                guard resolved.publicForwarder.provider == .native else {
                    throw RouteError(.conflictingRouteMode, routeKind: .native)
                }
                guard resolved.publicForwarder.readiness == .ready else {
                    throw RouteError(.leaseUnavailableOrExpired, routeKind: .native)
                }
                return .nativeFallback(deviceKeyID: deviceKeyID)

            case .cloudflare:
                guard resolved.publicForwarder.provider == .cloudflare else {
                    throw RouteError(.conflictingRouteMode, routeKind: .tunnel)
                }
                return try await selectCloudflareTunnel(
                    initialResolve: resolved,
                    deviceKeyID: deviceKeyID,
                    sessionID: sessionID,
                    operation: operation,
                    lanDirectVersion: lanDirectVersion,
                    networkGeneration: currentNetGen,
                    startGen: startGen
                )
            }
        }
    }

    private func selectCloudflareTunnel(
        initialResolve: ResolveComputerRouteResponse,
        deviceKeyID: String,
        sessionID: String,
        operation: RouteOperation,
        lanDirectVersion: UInt32?,
        networkGeneration: UInt64,
        startGen: UInt64
    ) async throws -> SelectedPath {
        let deadlineMs = clock.nowMonotonicMillis &+ operationDeadlineMs
        var resolved = initialResolve
        var reopenAttempted = false

        while true {
            var acquiredDemand: (id: String, holderID: UUID)?
            var drainConflict: RouteError?

            do {
                if !resolved.publicForwarder.readiness.exposesDescriptor {
                    switch resolved.publicForwarder.readiness {
                    case .wakeable, .starting, .draining:
                        let (holderID, demand) = try await acquireDemandLease(
                            deviceKeyID: deviceKeyID, sessionID: sessionID, operations: [operation], startGen: startGen
                        )
                        acquiredDemand = (demand.demandId, holderID)
                        try ensureSameScope(startGen)

                        var pollDelayMs = max(UInt64(10), min(demand.retryAfterMs > 0 ? demand.retryAfterMs : 25, 1_000))
                        var becameReady = false
                        for attempt in 0..<20 {
                            try ensureSameScope(startGen)
                            try Task.checkCancellation()
                            let nowMono = clock.nowMonotonicMillis
                            if nowMono >= deadlineMs || clock.nowUnixSeconds >= demand.expiresAt {
                                throw RouteError(.reachabilityTimeout, routeKind: .tunnel)
                            }
                            if attempt > 0 || !demand.readiness.exposesDescriptor {
                                try await clock.sleep(milliseconds: min(pollDelayMs, deadlineMs - nowMono))
                            }
                            try ensureSameScope(startGen)
                            try Task.checkCancellation()
                            resolved = try await resolveCoalesced(
                                deviceKeyID: deviceKeyID,
                                sessionID: sessionID,
                                operations: [operation],
                                lanDirectVersion: nil,
                                networkGeneration: networkGeneration,
                                bypassCache: true,
                                startGen: startGen
                            )
                            switch resolved.publicForwarder.readiness {
                            case .ready:
                                becameReady = true
                            case .wakeable, .starting, .draining:
                                pollDelayMs = min(pollDelayMs * 2, 2_000)
                            case .unavailable:
                                throw RouteError(.leaseUnavailableOrExpired, routeKind: .tunnel)
                            }
                            if becameReady { break }
                        }
                        if !becameReady {
                            throw RouteError(.leaseUnavailableOrExpired, routeKind: .tunnel)
                        }
                    case .unavailable:
                        throw RouteError(.leaseUnavailableOrExpired, routeKind: .tunnel)
                    case .ready:
                        break
                    }
                }

                guard resolved.publicForwarder.readiness == .ready,
                      let tunnel = resolved.publicForwarder.descriptor,
                      tunnel.kind == .tunnel,
                      let origin = tunnel.origin else {
                    throw RouteError(.leaseUnavailableOrExpired, routeKind: .tunnel)
                }
                guard tunnel.capabilities.contains(operation) else {
                    throw RouteError(.operationNotAllowed, routeKind: .tunnel)
                }

                if let (warm, sessionKey) = warmSession(
                    deviceKeyID: deviceKeyID, sessionID: sessionID, operation: operation,
                    descriptor: tunnel, resolved: resolved, networkGeneration: networkGeneration
                ) {
                    if let held = acquiredDemand {
                        acquiredDemand = nil
                        await releaseDemandHolder(held.id, holderID: held.holderID, deviceKeyID: deviceKeyID, expectedGen: startGen)
                    }
                    return .alternate(SelectedAlternate(
                        session: warm.response, origin: warm.origin, deviceKeyID: deviceKeyID,
                        sessionKey: sessionKey, isWarm: true, suppressionKey: nil
                    ))
                }

                let sessionKey = makeSessionKey(
                    deviceKeyID: deviceKeyID, sessionID: sessionID, operation: operation,
                    descriptor: tunnel, resolved: resolved, networkGeneration: networkGeneration, origin: origin
                )
                let session: CreateRouteSessionResponse
                do {
                    session = try await admitCoalesced(
                        sessionKey: sessionKey,
                        descriptor: tunnel,
                        resolved: resolved,
                        deviceKeyID: deviceKeyID,
                        sessionID: sessionID,
                        operation: operation,
                        networkGeneration: networkGeneration,
                        startGen: startGen,
                        useProbeBudget: false
                    )
                } catch DirectAdmissionError.probeMissed(let routeError) {
                    throw routeError
                } catch DirectAdmissionError.hardStop(let error) {
                    throw error
                }

                if let held = acquiredDemand {
                    acquiredDemand = nil
                    await releaseDemandHolder(held.id, holderID: held.holderID, deviceKeyID: deviceKeyID, expectedGen: startGen)
                }
                return .alternate(SelectedAlternate(
                    session: session, origin: origin, deviceKeyID: deviceKeyID,
                    sessionKey: sessionKey, isWarm: false, suppressionKey: nil
                ))
            } catch {
                if let held = acquiredDemand {
                    acquiredDemand = nil
                    await releaseDemandHolder(held.id, holderID: held.holderID, deviceKeyID: deviceKeyID, expectedGen: startGen)
                }
                if let routeError = error as? RouteError,
                   routeError.routeDraining,
                   routeError.kind == .leaseUnavailableOrExpired,
                   !reopenAttempted {
                    drainConflict = routeError
                } else {
                    throw error
                }
            }

            guard let conflict = drainConflict else {
                throw RouteError(.leaseUnavailableOrExpired, routeKind: .tunnel)
            }
            reopenAttempted = true
            try ensureSameScope(startGen)
            try Task.checkCancellation()
            invalidateTunnelCaches(sessionID: sessionID)
            let nowMono = clock.nowMonotonicMillis
            guard nowMono < deadlineMs else {
                throw RouteError(.reachabilityTimeout, routeKind: .tunnel)
            }
            if let retryAfterMs = conflict.retryAfterMs, retryAfterMs > 0 {
                try await clock.sleep(milliseconds: min(retryAfterMs, min(2_000, deadlineMs - nowMono)))
                try ensureSameScope(startGen)
                try Task.checkCancellation()
            }
            let fresh = try await resolveCoalesced(
                deviceKeyID: deviceKeyID,
                sessionID: sessionID,
                operations: [operation],
                lanDirectVersion: nil,
                networkGeneration: networkGeneration,
                bypassCache: true,
                startGen: startGen
            )
            guard fresh.publicForwarder.provider == .cloudflare else {
                throw RouteError(.conflictingRouteMode, routeKind: .tunnel)
            }
            resolved = fresh
        }
    }

    private func invalidateTunnelCaches(sessionID: String) {
        cachedResolves = cachedResolves.filter { $0.key.sessionID != sessionID }
        sessions = sessions.filter { !($0.key.routeKind == .tunnel && $0.key.sessionID == sessionID) }
    }

    // MARK: - Coalesced Control & Host Calls

    private func performResolve(
        deviceKeyID: String,
        sessionID: String,
        operations: [RouteOperation],
        lanDirectVersion: UInt32?,
        startGen: UInt64
    ) async throws -> ResolveComputerRouteResponse {
        try ensureSameScope(startGen)
        try Task.checkCancellation()
        let request = ResolveComputerRouteRequest(
            targetSessionId: sessionID, operations: operations,
            lanDirectVersion: lanDirectVersion, deviceKeyId: deviceKeyID
        )
        let path = "/v1/computers/\(try GatewayClient.component(computerID))/resolve"
        let body = try JSONEncoder().encode(request)
        let data: Data
        do {
            var headers: [String: String] = [:]
            if let device = automaticDevice {
                guard controlOrigin.scheme == "https" else { throw RouteError(.unauthenticated) }
                headers["X-Talos-Device-Proof"] = try await device.accessProof(
                    computerID: computerID, deviceID: deviceKeyID, token: credential.token
                )
                try ensureSameScope(startGen)
            }
            data = try await controlHTTP.request("POST", path, body: body, headers: headers)
        } catch let error as ServiceError {
            throw mapControlError(error)
        }
        try ensureSameScope(startGen)
        try Task.checkCancellation()
        let decoded: ResolveComputerRouteResponse
        do {
            decoded = try JSONDecoder().decode(ResolveComputerRouteResponse.self, from: data)
        } catch {
            throw RouteError(.malformedDiscovery)
        }
        try decoded.validate(expectedComputerID: computerID)
        if automaticDevice != nil, decoded.expiresAt <= clock.nowUnixSeconds {
            throw RouteError(.malformedDiscovery)
        }
        guard case .routeAware(_, let provider, _, _) = negotiatedMode,
              decoded.publicForwarder.provider == provider else {
            throw RouteError(.conflictingRouteMode)
        }
        return decoded
    }

    private func resolveCoalesced(
        deviceKeyID: String,
        sessionID: String,
        operations: [RouteOperation],
        lanDirectVersion: UInt32?,
        networkGeneration: UInt64,
        bypassCache: Bool,
        startGen: UInt64
    ) async throws -> ResolveComputerRouteResponse {
        try ensureSameScope(startGen)
        try Task.checkCancellation()
        let canonicalOps = Array(Set(operations)).sorted { $0.rawValue < $1.rawValue }
        if bypassCache {
            return try await performResolve(
                deviceKeyID: deviceKeyID,
                sessionID: sessionID,
                operations: canonicalOps,
                lanDirectVersion: lanDirectVersion,
                startGen: startGen
            )
        }
        let key = ResolveKey(
            scopeGeneration: startGen,
            deviceKeyID: deviceKeyID,
            sessionID: sessionID,
            operations: canonicalOps,
            lanDirectVersion: lanDirectVersion,
            networkGeneration: networkGeneration
        )
        let now = clock.nowUnixSeconds
        pruneResolves(nowUnix: now)
        if var cached = cachedResolves[key], cached.response.expiresAt > now {
            cached.lastAccess = nextCacheTick()
            cachedResolves[key] = cached
            return cached.response
        }

        let waiterID = UUID()
        let response: ResolveComputerRouteResponse = try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                if Task.isCancelled {
                    continuation.resume(throwing: CancellationError())
                    return
                }
                if (try? ensureSameScope(startGen)) == nil {
                    continuation.resume(throwing: RouteError(.accessRevoked))
                    return
                }
                if var existing = inflightResolves[key] {
                    existing.waiters[waiterID] = continuation
                    inflightResolves[key] = existing
                    return
                }
                let targetID = UUID()
                var entry = InflightResolve(id: targetID, waiters: [waiterID: continuation], task: nil)
                let task = Task<Void, Never> {
                    do {
                        let decoded = try await self.performResolve(
                            deviceKeyID: deviceKeyID,
                            sessionID: sessionID,
                            operations: canonicalOps,
                            lanDirectVersion: lanDirectVersion,
                            startGen: startGen
                        )
                        self.completeInflightResolve(
                            key: key, inflightID: targetID, startGen: startGen, result: .success(decoded)
                        )
                    } catch {
                        self.completeInflightResolve(
                            key: key, inflightID: targetID, startGen: startGen, result: .failure(error)
                        )
                    }
                }
                entry.task = task
                inflightResolves[key] = entry
            }
        } onCancel: {
            Task { await self.cancelResolveWaiter(key: key, waiterID: waiterID) }
        }
        try ensureSameScope(startGen)
        try Task.checkCancellation()
        return response
    }

    private func cancelResolveWaiter(key: ResolveKey, waiterID: UUID) {
        guard var entry = inflightResolves[key],
              let continuation = entry.waiters.removeValue(forKey: waiterID) else { return }
        if entry.waiters.isEmpty {
            inflightResolves.removeValue(forKey: key)
            entry.task?.cancel()
        } else {
            inflightResolves[key] = entry
        }
        continuation.resume(throwing: CancellationError())
    }

    private func completeInflightResolve(
        key: ResolveKey,
        inflightID: UUID,
        startGen: UInt64,
        result: Result<ResolveComputerRouteResponse, Error>
    ) {
        guard let entry = inflightResolves[key], entry.id == inflightID else { return }
        inflightResolves.removeValue(forKey: key)
        if loggedOut || scopeGeneration != startGen {
            for continuation in entry.waiters.values {
                continuation.resume(throwing: RouteError(.accessRevoked))
            }
            return
        }
        switch result {
        case .success(let response):
            if knownNetworkGeneration == nil || key.networkGeneration == knownNetworkGeneration {
                storeResolve(key, response: response)
            }
            for continuation in entry.waiters.values {
                continuation.resume(returning: response)
            }
        case .failure(let error):
            for continuation in entry.waiters.values {
                continuation.resume(throwing: error)
            }
        }
    }

    private func performAdmission(
        sessionKey: SessionKey,
        descriptor: RouteEndpointDescriptor,
        resolved: ResolveComputerRouteResponse,
        deviceKeyID: String,
        sessionID: String,
        operation: RouteOperation,
        networkGeneration: UInt64,
        startGen: UInt64,
        useProbeBudget: Bool
    ) async throws -> CreateRouteSessionResponse {
        let challenge: RouteSessionChallengeResponse
        do {
            let verifier: any RoutePlatformProvider = try automaticDevice?.pinned(
                to: descriptor, resolve: resolved
            ) ?? platform
            if useProbeBudget {
                challenge = try await runDirectChallengeWithBudget(
                    descriptor: descriptor, verifier: verifier, startGen: startGen
                )
            } else {
                challenge = try await runChallenge(descriptor: descriptor, verifier: verifier, startGen: startGen)
            }
        } catch let routeError as RouteError {
            // Scope cancellation / revocation / network invalidation must NEVER fall back to public.
            if (try? ensureSameScope(startGen)) == nil {
                throw DirectAdmissionError.hardStop(RouteError(.accessRevoked))
            }
            if descriptor.kind == .direct,
               (await platform.networkGeneration() != networkGeneration || knownNetworkGeneration != networkGeneration) {
                throw DirectAdmissionError.hardStop(
                    RouteError(.transportLostBeforeDispatch, routeKind: .direct)
                )
            }
            if useProbeBudget && routeError.kind.permitsPublicFallback {
                throw DirectAdmissionError.probeMissed(routeError)
            }
            throw DirectAdmissionError.hardStop(routeError)
        } catch {
            if (try? ensureSameScope(startGen)) == nil {
                throw DirectAdmissionError.hardStop(RouteError(.accessRevoked))
            }
            if descriptor.kind == .direct,
               (await platform.networkGeneration() != networkGeneration || knownNetworkGeneration != networkGeneration) {
                throw DirectAdmissionError.hardStop(
                    RouteError(.transportLostBeforeDispatch, routeKind: .direct)
                )
            }
            throw DirectAdmissionError.hardStop(error)
        }

        do {
            try ensureSameScope(startGen)
            if descriptor.kind == .direct {
                guard await platform.networkGeneration() == networkGeneration,
                      knownNetworkGeneration == networkGeneration else {
                    throw RouteError(.transportLostBeforeDispatch, routeKind: .direct)
                }
            }
            return try await openAlternateSession(
                sessionKey: sessionKey,
                descriptor: descriptor,
                resolved: resolved,
                challenge: challenge,
                deviceKeyID: deviceKeyID,
                sessionID: sessionID,
                operation: operation,
                startGen: startGen
            )
        } catch {
            if (try? ensureSameScope(startGen)) == nil {
                throw DirectAdmissionError.hardStop(RouteError(.accessRevoked))
            }
            if descriptor.kind == .direct,
               (await platform.networkGeneration() != networkGeneration || knownNetworkGeneration != networkGeneration) {
                throw DirectAdmissionError.hardStop(
                    RouteError(.transportLostBeforeDispatch, routeKind: .direct)
                )
            }
            throw DirectAdmissionError.hardStop(error)
        }
    }

    private func admitCoalesced(
        sessionKey: SessionKey,
        descriptor: RouteEndpointDescriptor,
        resolved: ResolveComputerRouteResponse,
        deviceKeyID: String,
        sessionID: String,
        operation: RouteOperation,
        networkGeneration: UInt64,
        startGen: UInt64,
        useProbeBudget: Bool
    ) async throws -> CreateRouteSessionResponse {
        try ensureSameScope(startGen)
        try Task.checkCancellation()
        let waiterID = UUID()
        let session: CreateRouteSessionResponse = try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                if Task.isCancelled {
                    continuation.resume(throwing: CancellationError())
                    return
                }
                if (try? ensureSameScope(startGen)) == nil {
                    continuation.resume(throwing: DirectAdmissionError.hardStop(RouteError(.accessRevoked)))
                    return
                }
                if var existing = inflightAdmissions[sessionKey] {
                    existing.waiters[waiterID] = continuation
                    inflightAdmissions[sessionKey] = existing
                    return
                }
                let targetID = UUID()
                var entry = InflightAdmission(id: targetID, waiters: [waiterID: continuation], task: nil)
                let task = Task<Void, Never> {
                    do {
                        let created = try await self.performAdmission(
                            sessionKey: sessionKey,
                            descriptor: descriptor,
                            resolved: resolved,
                            deviceKeyID: deviceKeyID,
                            sessionID: sessionID,
                            operation: operation,
                            networkGeneration: networkGeneration,
                            startGen: startGen,
                            useProbeBudget: useProbeBudget
                        )
                        self.completeInflightAdmission(
                            key: sessionKey,
                            inflightID: targetID,
                            routeKind: descriptor.kind,
                            networkGeneration: networkGeneration,
                            startGen: startGen,
                            result: .success(created)
                        )
                    } catch {
                        self.completeInflightAdmission(
                            key: sessionKey,
                            inflightID: targetID,
                            routeKind: descriptor.kind,
                            networkGeneration: networkGeneration,
                            startGen: startGen,
                            result: .failure(error)
                        )
                    }
                }
                entry.task = task
                inflightAdmissions[sessionKey] = entry
            }
        } onCancel: {
            Task { await self.cancelAdmissionWaiter(key: sessionKey, waiterID: waiterID) }
        }
        try ensureSameScope(startGen)
        try Task.checkCancellation()
        if descriptor.kind == .direct {
            guard await platform.networkGeneration() == networkGeneration,
                  knownNetworkGeneration == networkGeneration else {
                throw RouteError(.transportLostBeforeDispatch, routeKind: .direct)
            }
        }
        guard session.expiresAt > clock.nowUnixSeconds,
              session.allowedOperations == [operation] else {
            throw RouteError(.grantInvalidOrConsumed, routeKind: descriptor.kind)
        }
        return session
    }

    private func cancelAdmissionWaiter(key: SessionKey, waiterID: UUID) {
        guard var entry = inflightAdmissions[key],
              let continuation = entry.waiters.removeValue(forKey: waiterID) else { return }
        if entry.waiters.isEmpty {
            inflightAdmissions.removeValue(forKey: key)
            entry.task?.cancel()
        } else {
            inflightAdmissions[key] = entry
        }
        continuation.resume(throwing: CancellationError())
    }

    private func completeInflightAdmission(
        key: SessionKey,
        inflightID: UUID,
        routeKind: RouteKind,
        networkGeneration: UInt64,
        startGen: UInt64,
        result: Result<CreateRouteSessionResponse, Error>
    ) {
        guard let entry = inflightAdmissions[key], entry.id == inflightID else { return }
        inflightAdmissions.removeValue(forKey: key)
        if loggedOut || scopeGeneration != startGen {
            for continuation in entry.waiters.values {
                continuation.resume(throwing: DirectAdmissionError.hardStop(RouteError(.accessRevoked)))
            }
            return
        }
        if routeKind == .direct && knownNetworkGeneration != networkGeneration {
            for continuation in entry.waiters.values {
                continuation.resume(throwing: DirectAdmissionError.hardStop(
                    RouteError(.transportLostBeforeDispatch, routeKind: .direct)
                ))
            }
            return
        }
        switch result {
        case .success(let session):
            for continuation in entry.waiters.values {
                continuation.resume(returning: session)
            }
        case .failure(let error):
            for continuation in entry.waiters.values {
                continuation.resume(throwing: error)
            }
        }
    }

    private func runDirectChallengeWithBudget(
        descriptor: RouteEndpointDescriptor, verifier: any RoutePlatformProvider,
        startGen: UInt64
    ) async throws -> RouteSessionChallengeResponse {
        let budgetMs = coldProbeBudgetMs
        let clockRef = clock
        let observer = AlternateResponseObserver()
        return try await withThrowingTaskGroup(of: RouteSessionChallengeResponse.self) { group in
            group.addTask {
                try await self.runChallenge(
                    descriptor: descriptor, verifier: verifier, startGen: startGen, observer: observer
                )
            }
            group.addTask {
                try await clockRef.sleep(milliseconds: budgetMs)
                try Task.checkCancellation()
                if let observed = observer.snapshot() {
                    if !(200..<300).contains(observed.status) {
                        throw URLSessionAlternateTransport.classifyHTTPErrorBody(
                            observed.body, status: observed.status, routeKind: .direct
                        )
                    }
                    throw RouteError(.ambiguousPlatformError, routeKind: .direct)
                }
                throw RouteError(.reachabilityTimeout, routeKind: .direct)
            }
            guard let first = try await group.next() else {
                throw RouteError(.reachabilityTimeout, routeKind: .direct)
            }
            group.cancelAll()
            return first
        }
    }

    private func runChallenge(
        descriptor: RouteEndpointDescriptor,
        verifier: any RoutePlatformProvider,
        startGen: UInt64,
        observer: AlternateResponseObserver? = nil
    ) async throws -> RouteSessionChallengeResponse {
        guard let origin = descriptor.origin, let hostKeyRef = descriptor.hostKeyRef else {
            throw RouteError(.malformedDiscovery, routeKind: descriptor.kind)
        }
        try RouteOriginValidator.validateHTTPSOrigin(origin, kind: descriptor.kind)
        if let signer = verifier as? any ComputerRequestPlatform,
           !signer.trustsHost(computerID: computerID, origin: origin, keyRef: hostKeyRef, kind: descriptor.kind) {
            throw RouteError(.originOrPeerMismatch, routeKind: descriptor.kind)
        }
        let nonce = platform.generateNonce()
        let request = RouteSessionChallengeRequest(
            clientNonce: nonce,
            intendedOrigin: origin,
            computerId: computerID,
            hostIncarnation: descriptor.hostIncarnation,
            routeId: descriptor.routeId,
            bindingRevision: descriptor.revision
        )
        let body = try JSONEncoder().encode(request)
        // Credential-free challenge: zero Cloud Bearer, zero cookies, zero grants.
        let (raw, status): (Data, Int)
        if let urlTransport = alternateTransport as? URLSessionAlternateTransport {
            (raw, status) = try await urlTransport.send(
                origin: origin, routeKind: descriptor.kind, method: "POST",
                path: "/v1/route-sessions/challenge", query: [], headers: [:], body: body,
                observer: observer
            )
        } else {
            (raw, status) = try await alternateTransport.send(
                origin: origin, routeKind: descriptor.kind, method: "POST",
                path: "/v1/route-sessions/challenge", query: [], headers: [:], body: body
            )
        }
        guard (200..<300).contains(status) else {
            throw URLSessionAlternateTransport.classifyHTTPErrorBody(raw, status: status, routeKind: descriptor.kind)
        }
        let unwrapped = try unwrapEnvelope(raw, status: status, routeKind: descriptor.kind)
        let challenge: RouteSessionChallengeResponse
        do {
            challenge = try JSONDecoder().decode(RouteSessionChallengeResponse.self, from: unwrapped)
        } catch {
            throw RouteError(.hostProofInvalid, routeKind: descriptor.kind)
        }

        let now = clock.nowUnixSeconds
        guard !challenge.challengeId.isEmpty,
              challenge.clientNonce == nonce,
              challenge.computerId == computerID,
              challenge.hostIncarnation == descriptor.hostIncarnation,
              challenge.routeId == descriptor.routeId,
              challenge.bindingRevision == descriptor.revision,
              challenge.hostKeyRef == hostKeyRef,
              challenge.expiresAt > now else {
            throw RouteError(.hostProofInvalid, routeKind: descriptor.kind)
        }

        let verified = try await verifier.verifyHostProof(
            challenge,
            routeKind: descriptor.kind,
            expectedOrigin: origin,
            expectedHostKeyRef: hostKeyRef,
            clientNonce: nonce,
            nowUnixSeconds: now
        )
        guard verified else {
            throw RouteError(.hostProofInvalid, routeKind: descriptor.kind)
        }
        try ensureSameScope(startGen)
        return challenge
    }

    private func sendDemand(
        _ method: String, path: String, deviceKeyID: String, body: Data? = nil, expectedGen: UInt64?
    ) async throws -> Data {
        guard let signer = platform as? any NativeDeviceSigner else { throw RouteError(.unauthenticated) }
        let headers = method == "DELETE" ? ["x-talos-device-key": deviceKeyID] : [:]
        var request = try controlHTTP.makeRequest(method, path, [], body, headers)
        let proof = try await signer.signNative(
            computerID: computerID, deviceKeyID: deviceKeyID, binding: request.computerBinding()
        )
        guard HTTPClient.safeHeader(proof) else { throw RouteError(.unauthenticated) }
        request.setValue(proof, forHTTPHeaderField: "x-talos-device-proof")
        if let expectedGen { try ensureSameScope(expectedGen) }
        do {
            let (data, response) = try await controlHTTP.send(request) {
                try await controlHTTP.session.data(for: request)
            }
            return try controlHTTP.payload(data, response, raw: false)
        } catch {
            throw HTTPClient.failure(error)
        }
    }

    private func acquireDemandLease(
        deviceKeyID: String,
        sessionID: String,
        operations: [RouteOperation],
        startGen: UInt64
    ) async throws -> (holderID: UUID, response: AcquireRouteDemandResponse) {
        try ensureSameScope(startGen)
        try Task.checkCancellation()
        let canonicalOps = Array(Set(operations)).sorted { $0.rawValue < $1.rawValue }
        let key = DemandKey(
            scopeGeneration: startGen,
            deviceKeyID: deviceKeyID,
            sessionID: sessionID,
            operations: canonicalOps
        )
        let waiterID = UUID()
        let now = clock.nowUnixSeconds
        if inflightDemands[key] == nil,
           let match = activeDemands.first(where: {
               $0.value.key == key && $0.value.scopeGeneration == startGen && $0.value.expiresAt > now && !$0.value.holders.isEmpty
           }) {
            var active = match.value
            active.holders.insert(waiterID)
            activeDemands[match.key] = active
            return (waiterID, active.response)
        }
        let inflightID: UUID
        if let existing = inflightDemands[key] {
            inflightID = existing.id
        } else {
            inflightID = UUID()
        }

        let response: AcquireRouteDemandResponse = try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                if Task.isCancelled {
                    continuation.resume(throwing: CancellationError())
                    return
                }
                if (try? ensureSameScope(startGen)) == nil {
                    continuation.resume(throwing: RouteError(.accessRevoked))
                    return
                }
                if var existing = inflightDemands[key] {
                    existing.waiters[waiterID] = continuation
                    inflightDemands[key] = existing
                    return
                }
                let targetID = inflightID
                let path: String
                do {
                    path = "/v1/computers/\(try GatewayClient.component(computerID))/demand"
                } catch {
                    continuation.resume(throwing: error)
                    return
                }
                let request = AcquireRouteDemandRequest(
                    clientRequestId: platform.generateRequestID(),
                    deviceKeyId: deviceKeyID,
                    targetSessionId: sessionID,
                    operations: canonicalOps
                )
                var entry = InflightDemand(
                    id: targetID,
                    deviceKeyID: deviceKeyID,
                    scopeGeneration: startGen,
                    waiters: [waiterID: continuation],
                    task: nil
                )
                let task = Task<Void, Never> {
                    do {
                        let body = try JSONEncoder().encode(request)
                        let data: Data
                        do {
                            data = try await self.sendDemand(
                                "POST", path: path, deviceKeyID: deviceKeyID, body: body, expectedGen: startGen
                            )
                        } catch let error as ServiceError {
                            throw self.mapControlError(error, routeKind: .tunnel)
                        }
                        guard let response = try? JSONDecoder().decode(AcquireRouteDemandResponse.self, from: data),
                              !response.demandId.isEmpty, response.computerId == self.computerID else {
                            throw RouteError(.malformedDiscovery, routeKind: .tunnel)
                        }
                        self.completeInflightDemand(
                            key: key, inflightID: targetID, deviceKeyID: deviceKeyID,
                            startGen: startGen, result: .success(response)
                        )
                    } catch {
                        self.completeInflightDemand(
                            key: key, inflightID: targetID, deviceKeyID: deviceKeyID,
                            startGen: startGen, result: .failure(error)
                        )
                    }
                }
                entry.task = task
                inflightDemands[key] = entry
            }
        } onCancel: {
            Task { await self.cancelDemandWaiter(key: key, waiterID: waiterID) }
        }

        do {
            try ensureSameScope(startGen)
            try Task.checkCancellation()
        } catch {
            await releaseDemandHolder(response.demandId, holderID: waiterID, deviceKeyID: deviceKeyID, expectedGen: startGen)
            throw error
        }
        return (waiterID, response)
    }

    private func cancelDemandWaiter(key: DemandKey, waiterID: UUID) {
        guard var entry = inflightDemands[key],
              let continuation = entry.waiters.removeValue(forKey: waiterID) else { return }
        if entry.waiters.isEmpty {
            inflightDemands.removeValue(forKey: key)
            // Keep the already-dispatched POST /demand alive under the active auth scope so
            // any server-admitted demandId is released once upon completion; invalidate() cancels it on logout.
            if let task = entry.task {
                abandonedDemandTasks[entry.id] = task
            }
        } else {
            inflightDemands[key] = entry
        }
        continuation.resume(throwing: CancellationError())
    }

    private func completeInflightDemand(
        key: DemandKey,
        inflightID: UUID,
        deviceKeyID: String,
        startGen: UInt64,
        result: Result<AcquireRouteDemandResponse, Error>
    ) {
        abandonedDemandTasks.removeValue(forKey: inflightID)
        guard let entry = inflightDemands[key], entry.id == inflightID else {
            if case .success(let response) = result, !loggedOut, scopeGeneration == startGen {
                spawnTrackedRelease(response.demandId, deviceKeyID: deviceKeyID, expectedGen: startGen)
            }
            return
        }
        inflightDemands.removeValue(forKey: key)
        switch result {
        case .failure(let error):
            for continuation in entry.waiters.values {
                continuation.resume(throwing: error)
            }
        case .success(let response):
            if entry.waiters.isEmpty {
                if !loggedOut, scopeGeneration == startGen {
                    spawnTrackedRelease(response.demandId, deviceKeyID: deviceKeyID, expectedGen: startGen)
                }
                return
            }
            if loggedOut || scopeGeneration != startGen {
                for continuation in entry.waiters.values {
                    continuation.resume(throwing: RouteError(.accessRevoked))
                }
                return
            }
            let holderIDs = Set(entry.waiters.keys)
            if var existing = activeDemands[response.demandId] {
                existing.holders.formUnion(holderIDs)
                existing.expiresAt = max(existing.expiresAt, response.expiresAt)
                activeDemands[response.demandId] = existing
            } else {
                activeDemands[response.demandId] = ActiveDemand(
                    key: key,
                    response: response,
                    deviceKeyID: deviceKeyID,
                    scopeGeneration: startGen,
                    holders: holderIDs,
                    expiresAt: response.expiresAt
                )
            }
            for continuation in entry.waiters.values {
                continuation.resume(returning: response)
            }
        }
    }

    @discardableResult
    private func spawnTrackedRelease(
        _ demandID: String, deviceKeyID: String, expectedGen: UInt64
    ) -> Task<Void, Never> {
        let releaseID = UUID()
        let task = Task<Void, Never> {
            defer { self.abandonedDemandTasks.removeValue(forKey: releaseID) }
            await self.releaseDemandBestEffort(demandID, deviceKeyID: deviceKeyID, expectedGen: expectedGen)
        }
        abandonedDemandTasks[releaseID] = task
        return task
    }

    private func releaseDemandHolder(
        _ demandID: String, holderID: UUID, deviceKeyID: String, expectedGen: UInt64
    ) async {
        guard var active = activeDemands[demandID], active.holders.remove(holderID) != nil else {
            return
        }
        if !active.holders.isEmpty {
            activeDemands[demandID] = active
            return
        }
        activeDemands.removeValue(forKey: demandID)
        let releaseTask = spawnTrackedRelease(demandID, deviceKeyID: deviceKeyID, expectedGen: expectedGen)
        if !Task.isCancelled {
            await releaseTask.value
        }
    }

    private func releaseDemandBestEffort(_ demandID: String, deviceKeyID: String, expectedGen: UInt64? = nil) async {
        if let expectedGen, (loggedOut || scopeGeneration != expectedGen) {
            return
        }
        guard let comp = try? GatewayClient.component(computerID),
              let encodedDemand = try? GatewayClient.component(demandID) else { return }
        _ = try? await sendDemand(
            "DELETE", path: "/v1/computers/\(comp)/demand/\(encodedDemand)",
            deviceKeyID: deviceKeyID, expectedGen: expectedGen
        )
    }

    private func sendGrantRequest(path: String, body: Data, routeKind: RouteKind) async throws -> Data {
        let urlRequest: URLRequest
        do {
            urlRequest = try controlHTTP.makeRequest("POST", path, [], body, [:])
        } catch let error as ServiceError {
            throw mapControlError(error, routeKind: routeKind)
        }
        let bytes: Data
        let response: HTTPURLResponse
        do {
            (bytes, response) = try await controlHTTP.send(urlRequest) {
                try await self.controlHTTP.session.data(for: urlRequest)
            }
            try Task.checkCancellation()
        } catch let error as ServiceError {
            throw mapControlError(error, routeKind: routeKind)
        } catch is CancellationError {
            throw CancellationError()
        } catch {
            throw RouteError(.transportLostBeforeDispatch, routeKind: routeKind)
        }
        if routeKind == .tunnel,
           response.statusCode == 503,
           response.value(forHTTPHeaderField: ComputerRoutesConstants.headerRouteDraining)?
               .trimmingCharacters(in: .whitespacesAndNewlines) == "1" {
            let errorObj = (try? JSONSerialization.jsonObject(with: bytes) as? [String: Any])?["error"] as? [String: Any]
            let code = errorObj?["code"] as? String
            let message = (errorObj?["message"] as? String)?.lowercased() ?? ""
            if (code == nil || code == "serviceUnavailable") && !message.contains("revoked") {
                let retryAfterMs = response.value(forHTTPHeaderField: "Retry-After")
                    .flatMap { UInt64($0.trimmingCharacters(in: .whitespacesAndNewlines)) }
                    .map { $0 &* 1_000 }
                throw RouteError(
                    .leaseUnavailableOrExpired,
                    routeKind: .tunnel,
                    retryAfterMs: retryAfterMs,
                    routeDraining: true
                )
            }
        }
        do {
            return try controlHTTP.payload(bytes, response, raw: false)
        } catch let error as ServiceError {
            throw mapControlError(error, routeKind: routeKind)
        }
    }

    private func openAlternateSession(
        sessionKey: SessionKey,
        descriptor: RouteEndpointDescriptor,
        resolved: ResolveComputerRouteResponse,
        challenge: RouteSessionChallengeResponse,
        deviceKeyID: String,
        sessionID: String,
        operation: RouteOperation,
        startGen: UInt64
    ) async throws -> CreateRouteSessionResponse {
        guard let origin = descriptor.origin else {
            throw RouteError(.malformedDiscovery, routeKind: descriptor.kind)
        }
        let operations = [operation]
        let grantRequest = IssueRouteGrantRequest(
            routeId: descriptor.routeId,
            kind: descriptor.kind,
            origin: origin,
            hostIncarnation: descriptor.hostIncarnation,
            authorityEpoch: resolved.authorityEpoch,
            bindingRevision: descriptor.revision,
            deploymentRevision: resolved.deploymentRevision,
            deviceKeyId: deviceKeyID,
            targetSessionId: sessionID,
            operations: operations
        )
        let grantPath = "/v1/computers/\(try GatewayClient.component(computerID))/grants"
        let grantData = try await sendGrantRequest(
            path: grantPath,
            body: try JSONEncoder().encode(grantRequest),
            routeKind: descriptor.kind
        )
        let nowAfterGrant = clock.nowUnixSeconds
        guard let grant = try? JSONDecoder().decode(IssueRouteGrantResponse.self, from: grantData),
              !grant.grantToken.isEmpty,
              !grant.grantId.isEmpty,
              grant.routeId == descriptor.routeId,
              grant.routeKind == descriptor.kind,
              grant.authorityEpoch == resolved.authorityEpoch,
              grant.issuedAt > 0,
              grant.expiresAt > grant.issuedAt,
              grant.expiresAt - grant.issuedAt <= ComputerRoutesConstants.maxGrantTTLSeconds,
              grant.expiresAt > nowAfterGrant else {
            throw RouteError(.grantInvalidOrConsumed, routeKind: descriptor.kind)
        }

        try ensureSameScope(startGen)
        let now = clock.nowUnixSeconds
        let createProofContext = RouteSessionCreateProofContext(
            challengeId: challenge.challengeId,
            clientNonce: challenge.clientNonce,
            computerId: computerID,
            hostIncarnation: descriptor.hostIncarnation,
            routeId: descriptor.routeId,
            routeKind: descriptor.kind,
            origin: origin,
            bindingRevision: descriptor.revision,
            deviceKeyId: deviceKeyID,
            grantId: grant.grantId,
            grantToken: grant.grantToken,
            targetSessionId: sessionID,
            requestedOperations: operations,
            issuedAt: now,
            expiresAt: min(grant.expiresAt, now + 30),
            nonce: platform.generateNonce()
        )
        let deviceProof = try await platform.signSessionCreateProof(createProofContext)
        guard HTTPClient.safeHeader(deviceProof) else {
            throw RouteError(.unauthenticated, routeKind: descriptor.kind)
        }
        try ensureSameScope(startGen)
        if descriptor.kind == .direct {
            guard await platform.networkGeneration() == sessionKey.networkGeneration,
                  knownNetworkGeneration == sessionKey.networkGeneration else {
                throw RouteError(.transportLostBeforeDispatch, routeKind: .direct)
            }
        }

        let sessionRequest = CreateRouteSessionRequest(
            challengeId: challenge.challengeId,
            grantToken: grant.grantToken,
            deviceKeyId: deviceKeyID,
            deviceProof: deviceProof
        )
        // Session creation on Direct/Tunnel origin carries NO Cloud Bearer credential.
        let (raw, status) = try await alternateTransport.send(
            origin: origin, routeKind: descriptor.kind, method: "POST",
            path: "/v1/route-sessions", query: [], headers: [:],
            body: try JSONEncoder().encode(sessionRequest)
        )
        guard (200..<300).contains(status) else {
            throw URLSessionAlternateTransport.classifyHTTPErrorBody(raw, status: status, routeKind: descriptor.kind)
        }
        let unwrapped = try unwrapEnvelope(raw, status: status, routeKind: descriptor.kind)
        let nowAfterSession = clock.nowUnixSeconds
        guard let session = try? JSONDecoder().decode(CreateRouteSessionResponse.self, from: unwrapped),
              !session.routeSessionId.isEmpty,
              HTTPClient.safeHeader(session.sessionToken),
              !session.decisionId.isEmpty,
              session.routeId == descriptor.routeId,
              session.routeKind == descriptor.kind,
              session.allowedOperations == [operation],
              session.expiresAt > nowAfterSession,
              session.expiresAt - nowAfterSession <= ComputerRoutesConstants.maxSessionTTLSeconds else {
            throw RouteError(.grantInvalidOrConsumed, routeKind: descriptor.kind)
        }

        try ensureSameScope(startGen)
        if descriptor.kind == .direct {
            guard await platform.networkGeneration() == sessionKey.networkGeneration,
                  knownNetworkGeneration == sessionKey.networkGeneration else {
                throw RouteError(.transportLostBeforeDispatch, routeKind: .direct)
            }
        }
        storeSession(sessionKey, session: CachedSession(
            response: session, origin: origin, scopeGeneration: startGen, lastAccess: nextCacheTick()
        ))
        return session
    }

    // MARK: - Helpers

    private func makeSessionKey(
        deviceKeyID: String,
        sessionID: String,
        operation: RouteOperation,
        descriptor: RouteEndpointDescriptor,
        resolved: ResolveComputerRouteResponse,
        networkGeneration: UInt64,
        origin: String
    ) -> SessionKey {
        SessionKey(
            deviceKeyID: deviceKeyID,
            sessionID: sessionID,
            operation: operation,
            routeKind: descriptor.kind,
            origin: origin,
            deploymentRevision: resolved.deploymentRevision,
            bindingRevision: descriptor.revision,
            hostIncarnation: descriptor.hostIncarnation,
            authorityEpoch: resolved.authorityEpoch,
            hostKeyRef: descriptor.hostKeyRef, routeID: descriptor.routeId,
            networkGeneration: networkGeneration
        )
    }

    private func registerStream(
        _ id: UUID, routeKind: RouteKind, task: Task<Void, Never>, finish: @escaping @Sendable (Error) -> Void
    ) {
        activeStreams[id] = ActiveStreamHandle(routeKind: routeKind, task: task, finish: finish)
    }

    private func unregisterStream(_ id: UUID) {
        activeStreams.removeValue(forKey: id)
    }

    private func evictSession(_ key: SessionKey) {
        sessions.removeValue(forKey: key)
    }

    private func nextCacheTick() -> UInt64 {
        cacheTick &+= 1
        return cacheTick
    }

    private func storeResolve(_ key: ResolveKey, response: ResolveComputerRouteResponse) {
        let now = clock.nowUnixSeconds
        cachedResolves[key] = CachedResolveEntry(response: response, lastAccess: nextCacheTick())
        pruneResolves(nowUnix: now)
    }

    private func pruneResolves(nowUnix: Int64) {
        cachedResolves = cachedResolves.filter { entry in
            entry.key.scopeGeneration == scopeGeneration &&
            entry.value.response.expiresAt > nowUnix &&
            (knownNetworkGeneration == nil || entry.key.networkGeneration == knownNetworkGeneration)
        }
        while cachedResolves.count > maxCacheEntries {
            guard let victim = cachedResolves.min(by: {
                $0.value.lastAccess == $1.value.lastAccess
                    ? $0.value.response.expiresAt < $1.value.response.expiresAt
                    : $0.value.lastAccess < $1.value.lastAccess
            })?.key else { break }
            cachedResolves.removeValue(forKey: victim)
        }
    }

    private func storeSession(_ key: SessionKey, session: CachedSession) {
        let now = clock.nowUnixSeconds
        sessions[key] = session
        pruneSessions(nowUnix: now)
    }

    private func pruneSessions(nowUnix: Int64) {
        sessions = sessions.filter { entry in
            entry.value.scopeGeneration == scopeGeneration &&
            entry.value.response.expiresAt > nowUnix &&
            (entry.key.routeKind != .direct || knownNetworkGeneration == nil || entry.key.networkGeneration == knownNetworkGeneration)
        }
        while sessions.count > maxCacheEntries {
            guard let victim = sessions.min(by: {
                $0.value.lastAccess == $1.value.lastAccess
                    ? $0.value.response.expiresAt < $1.value.response.expiresAt
                    : $0.value.lastAccess < $1.value.lastAccess
            })?.key else { break }
            sessions.removeValue(forKey: victim)
        }
    }

    private func isDirectSuppressed(_ key: SuppressionKey) -> Bool {
        let nowMono = clock.nowMonotonicMillis
        pruneSuppressions(nowMono: nowMono)
        guard var entry = suppressedDirectUntilMs[key], nowMono < entry.untilMs else {
            suppressedDirectUntilMs.removeValue(forKey: key)
            return false
        }
        entry.lastAccess = nextCacheTick()
        suppressedDirectUntilMs[key] = entry
        return true
    }

    private func suppressDirect(_ key: SuppressionKey) {
        let nowMono = clock.nowMonotonicMillis
        suppressedDirectUntilMs[key] = SuppressionEntry(
            untilMs: nowMono &+ suppressionTTLMs,
            lastAccess: nextCacheTick()
        )
        pruneSuppressions(nowMono: nowMono)
    }

    private func pruneSuppressions(nowMono: UInt64) {
        suppressedDirectUntilMs = suppressedDirectUntilMs.filter { entry in
            entry.value.untilMs > nowMono &&
            (knownNetworkGeneration == nil || entry.key.networkGeneration == knownNetworkGeneration)
        }
        while suppressedDirectUntilMs.count > maxCacheEntries {
            guard let victim = suppressedDirectUntilMs.min(by: {
                $0.value.lastAccess == $1.value.lastAccess
                    ? $0.value.untilMs < $1.value.untilMs
                    : $0.value.lastAccess < $1.value.lastAccess
            })?.key else { break }
            suppressedDirectUntilMs.removeValue(forKey: victim)
        }
    }

    private func warmSession(
        deviceKeyID: String,
        sessionID: String,
        operation: RouteOperation,
        descriptor: RouteEndpointDescriptor,
        resolved: ResolveComputerRouteResponse,
        networkGeneration: UInt64
    ) -> (CachedSession, SessionKey)? {
        guard let origin = descriptor.origin else { return nil }
        let now = clock.nowUnixSeconds
        pruneSessions(nowUnix: now)
        let key = makeSessionKey(
            deviceKeyID: deviceKeyID, sessionID: sessionID, operation: operation,
            descriptor: descriptor, resolved: resolved, networkGeneration: networkGeneration, origin: origin
        )
        guard var cached = sessions[key],
              cached.scopeGeneration == scopeGeneration,
              cached.response.expiresAt > now,
              cached.response.allowedOperations == [operation] else {
            sessions[key] = nil
            return nil
        }
        cached.lastAccess = nextCacheTick()
        sessions[key] = cached
        return (cached, key)
    }

    private func alternateAuthHeaders(
        session: CreateRouteSessionResponse,
        origin: String,
        deviceKeyID: String,
        operation: RouteOperation,
        targetSessionID: String,
        path: String,
        query: [URLQueryItem],
        binding: String? = nil
    ) async throws -> [String: String] {
        let exactRequestPath = try binding ?? URLSessionAlternateTransport.wireRequestPath(
            path, query: query, routeKind: session.routeKind
        )
        let now = clock.nowUnixSeconds
        let context = RouteRequestProofContext(
            routeSessionId: session.routeSessionId,
            deviceKeyId: deviceKeyID,
            computerId: computerID,
            routeId: session.routeId,
            routeKind: session.routeKind,
            origin: origin,
            requestPath: exactRequestPath,
            operation: operation,
            targetSessionId: targetSessionID,
            issuedAt: now,
            expiresAt: min(session.expiresAt, now + 30),
            nonce: platform.generateNonce()
        )
        let proof = try await platform.signRequestProof(context)
        guard HTTPClient.safeHeader(proof) else {
            throw RouteError(.unauthenticated, routeKind: session.routeKind)
        }
        // Restricted ingress strictly forbids Authorization and Native fallback headers.
        return [
            "x-talos-route-session": session.sessionToken,
            "x-talos-device-proof": proof
        ]
    }

    @discardableResult
    private func ensureActiveScope() throws -> UInt64 {
        guard !loggedOut, automaticDevice?.isCurrent() != false else { throw RouteError(.accessRevoked) }
        return scopeGeneration
    }

    private func ensureSameScope(_ expected: UInt64) throws {
        guard try ensureActiveScope() == expected else {
            throw RouteError(.accessRevoked)
        }
    }

    private func fenceStream(
        _ upstream: AsyncThrowingStream<ServerEvent, Error>,
        expectedGeneration: UInt64
    ) -> AsyncThrowingStream<ServerEvent, Error> {
        let streamID = UUID()
        let (stream, continuation) = AsyncThrowingStream<ServerEvent, Error>.makeStream(
            bufferingPolicy: .bufferingOldest(256)
        )
        let forwarder = Task {
            defer { self.unregisterStream(streamID) }
            do {
                for try await event in upstream {
                    try self.ensureSameScope(expectedGeneration)
                    if case .dropped = continuation.yield(event) { throw ServiceError.network }
                }
                try self.ensureSameScope(expectedGeneration)
                continuation.finish()
            } catch {
                if (try? self.ensureSameScope(expectedGeneration)) == nil {
                    continuation.finish(throwing: RouteError(.accessRevoked))
                } else {
                    continuation.finish(throwing: error)
                }
            }
        }
        registerStream(streamID, routeKind: .native, task: forwarder, finish: { err in continuation.finish(throwing: err) })
        continuation.onTermination = { _ in
            forwarder.cancel()
            Task { await self.unregisterStream(streamID) }
        }
        return stream
    }

    private func unwrapEnvelope(_ data: Data, status: Int, routeKind: RouteKind) throws -> Data {
        guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let envelopeStatus = object["status"] as? String else {
            throw RouteError(.malformedDiscovery, routeKind: routeKind)
        }
        if envelopeStatus == "error" {
            let code = (object["error"] as? [String: Any])?["code"] as? String
            throw mapServerCode(code, status: status, routeKind: routeKind)
        }
        guard envelopeStatus == "success", let payload = object["data"],
              let bytes = try? JSONSerialization.data(withJSONObject: payload, options: [.fragmentsAllowed]) else {
            throw RouteError(.malformedDiscovery, routeKind: routeKind)
        }
        return bytes
    }

    private func mapControlError(_ error: ServiceError, routeKind: RouteKind? = nil) -> RouteError {
        switch error {
        case .unauthorized: return RouteError(.unauthenticated)
        case .forbidden: return RouteError(.accessDenied, routeKind: routeKind)
        case .unavailable: return RouteError(.leaseUnavailableOrExpired, routeKind: routeKind)
        case .invalidRequest: return RouteError(.operationNotAllowed, routeKind: routeKind)
        case .invalidResponse: return RouteError(.malformedDiscovery, routeKind: routeKind)
        case .server(let code): return mapServerCode(code, status: 400, routeKind: routeKind, fromControl: true)
        case .network: return RouteError(.transportLostBeforeDispatch, routeKind: routeKind)
        }
    }

    private func mapServerCode(
        _ code: String?, status: Int, routeKind: RouteKind?, fromControl: Bool = false
    ) -> RouteError {
        switch code {
        case "unauthenticated", "unauthorized":
            return RouteError(.unauthenticated, routeKind: fromControl ? nil : routeKind)
        case "permissionDenied": return RouteError(.accessDenied, routeKind: routeKind)
        case "accessRevoked": return RouteError(.accessRevoked, routeKind: routeKind)
        case "staleAuthorityEpoch": return RouteError(.staleAuthorityEpoch, routeKind: routeKind)
        case "operationNotAllowed": return RouteError(.operationNotAllowed, routeKind: routeKind)
        case "resourceExpired": return RouteError(.leaseUnavailableOrExpired, routeKind: routeKind)
        case "conflict": return RouteError(.conflictingRouteMode, routeKind: routeKind)
        case "serviceUnavailable": return RouteError(.leaseUnavailableOrExpired, routeKind: routeKind)
        default: return URLSessionAlternateTransport.classifyHTTPStatus(status, routeKind: routeKind ?? .native)
        }
    }
}
