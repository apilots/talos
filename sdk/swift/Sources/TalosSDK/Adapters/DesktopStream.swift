import Foundation
import TalosModels
import TalosWire

extension HTTPClient {
    public func capabilities() async throws -> Wire.ServerCapabilities {
        try GatewayClient.decode(await request(GatewayRoute("GET", "/v1/capabilities", .none, .root)))
    }
}

/// A single binary viewer channel. Consume frames in order and await each send before the next.
public actor DesktopStream {
    public nonisolated let frames: AsyncThrowingStream<Data, Error>
    private let output: @Sendable (Data) async throws -> Void
    private let stop: @Sendable () async -> Void
    private var sending = false
    private var closed = false
    static let frameLimit = 64 * 1024

    init(frames: AsyncThrowingStream<Data, Error>, output: @escaping @Sendable (Data) async throws -> Void,
         stop: @escaping @Sendable () async -> Void) {
        self.frames = frames
        self.output = output
        self.stop = stop
    }

    deinit {
        if !closed { Task { [stop] in await stop() } }
    }

    public func send(_ data: Data) async throws {
        guard !closed, !sending, !data.isEmpty else { throw ServiceError.invalidRequest }
        sending = true
        defer { sending = false }
        do {
            for offset in stride(from: 0, to: data.count, by: Self.frameLimit) {
                try Task.checkCancellation()
                guard !closed else { throw ServiceError.network }
                try await output(data.dropFirst(offset).prefix(Self.frameLimit))
            }
        } catch {
            await close()
            throw error
        }
    }

    public func close() async {
        guard !closed else { return }
        closed = true
        await stop()
    }
}

protocol DesktopSocket: Sendable {
    func send(_ message: URLSessionWebSocketTask.Message) async throws
    func receive() async throws -> URLSessionWebSocketTask.Message
    func cancel()
}

extension URLSessionWebSocketTask: DesktopSocket {}

extension GatewayClient {
    /// The upgrade is credential-free. Admission is the first and only text frame.
    public func connectDesktop(_ grant: Wire.DesktopViewGrant) async throws -> DesktopStream {
        try await openDesktop(grant) { session, request in
            let task = session.webSocketTask(with: request)
            task.maximumMessageSize = DesktopStream.frameLimit
            task.resume()
            return task
        }
    }

    func connectDesktop(_ grant: Wire.DesktopViewGrant, open: (URLRequest) -> any DesktopSocket) async throws -> DesktopStream {
        try await openDesktop(grant) { _, request in open(request) }
    }

    private func openDesktop(
        _ grant: Wire.DesktopViewGrant, open: (URLSession, URLRequest) -> any DesktopSocket
    ) async throws -> DesktopStream {
        try Task.checkCancellation()
        guard !grant.ticket.isEmpty, !grant.streamId.isEmpty, let token = http.desktopAccessToken else {
            throw ServiceError.invalidRequest
        }
        let query = [URLQueryItem(name: "streamId", value: grant.streamId)]
        let route = try http.makeRequest("GET", "/v1/desktop/stream", query, nil, [:])
        let product: ComputerConnectionManager.ProductRequest?
        do {
            product = try await routeManager?.prepareDesktop(route, session: http.session, grant: grant)
        } catch {
            throw HTTPClient.failure(error)
        }
        let signed = product?.request ?? route
        guard var parts = signed.url.flatMap({ URLComponents(url: $0, resolvingAgainstBaseURL: false) }) else {
            throw ServiceError.invalidRequest
        }
        // makeRequest permits HTTP only for the package's loopback test origin.
        let scheme = parts.scheme
        parts.scheme = scheme == "http" ? "ws" : "wss"
        guard let url = parts.url else { throw ServiceError.invalidRequest }
        var request = URLRequest(url: url)
        parts.scheme = scheme
        parts.path = ""
        parts.query = nil
        let payload: Data
        if let product, product.kind != .native {
            guard let session = signed.value(forHTTPHeaderField: "x-talos-route-session"),
                  let proof = signed.value(forHTTPHeaderField: "x-talos-device-proof") else {
                throw ServiceError.unauthorized
            }
            payload = try JSONEncoder().encode(["ticket": grant.ticket, "routeSession": session, "deviceProof": proof])
        } else {
            request.setValue(parts.string, forHTTPHeaderField: "Origin")
            var admission = ["ticket": grant.ticket, "accessToken": token]
            if product != nil {
                guard let proof = signed.value(forHTTPHeaderField: "x-talos-device-proof") else {
                    throw ServiceError.unauthorized
                }
                admission["deviceProof"] = proof
            }
            payload = try JSONEncoder().encode(admission)
        }
        guard payload.count <= 8192 else { throw ServiceError.invalidRequest }
        try Task.checkCancellation()
        let socket = open(product?.session ?? http.session, request)
        var trackingID: UUID?
        do {
            if let product {
                try await routeManager?.checkProduct(product)
                trackingID = try await routeManager?.trackProduct(product) { socket.cancel() }
            }
            try await withTaskCancellationHandler {
                try await socket.send(.string(String(decoding: payload, as: UTF8.self)))
            } onCancel: { socket.cancel() }
            if let product, let trackingID {
                try await routeManager?.desktopAdmitted(trackingID, product: product)
            }
            try Task.checkCancellation()
        } catch {
            socket.cancel()
            if let trackingID { await routeManager?.finishProduct(trackingID) }
            if let product, let routeManager {
                let mapped = await routeManager.failProduct(product, error: error)
                throw HTTPClient.failure(mapped)
            }
            throw HTTPClient.failure(error)
        }
        let admittedProduct = product?.afterDesktopAdmission
        let (frames, sink) = AsyncThrowingStream<Data, Error>.makeStream(bufferingPolicy: .bufferingOldest(64))
        let reader = Task {
            defer { socket.cancel() }
            do {
                while !Task.isCancelled {
                    let message = try await socket.receive()
                    if let admittedProduct, let routeManager {
                        try await routeManager.checkProduct(admittedProduct)
                    }
                    guard case .data(let bytes) = message,
                          !bytes.isEmpty, bytes.count <= DesktopStream.frameLimit else {
                        throw ServiceError.invalidResponse
                    }
                    guard case .enqueued = sink.yield(bytes) else { throw ServiceError.network }
                }
                if let admittedProduct, let routeManager {
                    try await routeManager.checkProduct(admittedProduct)
                }
                sink.finish()
            } catch {
                if let admittedProduct, let routeManager {
                    let mapped = await routeManager.failProduct(admittedProduct, error: error)
                    sink.finish(throwing: HTTPClient.failure(mapped))
                } else {
                    sink.finish(throwing: HTTPClient.failure(error))
                }
            }
        }
        sink.onTermination = { [trackingID, routeManager] _ in
            reader.cancel()
            socket.cancel()
            if let trackingID { Task { await routeManager?.finishProduct(trackingID) } }
        }
        return DesktopStream(frames: frames, output: { [admittedProduct, routeManager] bytes in
            do {
                if let admittedProduct, let routeManager {
                    try await routeManager.checkProduct(admittedProduct)
                }
                try await socket.send(.data(bytes))
            } catch {
                if let admittedProduct, let routeManager {
                    let mapped = await routeManager.failProduct(admittedProduct, error: error)
                    throw HTTPClient.failure(mapped)
                }
                throw HTTPClient.failure(error)
            }
        }, stop: { [http] in
            sink.finish()
            withExtendedLifetime(http) {}
        })
    }
}
