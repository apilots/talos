import Foundation
import TalosModels
import TalosSDK
import Testing

private final class AggregationProtocol: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        guard let url = request.url, request.value(forHTTPHeaderField: "Authorization") == "Bearer fixture" else {
            return reject()
        }
        let node = request.value(forHTTPHeaderField: "x-talos-computer")
        if url.path == "/v1/computers", node == nil {
            return send(#"""
            {"data":[{"nodeId":"b","displayName":"B","available":true},
            {"nodeId":"a","displayName":"A","available":true},
            {"nodeId":"off","displayName":"Off","available":false},
            {"nodeId":"lost","displayName":"Lost","available":true}]}
            """#)
        }
        guard let node, url.query?.contains("nodeId=" + node) == true else { return reject() }
        if node == "lost" { return send("{}", status: 503) }
        switch url.path {
        case "/v1/projects":
            let updated = node == "a" ? "1700000000" : "1700000000000"
            send("""
            {"projects":[{"nodeId":"\(node)","name":"Demo","directory":"/demo","project_id":"p",
            "session_count":0,"created_at":1,"updated_at":\(updated)}]}
            """)
        case "/v1/agents":
            if url.query?.contains("query=bad") == true { return send("{}", status: 400) }
            guard url.query?.contains("query=search") == true else { return reject() }
            let second = url.query?.contains("cursor=next") == true
            let id = second ? "new" : "old"
            send("""
            {"data":[{"agentRef":{"nodeId":"\(node)","agentId":"\(id)"},"activity":{"lastActivityAt":\(second ? 5 : 1)},
            "available":true,"definitionRevision":1,"enabled":true,"name":"Agent","providerKind":"kernel","system":false}],
            "nextCursor":"next"}
            """)
        case "/v1/sessions":
            guard let query = url.query, query.contains("pinned=true"), query.contains("withoutProject=true"),
                  query.contains("limit=3"), !query.contains("offset") else { return reject() }
            let second = query.contains("after=page")
            send("""
            {"sessions":[{"createdAt":1,"hasActiveTurn":false,"id":"\(second ? "past" : "now")",
            "lastActivity":\(second ? 1 : 2),"messageCount":1,"modelSelection":{"modelRef":{"id":"m","provider":"test"}},
            "nodeId":"\(node)","providerKind":"kernel","sessionKind":"standard","sourceProvider":"http",
            "sourceType":"http","title":"Test","userId":"user"}],"nextCursor":\(second ? "null" : "\"page\"")}
            """)
        default: reject()
        }
    }

    private func reject() { client?.urlProtocol(self, didFailWithError: URLError(.badURL)) }

    private func send(_ data: String, status: Int = 200) {
        let response = HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil,
                                       headerFields: ["Content-Type": "application/json"])!
        let body = status == 200 ? "{\"status\":\"success\",\"data\":\(data)}"
            : #"{"status":"error","error":{"code":"invalidName"}}"#
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(body.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }
}

struct AllComputersTests {
    let credential = Credential(account: Account(id: "user", username: "test"), token: "fixture")
    let online = [Computer(id: "a", name: "A", available: true)]
    let client: ConnectionClient

    init() {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [AggregationProtocol.self]
        client = ConnectionClient(http: HTTPClient(origin: URL(string: "https://aggregation.invalid")!, configuration: config), automaticDevice: false)
    }

    @Test func projectsPageAcrossMixedEpochUnitsAndPartialFailure() async throws {
        let first = try await client.listAllComputersProjects(credential, limit: 1)
        #expect(first.items.map(\.computer.id) == ["a"])
        #expect(first.unavailableComputers.map(\.computer.id) == ["off", "lost"])
        #expect(first.unavailableComputers.map(\.reason) == [.offline, .unreachable])
        #expect(first.unavailableComputers.last?.error == .unavailable)
        let cursor = try #require(first.nextCursor)
        #expect(cursor == "eyJ0aW1lc3RhbXAiOjE3MDAwMDAwMDAwMDAsImNvbXB1dGVySWQiOiJhIiwicmVzb3VyY2VJZCI6InAifQ")
        let second = try await client.listAllComputersProjects(credential, cursor: cursor)
        #expect(second.items.map(\.computer.id) == ["b"])
        #expect(second.nextCursor == nil)
        await #expect(throws: ServiceError.invalidRequest) {
            try await client.listAllComputersProjects(credential, cursor: "bad!")
        }
    }

    @Test func qualifiedAgentNamesSplitAtLastSeparator() {
        let name = QualifiedAgentName(parsing: " alice@team @ Work ")
        #expect(name.agentName == "alice@team")
        #expect(name.computerName == "Work")
        #expect(name.description == "alice@team@Work")
        #expect(QualifiedAgentName(parsing: " alice@ ").description == "alice")
    }

    @Test func agentActivityOrderAndCursorCycle() async throws {
        let page = try await client.listAllComputersAgents(credential, query: "search", limit: 1, computers: online)
        #expect(page.items.map(\.item.agentRef.agentId) == ["new"])
        #expect(page.nextCursor != nil)
        await #expect(throws: ServiceError.server(code: "invalidName")) {
            try await client.listAllComputersAgents(credential, query: "bad", computers: online)
        }
    }

    @Test func sessionsUseGlobalOffsetAndComputerCursor() async throws {
        let page = try await client.listAllComputersSessions(credential, pinned: true, withoutProject: true,
                                                            limit: 1, offset: 1, computers: online)
        #expect(page.items.map(\.item.id) == ["past"])
        #expect(page.nextCursor == nil)
    }
}
