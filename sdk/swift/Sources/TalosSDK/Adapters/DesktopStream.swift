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
        try await connectDesktop(grant) { request in
            let task = http.session.webSocketTask(with: request)
            task.maximumMessageSize = DesktopStream.frameLimit
            task.resume()
            return task
        }
    }

    func connectDesktop(_ grant: Wire.DesktopViewGrant, open: (URLRequest) -> any DesktopSocket) async throws -> DesktopStream {
        try Task.checkCancellation()
        guard !grant.ticket.isEmpty, !grant.streamId.isEmpty, let token = http.desktopAccessToken else {
            throw ServiceError.invalidRequest
        }
        let query = [URLQueryItem(name: "streamId", value: grant.streamId)]
        let route = try http.makeRequest("GET", "/v1/desktop/stream", query, nil, [:])
        guard var parts = route.url.flatMap({ URLComponents(url: $0, resolvingAgainstBaseURL: false) }) else {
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
        request.setValue(parts.string, forHTTPHeaderField: "Origin")
        let payload = try JSONEncoder().encode(["ticket": grant.ticket, "accessToken": token])
        guard payload.count <= 8192 else { throw ServiceError.invalidRequest }
        let socket = open(request)
        do {
            try await socket.send(.string(String(decoding: payload, as: UTF8.self)))
            try Task.checkCancellation()
        } catch {
            socket.cancel()
            throw HTTPClient.failure(error)
        }
        let (frames, sink) = AsyncThrowingStream<Data, Error>.makeStream(bufferingPolicy: .bufferingOldest(64))
        let reader = Task {
            defer { socket.cancel() }
            do {
                while !Task.isCancelled {
                    guard case .data(let bytes) = try await socket.receive(),
                          !bytes.isEmpty, bytes.count <= DesktopStream.frameLimit else {
                        throw ServiceError.invalidResponse
                    }
                    guard case .enqueued = sink.yield(bytes) else { throw ServiceError.network }
                }
                sink.finish()
            } catch { sink.finish(throwing: HTTPClient.failure(error)) }
        }
        sink.onTermination = { _ in reader.cancel(); socket.cancel() }
        return DesktopStream(frames: frames, output: { bytes in
            do { try await socket.send(.data(bytes)) }
            catch { throw HTTPClient.failure(error) }
        }, stop: { [http] in
            sink.finish()
            withExtendedLifetime(http) {}
        })
    }
}
