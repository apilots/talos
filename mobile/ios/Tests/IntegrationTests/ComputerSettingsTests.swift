import Foundation
import TalosModels
import TalosSDK
import Testing

private final class SettingsTransport: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        guard let url = request.url, let payload = response(url) else {
            client?.urlProtocol(self, didFailWithError: URLError(.badURL))
            return
        }
        let body = #"{"status":"success","data":\#(payload)}"#
        let result = HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil,
                                     headerFields: ["Content-Type": "application/json"])!
        client?.urlProtocol(self, didReceive: result, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(body.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    private func response(_ url: URL) -> String? {
        let target = request.value(forHTTPHeaderField: "x-talos-computer")
        if url.path == "/v1/computers/mac", target == nil {
            return #"""
            {"nodeId":"mac","ownerUserId":"owner","available":true,"createdAt":1,"updatedAt":1,
             "displayName":"Laptop","health":"healthy","mode":"remote","status":"enabled"}
            """#
        }
        guard target == "mac", url.query == "nodeId=mac" else { return nil }
        switch url.path {
        case "/v1/config/sessionMessageSendPolicy":
            return #"{"type":"sessionMessageSendPolicy","policy":"queue"}"#
        case "/v1/config" where request.httpMethod == "PUT":
            guard let stream = request.httpBody.map(InputStream.init(data:)) ?? request.httpBodyStream else { return nil }
            stream.open()
            defer { stream.close() }
            guard let body = try? JSONSerialization.jsonObject(with: stream) as? [String: String],
                  body == ["type": "sessionMessageSendPolicy", "value": "steer"] else { return nil }
            // The server acknowledges the write but the subsequent read still returns queue.
            return #"{"type":"sessionMessageSendPolicy","policy":"steer"}"#
        case "/v1/workspace/docs/identity":
            return #"{"doc":{"kind":"identity","exists":false,"path":"IDENTITY.md","content":"ignored"}}"#
        case "/v1/profile":
            let usage = #"{"input_tokens":9,"output_tokens":1,"total_tokens":10,"cache_read_input_tokens":4}"#
            return #"""
            {"asOfDate":"2026-07-16","dailyUsage":[
                {"date":"2026-07-15","usage":\#(usage),"usageAvailable":false},
                {"date":"2026-07-16","usage":\#(usage),"usageAvailable":true}],
             "usage":\#(usage),"usageAvailable":true,"usageSessionCount":1,
             "projectCount":0,"sessionCount":1,"messageCount":3,
             "modelUsage":[{"modelRef":{"id":"m","provider":"p"},"turnCount":1,"usage":\#(usage),"usageAvailable":false}]}
            """#
        default: return nil
        }
    }
}

struct ComputerSettingsTests {
    private func gateway(_ user: String) -> GatewayClient {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [SettingsTransport.self]
        let http = HTTPClient(origin: URL(string: "https://settings.invalid")!, configuration: configuration)
        return GatewayClient(http: http, token: "fixture", userID: user, nodeID: "mac")
    }

    @Test func followUpUsesTheGatewayPolicyWithoutGrantingSettingsAccess() async throws {
        let client = gateway("other")
        #expect(try await client.followUpRoute(provider: "kernel") == .queue)
        await #expect(throws: ServiceError.forbidden) {
            try await client.updateMessagePolicy(.steer, replacing: .queue)
        }
    }

    @Test func configurationRequiresOwnershipAndReadback() async throws {
        let owner = gateway("owner")
        #expect(try await owner.sessionMessageSendPolicy() == .queue)
        await #expect(throws: ServiceError.forbidden) { try await gateway("other").sessionMessageSendPolicy() }
        await #expect(throws: ServiceError.invalidResponse) {
            try await owner.updateMessagePolicy(.steer, replacing: .queue)
        }
    }

    @Test func usageAvailabilityAndIdentityAreScoped() async throws {
        let owner = gateway("owner")
        let usage = try await owner.profileUsage()
        #expect(usage.days[26].tokens == nil)
        #expect(usage.days[27].tokens == 10)
        #expect(usage.cacheReads == 4)
        #expect(usage.models.first?.tokens == nil)
        #expect(try await owner.workspaceIdentity().content == nil)
    }
}
