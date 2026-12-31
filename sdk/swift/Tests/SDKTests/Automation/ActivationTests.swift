import Foundation
import TalosModels
@testable import TalosSDK
import Testing

private final class ModeProtocol: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        guard let url = request.url, request.value(forHTTPHeaderField: "x-talos-computer") == "demo-mac",
              request.value(forHTTPHeaderField: "Authorization") == "Bearer fixture" else { return reject() }
        let payload: String
        switch (request.httpMethod, url.path) {
        case ("POST", "/v1/automation/resolve-command") where url.host == "stop.invalid":
            payload = #"{"command":{"type":"stopLoop","loopId":"daily"}}"#
        case ("POST", "/v1/automation/resolve-command") where url.host == "clear.invalid":
            payload = #"{"command":{"type":"clearGoal"}}"#
        case ("POST", "/v1/automation/resolve-command"):
            payload = url.host == "read.invalid" ? #"{"command":{"type":"read","mode":"goal"}}"#
                : #"{"command":{"type":"activate","mode":"loop","prompt":"5m Check CI"}}"#
        case ("GET", "/v1/skills") where url.query == "nodeId=demo-mac&include_disabled=false":
            let enabled = url.host != "disabled.invalid"
            payload = #"""
            {"data":[
              {"name":"loop","path":"/project/fake","scope":"project","enabled":true,"read_only":true},
              {"name":"loop","path":"/writable","scope":"system","enabled":true,"read_only":false},
              {"name":"loop","path":"/system/loop/SKILL.md","scope":"system","enabled":\#(enabled),"read_only":true}
            ]}
            """#
        case ("GET", "/v1/sessions/s"):
            payload = #"""
            {"session":{"id":"s","nodeId":"demo-mac","userId":"user","providerKind":"kernel","projectId":"p",
              "title":"Work","lastActivity":123,"createdAt":100,"messageCount":1,"sessionKind":"standard",
              "sourceType":"http","sourceProvider":"sdk","modelSelection":{"modelRef":{"provider":"test","id":"demo"}}}}
            """#
        case ("GET", "/v1/sessions/s/active-turn"):
            let sessionID = url.host == "wrong.invalid" ? "other" : "s"
            payload = url.host == "demo.invalid" ? #"{"activeTurn":null,"lastCompletedEventSeq":8}"# : #"""
            {"activeTurn":{"identity":{"sessionId":"\#(sessionID)","turnId":"t"},"state":"running","messages":[],
              "lastEventId":"event-1","lastEventSeq":1},"lastCompletedEventSeq":0}
            """#
        default: return reject()
        }
        client?.urlProtocol(self, didReceive: HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil,
                            headerFields: ["Content-Type": "application/json"])!, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(#"{"status":"success","data":\#(payload)}"#.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    private func reject() { client?.urlProtocol(self, didFailWithError: URLError(.badURL)) }
}

struct ActivationTests {
    private func gateway(host: String = "demo.invalid", user: String = "user") -> GatewayClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [ModeProtocol.self]
        let http = HTTPClient(origin: URL(string: "https://" + host)!, configuration: config)
        return GatewayClient(http: http, token: "fixture", userID: user, nodeID: "demo-mac")
    }

    @Test func serverSelectsTheManagementAction() async throws {
        let client = gateway(host: "stop.invalid")
        #expect(try await client.resolveSubmission(text: "/loop stop daily", mode: nil) == .stopLoop("daily"))
        #expect(try await gateway(host: "clear.invalid").resolveSubmission(text: "/goal clear", mode: nil) == .clearGoal)
        await #expect(throws: ActivationError.conflictingMode) {
            try await client.resolveSubmission(text: "/loop stop daily", mode: .goal)
        }
        await #expect(throws: ActivationError.managementCommand) {
            try await client.prepareAutomation(text: "/loop stop daily", mode: nil)
        }
    }

    @Test func activationMatchesSharedGatewayCase() async throws {
        let client = gateway()
        let slash = try await client.prepareAutomation(text: "/loop 5m Check CI", mode: nil)
        let menu = try await client.prepareAutomation(text: "5m Check CI", mode: .loop)
        #expect(slash == menu)
        let request = TurnSubmission(sessionID: "demo-session", requestID: "demo-request",
                                     text: "/loop 5m Check CI", activation: slash)
        #expect(throws: ServiceError.invalidRequest) {
            try GatewayClient.startBody(request, nodeID: "another-computer")
        }
        let actual = try GatewayClient.startBody(request, nodeID: "demo-mac")
        let contract = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../../../contracts/cases.json").standardizedFileURL
        let cases = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: contract)) as? [[String: Any]])
        let fixture = try #require(cases.first { $0["case"] as? String == "explicit-loop-turn" }?["value"] as? NSDictionary)
        #expect(try JSONSerialization.jsonObject(with: actual) as? NSDictionary == fixture)
        let restored = try JSONDecoder().decode(TurnSubmission.self, from: JSONEncoder().encode(request))
        #expect(try GatewayClient.startBody(restored, nodeID: "demo-mac") == actual)
    }

    @Test func neverInfersAModeOrDowngradesACommandToText() async throws {
        #expect(try await gateway().prepareAutomation(text: "Explain /goal", mode: nil) == nil)
        await #expect(throws: ActivationError.missingSystemSkill) {
            try await gateway(host: "disabled.invalid").prepareAutomation(text: "Check CI", mode: .loop)
        }
        await #expect(throws: ActivationError.conflictingMode) {
            try await gateway().prepareAutomation(text: "/loop 5m Check CI", mode: .goal)
        }
        await #expect(throws: ActivationError.managementCommand) {
            try await gateway(host: "read.invalid").prepareAutomation(text: "/goal", mode: nil)
        }
    }

    @Test func sourceRequiresMatchingOwner() async throws {
        let session = try await gateway().session(id: "s")
        #expect(session.projectID == "p")
        #expect(!session.hasActiveTurn)
        #expect(try await gateway(host: "active.invalid").session(id: "s").hasActiveTurn)
        await #expect(throws: ServiceError.invalidResponse) {
            try await gateway(host: "wrong.invalid").session(id: "s")
        }
        await #expect(throws: ServiceError.forbidden) { try await gateway(user: "other").session(id: "s") }
    }

    @Test func onlyExplicitSkillBlocksLabelUserInput() throws {
        let bytes = Data(#"""
        {"messageId":"m","turnId":"t","role":"user","blocks":[
          {"blockId":"a","content":{"type":"userContent","data":{"type":"skillSelection","name":"goal","path":"/system/goal/SKILL.md"}}},
          {"blockId":"b","content":{"type":"userContent","data":{"type":"text","text":"Check CI"}}}
        ]}
        """#.utf8)
        let message = try JSONDecoder().decode(WireMessage.self, from: bytes).visible(turn: "t")
        #expect(message?.mode == .goal)
        #expect(message?.text == "Check CI")
    }
}
