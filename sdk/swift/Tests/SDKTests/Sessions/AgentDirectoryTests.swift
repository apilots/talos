import Foundation
import TalosModels
import TalosSDK
import Testing

private final class DirectoryProtocol: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        guard let url = request.url, url.path == "/v1/agents", request.httpMethod == "GET",
              let node = request.value(forHTTPHeaderField: "x-talos-computer"),
              request.value(forHTTPHeaderField: "Authorization") == "Bearer fixture",
              let query = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems,
              query.contains(URLQueryItem(name: "nodeId", value: node)) else {
            client?.urlProtocol(self, didFailWithError: URLError(.badURL))
            return
        }
        let second = query.contains(URLQueryItem(name: "cursor", value: "page2"))
        let owner = second && node == "mixed" ? "other" : node
        let id = second ? "two" : "one"
        let cursor = second && node != "cycle" ? "null" : "\"page2\""
        let metadata = node == "mismatch" ? #"""
        {"agentRef":{"nodeId":"mismatch","agentId":"other"},"avatar":{"type":"preset","shape":"orbit","color":"ink"},
        "metadataRevision":1,"createdAt":1,"updatedAt":1}
        """# : "null"
        let body = """
        {"status":"success","data":{"data":[{"agentRef":{"nodeId":"\(owner)","agentId":"\(id)"},
        "activity":{"lastActivityAt":1700000000},"metadata":\(metadata),"name":"Assistant","providerKind":"codex",
        "enabled":true,"available":false,"system":false,"definitionRevision":1}],"nextCursor":\(cursor)}}
        """
        let response = HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil,
                                       headerFields: ["Content-Type": "application/json"])!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(body.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }
}

struct AgentDirectoryTests {
    private func gateway(_ node: String) -> GatewayClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [DirectoryProtocol.self]
        let http = HTTPClient(origin: URL(string: "https://agents.invalid")!, configuration: config)
        return GatewayClient(http: http, token: "fixture", userID: "user", nodeID: node)
    }

    @Test func scopedDirectoryReadsEveryPageAndUsesUnixSeconds() async throws {
        let entries = try await gateway("work").agentDirectory()
        #expect(entries.map(\.id) == ["one", "two"])
        #expect(entries.first == AgentDirectoryEntry(
            id: "one", name: "Assistant", providerKind: "codex", enabled: true,
            available: false, system: false, lastActivity: Date(timeIntervalSince1970: 1700000000)
        ))
    }

    @Test(arguments: ["mixed", "mismatch"])
    func rejectsForeignComputerOrMetadata(_ node: String) async {
        await #expect(throws: ServiceError.forbidden) { try await gateway(node).agentDirectory() }
    }

    @Test func rejectsRepeatedCursor() async {
        await #expect(throws: ServiceError.invalidResponse) { try await gateway("cycle").agentDirectory() }
    }
}
