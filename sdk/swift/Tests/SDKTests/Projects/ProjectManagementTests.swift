import TalosModels
import Foundation
import TalosSDK
import Testing

private final class ProjectWriteProtocol: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    private func fields() -> [String: String]? {
        if let data = request.httpBody { return try? JSONDecoder().decode([String: String].self, from: data) }
        guard let stream = request.httpBodyStream else { return nil }
        stream.open()
        defer { stream.close() }
        return try? JSONSerialization.jsonObject(with: stream) as? [String: String]
    }

    override func startLoading() {
        guard let url = request.url, let parts = URLComponents(url: url, resolvingAgainstBaseURL: false),
              request.value(forHTTPHeaderField: "x-talos-computer") == "mac" else { return reject() }
        let payload: String
        switch (request.httpMethod, parts.percentEncodedPath) {
        case ("GET", "/v1/fs/directory"):
            guard parts.percentEncodedQuery == "nodeId=mac&path=/a%2Bb" else { return reject() }
            let readable = url.host != "restricted.invalid"
            payload = #"{"directory":{"path":"/Notes","readable":\#(readable),"writable":false}}"#
        case ("POST", "/v1/projects"), ("PATCH", "/v1/projects/p%2B1"):
            var expected = ["name": "新项目"]
            if request.httpMethod == "POST" {
                expected["nodeId"] = "mac"
                expected["directory"] = "/Notes"
            }
            guard fields() == expected, parts.query == nil else { return reject() }
            let node = url.host == "other.invalid" ? "other" : "mac"
            let id = url.host == "wrong.invalid" ? "wrong" : "p+1"
            payload = #"""
            {"project":{"project_id":"\#(id)","nodeId":"\#(node)","name":"新项目","directory":"/Notes","session_count":0}}
            """#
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

struct ProjectManagementTests {
    private func service(_ host: String = "project.invalid") -> GatewayClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [ProjectWriteProtocol.self]
        let http = HTTPClient(origin: URL(string: "https://" + host)!, configuration: config)
        return GatewayClient(http: http, token: "fixture", userID: "u", nodeID: "mac")
    }

    @Test func hostDirectoryAndWriteRoutes() async throws {
        let client = service()
        let path = try await client.validateProjectDirectory("/a+b")
        #expect(path == "/Notes")
        let project = try await client.createProject(name: "新项目", directory: path)
        #expect(project.id == "p+1")
        #expect(try await client.renameProject(projectID: project.id, name: "新项目") == project)
    }

    @Test func refusesRestrictedDirectoriesAndMismatchedAcknowledgements() async {
        await #expect(throws: ServiceError.forbidden) {
            try await service("restricted.invalid").validateProjectDirectory("/a+b")
        }
        await #expect(throws: ServiceError.forbidden) {
            try await service("other.invalid").createProject(name: "新项目", directory: "/Notes")
        }
        await #expect(throws: ServiceError.invalidResponse) {
            try await service("wrong.invalid").renameProject(projectID: "p+1", name: "新项目")
        }
    }
}
