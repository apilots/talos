import Foundation
import TalosModels
import TalosWire

public enum JSONRPCError: Error, Equatable, Sendable {
    case closed
    case timeout
    case incompatibleVersion
    case protocolError(code: Int64)
}

/// One app-server connection. Supply arbitrary stdout chunks and an atomic,
/// concurrent-safe writer for complete newline-terminated stdin frames.
/// The host owns the channel lifetime and calls close() when disconnecting.
public actor JSONRPCTransport: GatewayTransport {
    // Match app-server's default frame budget, including base64 overhead.
    private static let maxFrameBytes = 68 * 1024 * 1024
    private typealias Stream = AsyncThrowingStream<GatewayValue, Error>
    private let input: AsyncThrowingStream<Data, Error>
    private let write: @Sendable (Data) async throws -> Void
    private var credentials: GatewayValue
    private let responseTimeout: Duration
    private let computerID: String?
    private var reader: Task<Void, Never>?
    private var failure: Error?
    private var nextID: Int64 = 1
    private var pending: [Int64: Stream.Continuation] = [:]
    private var viewers: [String: AsyncThrowingStream<Data, Error>.Continuation] = [:]
    private var subscribers: [UUID: Stream.Continuation] = [:]

    public init(
        input: AsyncThrowingStream<Data, Error>, token: String? = nil, computerID: String? = nil,
        responseTimeout: Duration = .seconds(30),
        write: @escaping @Sendable (Data) async throws -> Void
    ) {
        self.input = input
        self.write = write
        self.computerID = computerID
        self.responseTimeout = responseTimeout
        credentials = Self.credentials(token)
    }

    /// Rotate credentials for subsequent requests. An in-flight request keeps its original actor.
    public func setSessionToken(_ token: String?) {
        credentials = Self.credentials(token)
    }

    private static func credentials(_ token: String?) -> GatewayValue {
        token.map {
            .object(["credential": .object(["type": .string("existing_session_token"), "token": .string($0)])])
        } ?? .null
    }

    public func initialize(clientName: String, version: String) async throws -> Wire.InitializeResponse {
        try await GatewayAPI(transport: self).initialize(.init(
            capabilities: .init(protocol_version: Wire.protocolVersion, supports_event_replay: true,
                                supports_server_requests: false),
            client_info: .init(kind: .sdk, name: clientName, version: version)))
    }

    deinit {
        reader?.cancel()
        for stream in subscribers.values { stream.finish(throwing: JSONRPCError.closed) }
        for viewer in viewers.values { viewer.finish(throwing: JSONRPCError.closed) }
    }

    /// Register before subscribing. Each consumer receives whole JSON-RPC notifications.
    public func notifications() -> AsyncThrowingStream<GatewayValue, Error> {
        let (stream, continuation) = Stream.makeStream(bufferingPolicy: .bufferingOldest(256))
        if let failure {
            continuation.finish(throwing: failure)
        } else {
            let key = UUID()
            subscribers[key] = continuation
            continuation.onTermination = { [weak self] _ in Task { await self?.removeSubscriber(key) } }
            startReader()
        }
        return stream
    }

    private func removeSubscriber(_ key: UUID) {
        subscribers.removeValue(forKey: key)
    }

    public func close() {
        finish(JSONRPCError.closed)
    }

    private func finish(_ error: Error) {
        guard failure == nil else { return }
        failure = error
        reader?.cancel()
        for stream in pending.values { stream.finish(throwing: error) }
        for stream in subscribers.values { stream.finish(throwing: error) }
        for viewer in viewers.values { viewer.finish(throwing: error) }
        viewers.removeAll()
        pending.removeAll()
        subscribers.removeAll()
    }

    public func call(_ method: String, params: GatewayValue) async throws -> GatewayValue {
        try Task.checkCancellation()
        if let failure { throw failure }
        let isPublic = method == "initialize" || method.hasPrefix("auth/login/") || method.hasPrefix("auth/session/")
        if let computerID { try HTTPGateway.checkOwner(computerID, params: params) }
        let id = nextID
        nextID += 1
        var frame: [String: GatewayValue] = [
            "method": .string(method), "id": .integer(id), "actor_credentials": isPublic ? .null : credentials,
            "params": params
        ]
        if let computerID { frame["computerId"] = .string(computerID) }
        let (stream, continuation) = Stream.makeStream()
        pending[id] = continuation
        defer { pending[id] = nil }
        startReader()
        try await send(frame)
        let delay: Duration = ["plugin/install", "plugin/update"].contains(method) ? .seconds(900) : responseTimeout
        let deadline = Task {
            try await Task.sleep(for: delay)
            continuation.finish(throwing: JSONRPCError.timeout)
        }
        defer { deadline.cancel() }
        var iterator = stream.makeAsyncIterator()
        let response = try await iterator.next()
        try Task.checkCancellation()
        guard let response else { throw JSONRPCError.closed }
        if method == "initialize" {
            guard let version = params["capabilities"]?["protocol_version"],
                  case .integer = version["major"], case .integer = version["minor"],
                  response["protocol_version"] == version else { throw JSONRPCError.incompatibleVersion }
            try await send(["method": .string("initialized"), "params": .null])
        }
        return response
    }

    private func send(_ fields: [String: GatewayValue]) async throws {
        if let failure { throw failure }
        var frame = fields
        frame["jsonrpc"] = .string("2.0")
        var bytes = try JSONEncoder().encode(frame)
        bytes.append(10)
        try await write(bytes)
    }

    private func startReader() {
        guard reader == nil else { return }
        reader = Task { [weak self, input] in
            do {
                var line = Data()
                for try await chunk in input {
                    for segment in chunk.split(separator: 10, omittingEmptySubsequences: false) {
                        guard segment.count <= Self.maxFrameBytes - line.count else {
                            throw ServiceError.invalidResponse
                        }
                        line.append(segment)
                        if segment.endIndex != chunk.endIndex {
                            try await self?.receive(line)
                            line.removeAll(keepingCapacity: true)
                        }
                    }
                }
                if !line.isEmpty { try await self?.receive(line) }
                await self?.close()
            } catch {
                await self?.finish(error)
            }
        }
    }

    private func receive(_ line: Data) async throws {
        if line.allSatisfy({ $0 == 13 || $0 == 32 || $0 == 9 }) { return }
        guard let frame = try? JSONDecoder().decode(GatewayValue.self, from: line),
              frame["jsonrpc"] == .string("2.0") else { throw ServiceError.invalidResponse }
        if let method = frame["method"] {
            guard method.string != nil, frame["result"] == nil, frame["error"] == nil else {
                throw ServiceError.invalidResponse
            }
            if let id = frame["id"] {
                if method.string == "client/desktop/frame", let params = frame["params"], acceptMedia(params) {
                    try await send(["id": id, "result": .object(["kind": .string("done")])])
                    return
                }
                try await send(["id": id, "error": .object([
                    "code": .integer(-32601), "message": .string("Unsupported server request")
                ])])
            } else {
                for stream in subscribers.values {
                    if case .dropped = stream.yield(frame) { stream.finish(throwing: ServiceError.network) }
                }
            }
            return
        }
        let result = Self.result(frame)
        if case .integer(let id) = frame["id"] {
            // Late responses to cancelled calls have no pending consumer.
            guard let stream = pending.removeValue(forKey: id) else { return }
            stream.yield(with: result)
            stream.finish()
        } else if frame["id"] == .null, case .failure(let error) = result {
            throw error
        } else {
            throw ServiceError.invalidResponse
        }
    }

    private static func result(_ frame: GatewayValue) -> Result<GatewayValue, Error> {
        if let error = frame["error"], frame["result"] == nil,
           case .integer(let code) = error["code"], error["message"]?.string != nil,
           [-32700, -32600, -32601, -32602, -32603, -32001, -32002].contains(code) {
            return .failure(JSONRPCError.protocolError(code: code))
        }
        guard frame["error"] == nil, let result = frame["result"] else {
            return .failure(ServiceError.invalidResponse)
        }
        switch result["status"]?.string {
        case "success":
            if let data = result["data"] { return .success(data) }
        case "error":
            if let failure = GatewayAPIError.decode(result["error"]) { return .failure(failure) }
            return .failure(HTTPClient.statusError(200, code: result["error"]?["code"]?.string))
        default: break
        }
        return .failure(ServiceError.invalidResponse)
    }
}

