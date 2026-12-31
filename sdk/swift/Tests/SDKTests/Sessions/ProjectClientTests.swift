import TalosModels
import Foundation
@testable import TalosSDK
import Testing

private final class ProjectProtocol: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        guard let url = request.url, request.httpMethod == "GET",
              request.value(forHTTPHeaderField: "x-talos-computer") == "mac" else { return reject() }
        let payload: String
        switch (url.path, url.query) {
        case ("/v1/projects", "nodeId=mac"):
            let node = url.host == "other.invalid" ? "other" : "mac"
            payload = #"""
            {"projects":[{"project_id":"p+1","nodeId":"\#(node)","name":"Notes","directory":"/notes",
              "session_count":1,"status":{"state":"available","reason":null}}]}
            """#
        case ("/v1/sessions", "nodeId=mac&limit=20"),
             ("/v1/sessions", "nodeId=mac&projectId=p%2B1&limit=20&after=page"),
             ("/v1/sessions", "nodeId=mac&projectId=other&limit=20"):
            payload = #"""
            {"sessions":[{"id":"s","userId":"u","nodeId":"mac","projectId":"p+1","title":"Notes",
              "lastActivity":3000,"providerKind":"kernel","hasActiveTurn":true,"pinned":true}]}
            """#
        case ("/v1/sessions/s/active-turn", nil):
            payload = #"{"activeTurn":{"identity":{"sessionId":"s","turnId":"t"},"state":"waitingForInput"}}"#
        default: return reject()
        }
        let response = HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil,
                                       headerFields: ["Content-Type": "application/json"])!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(#"{"status":"success","data":\#(payload)}"#.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    private func reject() { client?.urlProtocol(self, didFailWithError: URLError(.badURL)) }
}

struct ProjectClientTests {
    private func service(_ host: String = "projects.invalid") -> GatewayClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [ProjectProtocol.self]
        let http = HTTPClient(origin: URL(string: "https://" + host)!, configuration: config)
        return GatewayClient(http: http, token: "fixture", userID: "u", nodeID: "mac")
    }

    @Test func projectRoutesAndOwnership() async throws {
        let client = service()
        let project = try #require(try await client.projects().first)
        #expect(project == SessionProject(id: "p+1", name: "Notes", directory: "/notes", sessionCount: 1))
        let recent = try await client.recent(cursor: nil)
        #expect(recent.sessions.first?.projectID == project.id)
        #expect(recent.sessions.first?.pinned == true)
        #expect(try await client.list(projectID: project.id, cursor: "page") == recent)
        #expect(try await client.waitingForInput(sessionID: "s"))
        await #expect(throws: ServiceError.forbidden) { try await service("other.invalid").projects() }
        await #expect(throws: ServiceError.forbidden) { try await client.list(projectID: "other", cursor: nil) }
    }

    @Test func onlyCreationBindsProject() throws {
        for provider in ["kernel", nil] {
            let request = TurnSubmission(sessionID: "s", requestID: "req", text: "Hi", providerKind: provider,
                                         projectID: "p")
            let data = try GatewayClient.startBody(request, nodeID: "mac")
            let body = try #require(JSONSerialization.jsonObject(with: data) as? [String: Any])
            #expect(body["projectId"] as? String == (provider == nil ? nil : "p"))
            #expect((body["currentDirectory"] is NSNull) == (provider != nil))
            let restored = try JSONDecoder().decode(TurnSubmission.self, from: JSONEncoder().encode(request))
            #expect(try GatewayClient.startBody(restored, nodeID: "mac") == data)
        }
    }
}
