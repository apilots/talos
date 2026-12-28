import TalosModels
import Foundation
import TalosSDK
import Testing

private final class AutomationProtocol: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    private func matches(_ expected: String) -> Bool {
        guard let stream = request.httpBody.map(InputStream.init(data:)) ?? request.httpBodyStream,
              let json = try? JSONSerialization.jsonObject(with: Data(expected.utf8)) as? NSDictionary
        else { return false }
        stream.open()
        defer { stream.close() }
        return (try? JSONSerialization.jsonObject(with: stream) as? NSDictionary) == json
    }

    override func startLoading() {
        guard let url = request.url, request.httpMethod == "POST", url.query == nil,
              request.value(forHTTPHeaderField: "x-talos-computer") == "mac",
              let payload = response(for: url) else {
            client?.urlProtocol(self, didFailWithError: URLError(.badURL))
            return
        }
        let conflict = url.host == "conflict.invalid"
        let body = conflict ? #"{"status":"error","error":{"code":"conflict","message":"hidden"}}"#
            : #"{"status":"success","data":\#(payload)}"#
        let response = HTTPURLResponse(url: url, statusCode: conflict ? 409 : 200, httpVersion: nil,
                                       headerFields: ["Content-Type": "application/json"])!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(body.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    private func response(for url: URL) -> String? {
        let session = url.host == "foreign.invalid" ? "other" : "s"
        let minutes = url.host == "zero.invalid" ? 0 : 30
        let first = #"""
        {"id":"l1","sessionId":"\#(session)","status":"active","prompt":"CI","createdAt":10,
         "schedule":{"type":"fixedInterval","minutes":\#(minutes)},"nextDueAt":2000}
        """#
        let second = #"""
        {"id":"l2","sessionId":"s","status":"active","prompt":"CI","createdAt":20,
         "schedule":{"type":"modelDecided"},"nextDueAt":null}
        """#
        let paused = #"{"id":"g","sessionId":"s","status":"paused","objective":"Docs"}"#
        switch url.path {
        case "/v1/automation/read" where matches(#"{"sessionId":"s"}"#):
            return #"{"sessionId":"s","goal":null,"loops":[\#(second),\#(first)]}"#
        case "/v1/automation/list":
            if matches(#"{"sessionId":null,"scope":"unfinished","cursor":null,"limit":50}"#) {
                return #"{"data":[{"type":"goal","goal":\#(paused)}],"nextCursor":"a+b"}"#
            }
            if matches(#"{"sessionId":null,"scope":"ended","cursor":"a+b","limit":50}"#) {
                let stopped = second.replacingOccurrences(of: "active", with: "stopped")
                return #"{"data":[{"type":"loop","loopTask":\#(stopped)}],"nextCursor":null}"#
            }
        case "/v1/automation/execute":
            for (operation, status) in [("pause", "paused"), ("resume", "active"), ("clear", "cleared")] {
                if matches(#"{"sessionId":"s","action":{"target":"goal","action":{"type":"\#(operation)","goalId":"g"}}}"#) {
                    let goal = paused.replacingOccurrences(of: "paused", with: status)
                    return #"{"effect":"applied","snapshot":{"sessionId":"s","goal":\#(goal),"loops":[]}}"#
                }
            }
            if matches(#"{"sessionId":"s","action":{"target":"loop","action":{"type":"stop","loopId":"l2"}}}"#) {
                return #"{"effect":"pendingSettlement","snapshot":{"sessionId":"s","goal":null,"loops":[\#(first)]}}"#
            }
        default: break
        }
        return nil
    }
}

struct AutomationClientTests {
    private func service(_ host: String = "automation.invalid") -> GatewayClient {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [AutomationProtocol.self]
        let http = HTTPClient(origin: URL(string: "https://" + host)!, configuration: configuration)
        return GatewayClient(http: http, token: "fixture", userID: "u", nodeID: "mac")
    }

    @Test func readsAndStopsOnlyTheSelectedLoop() async throws {
        let client = service()
        let snapshot = try await client.automation(sessionID: "s")
        let first = SessionLoop(id: "l1", sessionID: "s", prompt: "CI", schedule: .fixedInterval(minutes: 30),
                                status: .active, nextDueAt: Date(timeIntervalSince1970: 2000))
        let second = SessionLoop(id: "l2", sessionID: "s", prompt: "CI", schedule: .modelDecided, status: .active)
        #expect(snapshot.activeTasks == [.loop(first), .loop(second)])
        let result = try await client.executeAutomation(sessionID: "s", action: .stopLoop("l2"))
        #expect(result.pendingSettlement)
        #expect(result.activeTasks == [.loop(first)])
    }

    @Test func listScopesAndGoalControls() async throws {
        let client = service()
        let current = try await client.automations(scope: .unfinished, cursor: nil)
        #expect(current.nextCursor == "a+b")
        let paused = try await client.executeAutomation(sessionID: "s", action: .pauseGoal("g"))
        #expect(paused.goal?.status == .paused)
        #expect(current.tasks == paused.activeTasks)
        let resumed = try await client.executeAutomation(sessionID: "s", action: .resumeGoal("g"))
        #expect(resumed.goal?.status == .active)
        let cleared = try await client.executeAutomation(sessionID: "s", action: .clearGoal("g"))
        #expect(cleared.goal?.status == .cleared)
        #expect(cleared.activeTasks.isEmpty)
        let ended = try await client.automations(scope: .ended, cursor: "a+b")
        #expect(ended.tasks == [.loop(SessionLoop(id: "l2", sessionID: "s", prompt: "CI",
                                                 schedule: .modelDecided, status: .stopped))])
        #expect(ended.nextCursor == nil)
    }

    @Test func rejectsInvalidRequestsAndSnapshots() async {
        await #expect(throws: ServiceError.invalidRequest) {
            try await service().executeAutomation(sessionID: "s", action: .stopLoop(" "))
        }
        for host in ["foreign.invalid", "zero.invalid"] {
            await #expect(throws: ServiceError.invalidResponse) {
                try await service(host).automation(sessionID: "s")
            }
        }
        await #expect(throws: ServiceError.invalidResponse) {
            try await service("foreign.invalid").executeAutomation(sessionID: "s", action: .stopLoop("l2"))
        }
        await #expect(throws: ServiceError.server(code: "conflict")) {
            try await service("conflict.invalid").executeAutomation(sessionID: "s", action: .pauseGoal("g"))
        }
    }
}