extension JSONRPCTransport {
    /// Register before streamOpen because the first RFB frame can precede its response.
    public func connectDesktop(_ grant: Wire.DesktopViewGrant) async throws -> DesktopStream {
        let id = grant.streamId
        guard !id.isEmpty, !grant.ticket.isEmpty, viewers[id] == nil else { throw ServiceError.invalidRequest }
        let api = GatewayAPI(transport: self)
        let (frames, sink) = AsyncThrowingStream<Data, Error>.makeStream(bufferingPolicy: .bufferingOldest(64))
        viewers[id] = sink
        do {
            try await api.desktopStreamOpen(.init(streamId: id, ticket: grant.ticket))
        } catch {
            viewers.removeValue(forKey: id)?.finish(throwing: error)
            throw error
        }
        sink.onTermination = { [weak self] reason in
            if case .cancelled = reason { Task { await self?.stopViewer(id) } }
        }
        return DesktopStream(frames: frames, output: { bytes in
            try await api.desktopStreamSend(.init(dataBase64: bytes.base64EncodedString(), streamId: id))
        }, stop: { await self.stopViewer(id) })
    }

    private func stopViewer(_ id: String) async {
        guard let sink = viewers.removeValue(forKey: id) else { return }
        sink.finish()
        try? await GatewayAPI(transport: self).desktopStreamClose(.init(streamId: id))
    }

    private func acceptMedia(_ params: GatewayValue) -> Bool {
        guard let id = params["streamId"]?.string, let sink = viewers[id] else { return false }
        if params["dataBase64"] == .null {
            viewers.removeValue(forKey: id)?.finish()
            return true
        }
        guard let base64 = params["dataBase64"]?.string, base64.utf8.count <= 88 * 1024,
              let data = Data(base64Encoded: base64), !data.isEmpty, data.count <= DesktopStream.frameLimit,
              case .enqueued = sink.yield(data) else {
            viewers.removeValue(forKey: id)?.finish(throwing: ServiceError.invalidResponse)
            return false
        }
        return true
    }
}
