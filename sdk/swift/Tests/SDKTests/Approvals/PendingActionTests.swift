import TalosModels
import Foundation
@testable import TalosSDK
import Testing

private let sandbox = #"""
{"type":"sandboxApproval","params":{
  "reason":"riskyCommand","toolName":"shell","availableDecisions":["deny","allowOnce"],
  "presentation":{"type":"command","cwd":"/tmp","command":"run","riskSummary":"Writes files"}
}}
"""#

private func envelope(_ params: String) -> String {
    #"""
    {"type":"userAction","action":{"actionId":"a","callId":"c","itemId":"i","state":"pending","params":\#(params)}}
    """#
}

private final class ApprovalProtocol: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        guard let url = request.url, request.value(forHTTPHeaderField: "x-talos-computer") == "mac",
              request.value(forHTTPHeaderField: "Authorization") == "Bearer fixture" else { return fail() }
        let payload: String
        switch (request.httpMethod, url.path) {
        case ("GET", "/v1/sessions/s/active-turn"):
            let active = #"""
            {"lastCompletedEventSeq":1,"activeTurn":{
              "identity":{"sessionId":"s","turnId":"t"},"state":"waitingForInput","messages":[],
              "lastEventId":"e","lastEventSeq":2,"cancellationRequested":false,"pendingInput":\#(envelope(sandbox))
            }}
            """#
            switch url.host {
            case "changed.test": payload = active.replacingOccurrences(of: "run", with: "changed")
            case "finished.test": payload = active.replacingOccurrences(of: #""pending""#, with: #""resolved""#)
            case "cancel.test": payload = active.replacingOccurrences(of: "false", with: "true")
            case "moved.test": payload = active.replacingOccurrences(of: #""t""#, with: #""other""#)
            default: payload = active
            }
        case ("POST", "/v1/turns/input"):
            guard url.host == "approve.test" || url.host == "mismatch.test" else { return fail() }
            let message = url.host == "approve.test" ? "msg_action_a" : "msg_action_b"
            payload = #"{"identity":{"sessionId":"s","turnId":"t"},"messageId":"\#(message)","requestId":"r"}"#
        default: return fail()
        }
        let reply = HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil,
                                    headerFields: ["Content-Type": "application/json"])!
        client?.urlProtocol(self, didReceive: reply, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(#"{"status":"success","data":\#(payload)}"#.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    private func fail() { client?.urlProtocol(self, didFailWithError: URLError(.badURL)) }
}

struct PendingActionTests {
    private func service(_ host: String) -> GatewayClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [ApprovalProtocol.self]
        let http = HTTPClient(origin: URL(string: "https://" + host)!, configuration: config)
        return GatewayClient(http: http, token: "fixture", userID: "u", nodeID: "mac")
    }

    private func decode(_ params: String) throws -> PendingAction? {
        try JSONDecoder().decode(WirePendingAction.self, from: Data(envelope(params).utf8))
            .domain(sessionID: "s", turnID: "t")
    }

    private func verify(_ action: PendingAction, _ response: ActionResponse, _ expected: String) throws {
        let data = try GatewayClient.responseBody(action, response: response)
        let body = try #require(JSONSerialization.jsonObject(with: data) as? NSDictionary)
        let json = #"""
        {"identity":{"sessionId":"s","turnId":"t"},"clientRequestId":null,
         "input":{"type":"userActionResponse","actionId":"a","response":\#(expected)}}
        """#
        let canonical = try #require(JSONSerialization.jsonObject(with: Data(json.utf8)) as? NSDictionary)
        #expect(body == canonical)
    }

    @Test func commandAndReceipt() async throws {
        let action = try #require(try decode(sandbox))
        #expect(action.request == .sandbox(tool: "shell", reason: .riskyCommand,
                                           scope: .command(command: "run", directory: "/tmp", risk: "Writes files"),
                                           decisions: [.deny, .allowOnce]))
        try verify(action, .decision(.allowOnce), #"{"type":"sandboxApproval","response":"allowOnce"}"#)
        #expect(throws: ServiceError.invalidRequest) {
            try GatewayClient.responseBody(action, response: .decision(.cancel))
        }
        try await service("approve.test").resolve(action, response: .decision(.allowOnce))
        await #expect(throws: ServiceError.invalidResponse) {
            try await service("mismatch.test").resolve(action, response: .decision(.deny))
        }
    }

    @Test(arguments: ["changed.test", "finished.test", "cancel.test", "moved.test"])
    func staleBeforePost(host: String) async throws {
        let action = try #require(try decode(sandbox))
        await #expect(throws: ServiceError.invalidRequest) {
            try await service(host).resolve(action, response: .decision(.allowOnce))
        }
    }

    @Test func externalPermission() throws {
        let action = try #require(try decode(#"""
        {"type":"externalPermission","params":{"title":"Run","description":"Build",
          "subject":{"type":"command","command":"make","cwd":"/src","toolCallId":"c","terminalId":"tty"},
          "options":[{"id":"opt","label":"Once","kind":"allowOnce"}]}}
        """#))
        try verify(action, .option("opt"), #"{"type":"externalPermission","response":{"type":"selectedOption","optionId":"opt"}}"#)
        try verify(action, .cancelPermission, #"{"type":"externalPermission","response":{"type":"cancelled"}}"#)
        #expect(!action.allows(.answer("yes")))
        #expect(!action.allows(.option("Once")))
    }

    @Test func questionAnswers() throws {
        let action = try #require(try decode(#"""
        {"type":"question","params":{"header":"Title","question":"Continue?",
          "options":[{"id":"yes","label":"Continue","description":"Resume"}]}}
        """#))
        try verify(action, .option("yes"), #"{"type":"question","response":{"type":"selectedOption","optionId":"yes"}}"#)
        try verify(action, .answer("A"), #"{"type":"question","response":{"type":"freeForm","text":"A"}}"#)
        #expect(!action.allows(.option("Continue")))
        #expect(!action.allows(.answer(" ")))
        #expect(!action.allows(.answer(String(repeating: "字", count: 1366))))
        #expect(action.allows(.answer(String(repeating: "a", count: 4096))))
    }

    @Test func sandboxTargets() throws {
        let scopes: [(String, PendingAction.Scope)] = [
            (#"{"type":"network","scope":"example.test"}"#, .network("example.test")),
            (#"{"type":"fileSystem","operation":"write","paths":["/a","/b"]}"#, .files(paths: ["/a", "/b"], write: true)),
            (#"{"type":"sessionSend","sessionId":"target","input":{"type":"text","text":"hello"}}"#,
             .send(target: "target", text: "hello")),
            (#"""
             {"type":"sessionSend","sessionId":"target","input":{
               "type":"forward","turn":{"sessionId":"s","turnId":"t"},"messageId":"m"}}
             """#, .forward(target: "target", session: "s", turn: "t", message: "m"))
        ]
        for (presentation, scope) in scopes {
            let params = #"""
            {"type":"sandboxApproval","params":{"reason":"sandboxBypass","toolName":"tool",
             "availableDecisions":["deny"],"presentation":\#(presentation)}}
            """#
            let action = try #require(try decode(params))
            #expect(action.request == .sandbox(tool: "tool", reason: .sandboxBypass, scope: scope, decisions: [.deny]))
            try verify(action, .decision(.deny), #"{"type":"sandboxApproval","response":"deny"}"#)
            #expect(!action.allows(.decision(.allowOnce)))
        }
    }

    @Test func unsupportedVariantsStayReadOnly() throws {
        #expect(try decode(#"{"type":"form","params":{}}"#) == nil)
        #expect(try decode(sandbox.replacingOccurrences(of: "command", with: "future")) == nil)
        #expect(try decode(sandbox.replacingOccurrences(of: "deny", with: "always")) == nil)
    }
}
