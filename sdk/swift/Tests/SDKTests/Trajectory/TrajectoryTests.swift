import Foundation
import TalosModels
import TalosSDK
import TalosWire
import Testing

private struct TrajectoryTransport: GatewayTransport {
    let handler: @Sendable (String, GatewayValue) throws -> GatewayValue

    func call(_ method: String, params: GatewayValue) async throws -> GatewayValue {
        try handler(method, params)
    }
}

private func page(_ text: String, next: String? = nil, id: String = "p", encoding: String = "utf8Json") -> GatewayValue {
    .object(["payloadId": .string(id), "data": .string(text), "encoding": .string(encoding),
             "nextCursor": next.map(GatewayValue.string) ?? .null])
}

struct TrajectoryTests {
    private let identity = Wire.AgentTurnRef(sessionId: "s", turnId: "t")
    private let ref = Wire.PayloadRef(payloadId: "p")

    @Test func assemblesPagesAndPreservesArguments() async throws {
        let api = GatewayAPI(transport: TrajectoryTransport { method, params in
            #expect(method == "trajectory/readPayload")
            #expect(params["limitBytes"] == .integer(262144))
            #expect(params["payloadId"] == .string("p"))
            #expect(params["identity"] == .object(["sessionId": .string("s"), "turnId": .string("t")]))
            if params["cursor"] == .null {
                return page(#"{"kind":"response","parts":[{"type":"toolCall","call":{"callId":"c","name":"Read","#, next: "n+")
            }
            #expect(params["cursor"] == .string("n+"))
            return page(#""arguments":{"text":"你好"},"argumentsText":"{ \"text\": \"你好\" }\n"}}]}"#)
        })
        let payload = try await api.trajectoryPayload(identity: identity, ref: ref)
        guard case .response(let parts) = payload, case .toolCall(let call) = parts.first,
              case .value(let text) = call.argumentsText else {
            Issue.record("Expected the recorded tool call")
            return
        }
        #expect(text == "{ \"text\": \"你好\" }\n")
    }

    @Test func missingAndEmptySnapshots() async throws {
        let missing = GatewayAPI(transport: TrajectoryTransport { _, _ in throw ServiceError.network })
        let none = try await missing.trajectoryPayload(identity: identity, ref: nil)
        #expect(none == nil)
        let api = GatewayAPI(transport: TrajectoryTransport { _, _ in page(#"{"kind":"tools","definitions":[]}"#) })
        guard case .tools(let tools) = try await api.trajectoryPayload(identity: identity, ref: ref) else {
            Issue.record("Expected the empty tool snapshot")
            return
        }
        #expect(tools.isEmpty)
        await #expect(throws: ServiceError.network) { try await missing.trajectoryPayload(identity: identity, ref: ref) }
    }

    @Test func invalidPages() async {
        let valid = #"{"kind":"tools","definitions":[]}"#
        for response in [
            page(valid, next: "loop"), page("", next: "next"), page(valid, id: "another"),
            page(valid, encoding: "raw"), page("{"), page(String(repeating: " ", count: 262144) + valid)
        ] {
            let api = GatewayAPI(transport: TrajectoryTransport { _, _ in response })
            await #expect(throws: ServiceError.invalidResponse) {
                try await api.trajectoryPayload(identity: identity, ref: ref)
            }
        }
    }

    @Test func totalSizeBoundUsesBytes() async {
        let api = GatewayAPI(transport: TrajectoryTransport { _, params in
            let index = params["cursor"]?.string.flatMap(Int.init) ?? 0
            if index == 16 { return page(#"{"kind":"tools","definitions":[]}"#) }
            return page(String(repeating: " ", count: 262144), next: String(index + 1))
        })
        await #expect(throws: ServiceError.invalidResponse) {
            try await api.trajectoryPayload(identity: identity, ref: ref)
        }
    }

    @Test func cancellationStopsPaging() async {
        let api = GatewayAPI(transport: TrajectoryTransport { _, params in
            #expect(params["cursor"] == .null)
            withUnsafeCurrentTask { $0?.cancel() }
            return page("{", next: "next")
        })
        let task = Task { try await api.trajectoryPayload(identity: identity, ref: ref) }
        await #expect(throws: CancellationError.self) { try await task.value }
    }

    @Test func onlyAbsentCapabilitiesMeanUnsupported() async throws {
        for failure: any Error in [JSONRPCError.protocolError(code: -32601), ServiceError.server(code: "resourceNotFound")] {
            let api = GatewayAPI(transport: TrajectoryTransport { method, _ in
                #expect(method == "trajectory/capabilities")
                throw failure
            })
            let supported = try await api.supportsTrajectory()
            #expect(!supported)
        }
        let denied = GatewayAPI(transport: TrajectoryTransport { _, _ in throw ServiceError.forbidden })
        await #expect(throws: ServiceError.forbidden) { try await denied.supportsTrajectory() }
    }
}

private final class LegacyTrajectoryHost: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        let url = request.url!
        let status = url.path == "/v1/trajectory/capabilities" && request.httpMethod == "GET" ? 404 : 500
        let response = HTTPURLResponse(url: url, statusCode: status, httpVersion: nil, headerFields: nil)!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocolDidFinishLoading(self)
    }
}

extension TrajectoryTests {
    @Test func oldHTTPHostWithoutCapabilityRoute() async throws {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [LegacyTrajectoryHost.self]
        let http = HTTPClient(origin: URL(string: "https://legacy.test")!, configuration: config)
        let client = GatewayClient(http: http, token: "fixture", userID: "u", nodeID: "mac")
        let supported = try await client.api.supportsTrajectory()
        #expect(!supported)
    }
}
