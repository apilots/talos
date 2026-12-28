import Foundation
import TalosModels
@testable import TalosSDK
import Testing

private final class EventProtocol: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        guard let url = request.url, request.value(forHTTPHeaderField: "x-talos-computer") == "mac",
              request.value(forHTTPHeaderField: "Authorization") == "Bearer fixture" else { return reject() }
        var type = "application/json"
        var data = #"{"status":"success","data":{"ok":true}}"#
        let key = request.value(forHTTPHeaderField: "idempotency-key")
        switch (request.httpMethod, url.path) {
        case ("GET", "/v1/sessions/s/timeline/recovery"):
            guard url.query == "after_event_id=cursor%2B&limit=7" else { return reject() }
            data = #"""
            {"status":"success","data":{"activeTurn":null,"replay":{"events":[],"lastEventSeq":17,
            "cursorStatus":"current","highWaterMarkEventId":"h","nextCursor":null}}}
            """#
        case ("POST", "/v1/sessions/s/activity"):
            guard fields() == ["type": "accountStatus"] else { return reject() }
        case ("POST", "/v1/turns/start"):
            guard let key, key == "stable" || UUID(uuidString: key) != nil,
                  fields() == ["sessionId": "s", "nodeId": "mac", "clientRequestId": key] else { return reject() }
        case ("POST", "/v1/turns/retry"):
            guard key == "retry_new_old", fields() == ["sessionId": "s", "clientMessageId": "new",
                                                      "retryOfMessageId": "old"] else { return reject() }
        case ("GET", "/v1/sessions/s/events"):
            guard url.query == "after_event_id=cursor%2B&limit=7&turn_id=t&close_when_idle=false&close_on_terminal=true",
                  request.value(forHTTPHeaderField: "Accept") == "text/event-stream" else { return reject() }
            type = "text/event-stream"
            data = #"""
            event: session/activeTurnChanged
            data: {"sessionId":"s","state":{"activeTurn":null}}

            event: automation/changed
            data: {"sessionId":"s"}

            event: messageQueue/changed
            data: {"sessionId":"s","revision":12}

            event: timeline/turn/started
            data: {"eventId":"e","eventSeq":1,"persistedAt":0,"event":{"type":"agent","data":{
            data: "identity":{"sessionId":"s","turnId":"t"},"sequence":1,"occurredAt":0,"payload":{"type":"turnStarted","data":{}}}}}

            event: subscription/terminated
            data: {"reason":"completed","message":"done"}
            """# + "\n\n"
        default: return reject()
        }
        let response = HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: ["Content-Type": type])!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(data.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    private func fields() -> [String: String]? {
        if let data = request.httpBody { return try? JSONDecoder().decode([String: String].self, from: data) }
        guard let stream = request.httpBodyStream else { return nil }
        stream.open()
        defer { stream.close() }
        return try? JSONSerialization.jsonObject(with: stream) as? [String: String]
    }

    private func reject() { client?.urlProtocol(self, didFailWithError: URLError(.badURL)) }
}

struct TimelineTests {
    private func gateway() -> GatewayClient {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [EventProtocol.self]
        let http = HTTPClient(origin: URL(string: "https://events.invalid")!, configuration: configuration)
        return GatewayClient(http: http, token: "fixture", userID: "user", nodeID: "mac")
    }

    @Test func specialRequests() async throws {
        let service = gateway()
        let response = try await service.api.timelineRecover(.init(
            afterEventId: .value("cursor+"), replayLimit: .value(7), sessionId: "s"))
        #expect(response.replay.cursorStatus == .current)
        #expect(response.replay.lastEventSeq == 17)
        let client = service.http
        let session = GatewayValue.string("s")
        _ = try await client.eventOperation("session/activity", params: [
            "sessionId": session, "action": .object(["type": .string("accountStatus")])
        ])
        for key in [GatewayValue.null, .string("stable")] {
            _ = try await client.eventOperation("turn/start", params: ["sessionId": session, "clientRequestId": key])
        }
        _ = try await client.eventOperation("turn/retry", params: [
            "sessionId": session, "clientMessageId": .string("new"), "retryOfMessageId": .string("old")
        ])
        await #expect(throws: ServiceError.invalidRequest) {
            try await client.eventOperation("turn/start", params: ["sessionId": session, "nodeId": .string("other")])
        }
    }

    @Test func orderedSessionEvents() async throws {
        let sub = try gateway().subscribeTimeline(sessionID: "s", turnID: "t", sinceEventID: "cursor+",
                                                  replayLimit: 7, closeWhenIdle: false, closeOnTerminal: true)
        var events = sub.events.makeAsyncIterator()
        guard case .activeTurnChanged(nil, nil) = try await events.next(),
              case .automationChanged = try await events.next(),
              case .messageQueueChanged(12) = try await events.next(),
              case .timeline("timeline/turn/started", let record) = try await events.next() else {
            Issue.record("Expected invalidations followed by a timeline event")
            return
        }
        #expect(record.eventId == "e")
        #expect(try await events.next() == nil)
        #expect(try await !sub.unsubscribe())
    }

    @Test func mismatchedSessionAndTermination() throws {
        let (stream, output) = AsyncThrowingStream<TimelineNotification, Error>.makeStream()
        defer { output.finish() }
        let sink = TimelineSink(sessionID: "s", output: output)
        #expect(throws: ServiceError.invalidResponse) {
            try sink.receive("automation/changed", .object(["sessionId": .string("other")]))
        }
        #expect(throws: TimelineTermination(reason: "lagged", message: "retry", error: nil)) {
            try sink.receive("subscription/terminated", .object(["reason": .string("lagged"), "message": .string("retry")]))
        }
        withExtendedLifetime(stream) {}
    }
}

extension TimelineTests {
    @Test func rpcReplayBeforeAcknowledgementAndExplicitUnsubscribe() async throws {
        let (input, writer) = AsyncThrowingStream<Data, Error>.makeStream()
        defer { writer.finish() }
        let transport = JSONRPCTransport(input: input) { bytes in
            let frame = try JSONDecoder().decode(GatewayValue.self, from: bytes)
            let response: String
            switch frame["method"]?.string {
            case "event/subscribe":
                #expect(frame["params"]?["sinceEventId"] == .string("cursor"))
                response = #"""
                {"jsonrpc":"2.0","method":"automation/changed","params":{"subscriptionId":"other","sessionId":"s"}}
                {"jsonrpc":"2.0","method":"messageQueue/changed","params":{"subscriptionId":"one","sessionId":"s","revision":4}}
                {"jsonrpc":"2.0","id":1,"result":{"status":"success","data":{"subscriptionId":"one","sessionId":"s","highWaterMarkEventId":"h"}}}
                """#
            case "event/unsubscribe":
                #expect(frame["params"]?["subscriptionId"] == .string("one"))
                response = #"{"jsonrpc":"2.0","id":2,"result":{"status":"success","data":{"subscriptionId":"one","unsubscribed":true}}}"#
            default: throw ServiceError.invalidRequest
            }
            writer.yield(Data((response + "\n").utf8))
        }
        let sub = try await transport.subscribeTimeline(sessionID: "s", sinceEventID: "cursor")
        #expect(sub.subscriptionID == "one")
        #expect(sub.highWaterMarkEventID == "h")
        var events = sub.events.makeAsyncIterator()
        guard case .messageQueueChanged(4) = try await events.next() else {
            Issue.record("Expected only the matching subscription's replay")
            return
        }
        #expect(try await sub.unsubscribe())
        #expect(try await !sub.unsubscribe())
        #expect(try await events.next() == nil)
        await transport.close()
    }
}
