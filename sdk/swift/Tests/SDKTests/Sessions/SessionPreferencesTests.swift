import Foundation
import TalosModels
@testable import TalosSDK
import Testing

private final class PreferencesProtocol: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        guard let url = request.url, request.value(forHTTPHeaderField: "x-talos-computer") == (url.path == "/v1/user" ? nil : "mac"),
              request.value(forHTTPHeaderField: "Authorization") == "Bearer fixture" else { return reject() }
        if ["provider.invalid", "expired.invalid"].contains(url.host),
           url.path == "/v1/models" || (url.path == "/v1/user" && url.host == "expired.invalid") {
            let response = HTTPURLResponse(url: url, statusCode: 401, httpVersion: nil, headerFields: nil)!
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            let body = #"{"status":"error","error":{"code":"unauthenticated","message":"Authentication required","localization":null}}"#
            client?.urlProtocol(self, didLoad: Data(body.utf8))
            client?.urlProtocolDidFinishLoading(self)
            return
        }
        let data: String
        switch (request.httpMethod, url.path) {
        case ("GET", "/v1/user") where url.host == "provider.invalid":
            data = #"{"user":{"user_id":"user","username":"example","disabled":false}}"#
        case ("GET", "/v1/sessions/s"), ("PATCH", "/v1/sessions/s"):
            let saved = request.httpMethod == "PATCH"
            let node = (saved && url.host == "foreign.invalid") ? "other" : "mac"
            let mode = saved ? #""approveForMe""# : "null"
            data = """
            {"session":{"id":"s","userId":"user","nodeId":"\(node)","title":"Project","createdAt":1,
            "lastActivity":2,"messageCount":0,"providerKind":"codex","sessionKind":"standard",
            "sourceProvider":"sdk","sourceType":"http","effectiveMode":\(mode),"configuredDefaultMode":"askForApproval",
            "modelSelection":{"modelRef":{"provider":"engine","id":""},"agentOptions":{},"reasoningEffort":null}}}
            """
        case ("GET", "/v1/models") where url.query == "nodeId=mac&providerKind=codex" + (url.host == "refresh.invalid" ? "&refresh=true" : ""):
            data = #"""
            {"models":[{"id":"m","provider":"engine","name":"Model",
              "selection_capabilities":{"reasoning":"effort","reasoning_efforts":["medium","high"],
              "default_reasoning_effort":"medium","fast":false,"default_fast":false},"reasoning_reset":"required"},
              {"id":"fixed","provider":"engine"}],
              "defaultModelSelection":{"modelRef":{"provider":"engine","id":""},"agentOptions":{}},
              "defaultPermissionMode":"fullAccess","permissionModes":["askForApproval","approveForMe","fullAccess"]}
            """#
        case ("GET", "/v1/sessions/s/active-turn"):
            data = #"{"activeTurn":null,"lastCompletedEventSeq":0}"#
        default: return reject()
        }
        let response = HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil,
                                       headerFields: ["Content-Type": "application/json"])!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(#"{"status":"success","data":\#(data)}"#.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    private func reject() { client?.urlProtocol(self, didFailWithError: URLError(.badURL)) }
}

struct SessionPreferencesTests {
    private func client(host: String = "settings.invalid", user: String = "user") -> GatewayClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [PreferencesProtocol.self]
        let http = HTTPClient(origin: URL(string: "https://" + host)!, configuration: config)
        return GatewayClient(http: http, token: "fixture", userID: user, nodeID: "mac")
    }

    @Test func manualRefreshTargetsOnlyTheSelectedCatalog() async throws {
        let service = client(host: "refresh.invalid")
        _ = try await service.sessionCatalog(provider: "codex", refresh: true)
        _ = try await service.sessionPreferences(sessionID: "s", provider: "codex", refresh: true)
    }

    @Test func externalCatalogRequiresProviderLoginOnlyForTheCurrentVerifiedAccount() async {
        let active = client(host: "provider.invalid")
        let required = ServiceError.server(code: "providerAuthenticationRequired")
        await #expect(throws: required) { try await active.sessionCatalog(provider: "antigravity") }
        await #expect(throws: required) { try await active.models(provider: "codex") }
        await #expect(throws: ServiceError.unauthorized) { try await active.sessionCatalog(provider: "kernel") }
        await #expect(throws: ServiceError.unauthorized) {
            try await self.client(host: "expired.invalid").sessionCatalog(provider: "antigravity")
        }
        await #expect(throws: ServiceError.unauthorized) {
            try await self.client(host: "provider.invalid", user: "other").sessionCatalog(provider: "antigravity")
        }
    }

    @Test func initialTurnCanOverridePermissionsButContinuationCannot() throws {
        let new = TurnSubmission(sessionID: "s", requestID: "req", text: "Hello", providerKind: "kernel",
                                 permissionMode: .askForApproval)
        let data = try GatewayClient.startBody(new, nodeID: "mac")
        let body = try #require(JSONSerialization.jsonObject(with: data) as? [String: Any])
        #expect(body["userPermissionMode"] as? String == "askForApproval")
        let next = TurnSubmission(sessionID: "s", requestID: "next", text: "Continue", permissionMode: .fullAccess)
        #expect(throws: ServiceError.invalidRequest) { try GatewayClient.startBody(next, nodeID: "mac") }
    }

    @Test func patchUsesWebNullSemanticsAndAdvertisedOptions() async throws {
        let prefs = try await client().sessionPreferences(sessionID: "s", provider: "codex")
        #expect(prefs.effectiveMode == .fullAccess)
        #expect(prefs.overrideMode == nil)
        #expect(prefs.selected.modelID.isEmpty)
        #expect(prefs.selected.providerManaged)
        let choice = try #require(prefs.models.first)
        #expect(choice.model.efforts == ["medium", "high"])
        let fixed = try #require(prefs.models.last)
        #expect(fixed.model.efforts.isEmpty)
        func json(_ change: SessionPreferenceChange, confirmed: Bool = false) throws -> String {
            let request = try GatewayClient.preferencePatch(change, expected: prefs, confirmedAccess: confirmed)
            let encoder = JSONEncoder()
            encoder.outputFormatting = .sortedKeys
            return String(decoding: try encoder.encode(request), as: UTF8.self)
        }
        #expect(try json(.model(id: choice.id, effort: "high")) ==
            #"{"conf":{"modelSelection":{"agentOptions":{},"modelRef":{"id":"m","provider":"engine"},"reasoningEffort":"high"},"userPermissionMode":null},"currentDirectory":null,"sessionId":"s"}"#)
        #expect(try json(.permission(.askForApproval)) ==
            #"{"conf":{"modelSelection":null,"userPermissionMode":"askForApproval"},"currentDirectory":null,"sessionId":"s"}"#)
        #expect(try json(.permission(nil), confirmed: true) ==
            #"{"conf":null,"currentDirectory":null,"resetPermissionMode":true,"sessionId":"s"}"#)
        for change in [SessionPreferenceChange.model(id: choice.id, effort: nil), .model(id: fixed.id, effort: "high"),
                       .model(id: "foreign", effort: nil), .permission(nil), .permission(.fullAccess)] {
            #expect(throws: ServiceError.invalidRequest) { try json(change) }
        }
    }

    @Test func patchReturnsAuthoritativeSessionAndChecksOwnership() async throws {
        let gateway = client()
        let prefs = try await gateway.sessionPreferences(sessionID: "s", provider: "codex")
        let result = try await gateway.updateSessionPreferences(.permission(.approveForMe), expected: prefs,
                                                                confirmedAccess: true)
        #expect(result.effectiveMode == .approveForMe)
        await #expect(throws: ServiceError.forbidden) {
            try await self.client(user: "other").sessionPreferences(sessionID: "s", provider: "codex")
        }
        await #expect(throws: ServiceError.forbidden) {
            try await gateway.sessionPreferences(sessionID: "s", provider: "kernel")
        }
        await #expect(throws: ServiceError.forbidden) {
            try await self.client(host: "foreign.invalid").updateSessionPreferences(
                .permission(.approveForMe), expected: prefs, confirmedAccess: true)
        }
    }
}
