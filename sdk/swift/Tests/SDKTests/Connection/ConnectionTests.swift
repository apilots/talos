import CryptoKit
import TalosModels
import Foundation
@testable import TalosSDK
import Testing

extension BrowserLoginProfile {
    static let testIOS = BrowserLoginProfile(clientName: "Talos iOS", host: "cloud.talos.love", clientKind: .mobile)
}

/// Keep responses local to this test session. Any unrecognized route fails closed.
private final class ConnectionURLProtocol: URLProtocol, @unchecked Sendable {
    static let user = #"{"user_id":"owner","username":"Mina","disabled":false}"#

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    private func respond(_ body: String, status: Int = 200, type: String = "application/json") {
        let response = HTTPURLResponse(
            url: request.url!, statusCode: status, httpVersion: "HTTP/1.1",
            headerFields: ["Content-Type": type]
        )!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(body.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    private func success(_ payload: String) {
        respond(#"{"status":"success","data":\#(payload)}"#)
    }

    private func fields() -> [String: String] {
        if let body = request.httpBody {
            return (try? JSONDecoder().decode([String: String].self, from: body)) ?? [:]
        }
        guard let stream = request.httpBodyStream else { return [:] }
        stream.open()
        defer { stream.close() }
        return (try? JSONSerialization.jsonObject(with: stream) as? [String: String]) ?? [:]
    }

    override func startLoading() {
        guard let url = request.url else { return }
        let authorized = request.value(forHTTPHeaderField: "Authorization") == "Bearer example"
        let target = request.value(forHTTPHeaderField: "x-talos-computer")
        let route = URLComponents(url: url, resolvingAgainstBaseURL: false)!
        let query = route.percentEncodedQuery
        let verb = request.httpMethod ?? ""
        let host = url.host
        switch (verb, route.percentEncodedPath) {
        case ("GET", "/health") where !authorized:
            respond(#"{"status":"healthy","auth_enabled":true,"service":"talos-connections","cloud_auth_url":"https://cloud.talos.love"}"#)
        case ("GET", "/v1/capabilities") where !authorized:
            switch host {
            case "missing.test":
                success(#"{"relay":false}"#)
            case "gateway.test", "native-v1.test":
                success(#"{"relay":true,"computerRoutes":{"versions":[1]}}"#)
            case "cloudflare-v1.test":
                success(#"{"relay":false,"computerRoutes":{"versions":[1],"lanDirectVersions":[1]}}"#)
            default:
                success(#"{"relay":true}"#)
            }
        case ("POST", "/v1/auth/login/start") where !authorized:
            guard target == nil, request.value(forHTTPHeaderField: "Authorization") == nil,
                  fields() == ["client_kind": "mobile", "client_name": "Talos iOS"] else {
                return respond("Unexpected login request", status: 400)
            }
            let loginHost = host == "rogue.test" ? "cloud.talos.love.other.test" : "cloud.talos.love"
            success(#"{"login_id":"a+b","login_url":"https://\#(loginHost)/login","interval_ms":1500,"user_code":"123","expires_at_ms":1900000000000}"#)
        case ("GET", "/v1/auth/login/status") where !authorized:
            switch query {
            case "login_id=pending": success(#"{"status":"pending","interval_ms":2100}"#)
            case "login_id=expired": success(#"{"status":"expired"}"#)
            case "login_id=denied": success(#"{"status":"denied"}"#)
            case "login_id=invalid":
                success(#"{"status":"authenticated","access_token":"example","token_type":"other","user":\#(Self.user)}"#)
            case "login_id=a%2Bb":
                success(#"{"status":"authenticated","access_token":"example","token_type":"Bearer","user":\#(Self.user)}"#)
            default: respond("Unexpected login ID", status: 400)
            }
        case ("POST", "/v1/auth/login/cancel") where !authorized && fields()["login_id"] == "a+b":
            success(#"{"success":true}"#)
        case ("GET", "/v1/user") where authorized && target == nil:
            let user = host == "changed.test" ? Self.user.replacingOccurrences(of: "owner", with: "other") : Self.user
            success(#"{"user":\#(user)}"#)
        case ("GET", "/v1/computers") where authorized && target == nil:
            if host == "wrong-owner.test" {
                return success(#"{"data":[{"nodeId":"c1","displayName":"Mac","ownerUserId":"other","available":true}]}"#)
            }
            if query == "cursor=next%2B" && host != "cycle.test" {
                success(#"{"data":[{"nodeId":"c2","displayName":"Studio","available":false}],"nextCursor":null,"total":2}"#)
            } else {
                success(#"{"data":[{"nodeId":"c1","displayName":"Mac","available":true}],"nextCursor":"next+","total":2}"#)
            }
        case ("POST", "/v1/auth/logout") where authorized && target == nil:
            success(#"{"success":true}"#)
        case ("GET", "/v1/sessions/a%2Fb/events") where authorized && target == "c1":
            respond("event: change\r\ndata: ready\r\n\r\n", type: "text/event-stream")
        case ("GET", "/v1/sessions/root%2F1/subagents") where authorized && target == "c1":
            guard route.queryItems?.contains(URLQueryItem(name: "sides", value: "true")) == true
            else { return respond("Expected sides filter", status: 400) }
            success(#"""
            {"data":[{"subagent":{"sessionId":"side-1","path":"root/side","parent":{"sessionId":"root/1","turnId":"main"}},
             "status":"completed","statusAt":21,"side":{"title":"Check section two","effectiveMode":"askForApproval"},
             "modelSelection":{"modelRef":{"id":"model","provider":"p"},"reasoningEffort":"high"}}]}
            """#)
        case ("POST", "/v1/sessions/root%2F1/side-chat") where authorized && target == "c1":
            if host == "native-v1.test" {
                guard let proof = request.value(forHTTPHeaderField: "x-talos-device-proof"),
                      proof.hasPrefix("v2."),
                      request.value(forHTTPHeaderField: "x-talos-device-key")?.hasPrefix("ed25519:") == true,
                      request.value(forHTTPHeaderField: "x-talos-route-fallback") == "native" else {
                    return respond("Missing native device proof", status: 401)
                }
            }
            success(#"{"sessionId":"side-1","turnId":"turn-1"}"#)
        case ("GET", "/stale") where authorized:
            respond(#"{"status":"error","error":{"code":"eventCursorExpired"}}"#, status: 410)
        case ("GET", "/expired") where authorized:
            respond("", status: 401)
        case ("GET", "/offline"):
            respond("unavailable", status: 503)
        case ("GET", "/broken"):
            respond("not a JSON envelope")
        case ("GET", "/conflict"):
            respond(#"{"status":"error","error":{"code":"conflict","message":"Never surface me"}}"#, status: 409)
        default:
            respond("", status: 403)
        }
    }
}

struct ConnectionTests {
    private let credential = Credential(account: Account(id: "owner", username: "Mina"), token: "example")

    private func http(_ host: String = "gateway.test") -> HTTPClient {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [ConnectionURLProtocol.self]
        return HTTPClient(origin: URL(string: "https://" + host)!, configuration: configuration)
    }

    @Test func browserHandoffAndDirectory() async throws {
        let client = ConnectionClient(http: http(), profile: .testIOS)
        try await client.checkService()
        let attempt = try await client.startLogin()
        #expect(attempt.id == "a+b")
        #expect(attempt.url.host == BrowserLoginProfile.testIOS.host)
        #expect(attempt.interval == 1.5)
        #expect(attempt.expiresAt.timeIntervalSince1970 == 1_900_000_000)
        #expect(try await client.pollLogin(id: "pending") == .pending(interval: 2.1))
        #expect(try await client.pollLogin(id: "denied") == .denied)
        #expect(try await client.pollLogin(id: "expired") == .expired)
        #expect(try await client.pollLogin(id: attempt.id) == .authenticated(credential))
        #expect(try await client.verify(credential) == credential)
        let computers = try await client.computers(credential)
        #expect(computers == [
            Computer(id: "c1", name: "Mac", available: true),
            Computer(id: "c2", name: "Studio", available: false)
        ])
        try await client.cancelLogin(id: attempt.id)
        try await client.logout(credential)
    }

    @Test func talosClientForComputerPreservesGatewayRoleAndIsolation() async throws {
        let client = TalosClient(http: http(), automaticDevice: false)
        let computers = try await client.computers(credential)
        let first = try #require(computers.first)
        let byID = try client.forComputer(first.id, credential: credential)
        let byComputer = try client.forComputer(first, credential: credential)
        let legacy = client.gateway(for: first, credential: credential)

        for gateway in [byID, byComputer, legacy] {
            let reply = try await gateway.api.sessionSideChat(.init(
                clientRequestId: "side-req-1",
                input: .init(content: [.text(text: "Check section two")]),
                sessionId: "root/1"
            ))
            #expect(reply.sessionId == "side-1")
            #expect(reply.turnId == "turn-1")
            let rows = try await gateway.sideChats(rootID: "root/1")
            #expect(rows.map(\.id) == ["side-1"])
            #expect(rows.first?.effort == "high" && rows.first?.permission == .askForApproval)
            let firstQuestion = TurnSubmission(sessionID: "root/1", requestID: "first", text: "Check section two")
            let created = try await gateway.askSide(rootID: "root/1", sideID: nil, submission: firstQuestion)
            #expect(created.sessionID == "side-1" && created.turnID == "turn-1")
            let follow = TurnSubmission(sessionID: "side-1", requestID: "follow", text: "And three?")
            #expect(try await gateway.askSide(rootID: "root/1", sideID: "side-1", submission: follow) == created)
            await #expect(throws: ServiceError.invalidResponse) {
                try await gateway.askSide(rootID: "root/1", sideID: "other",
                    submission: TurnSubmission(sessionID: "other", requestID: "wrong", text: "Check"))
            }
            await #expect(throws: ServiceError.invalidRequest) {
                try await gateway.api.agentRead(.init(agentRef: .init(agentId: "a", nodeId: "c2")))
            }
        }

        #expect(throws: ServiceError.invalidRequest) {
            _ = try client.forComputer("", credential: credential)
        }
        #expect(throws: ServiceError.invalidRequest) {
            _ = try client.forComputer("bad id", credential: credential)
        }
        #expect(throws: ServiceError.invalidRequest) {
            _ = try client.forComputer(String(repeating: "a", count: 129), credential: credential)
        }
        #expect(throws: ServiceError.invalidRequest) {
            _ = try client.forComputer("c1", credential: Credential(account: Account(id: "", username: "Mina"), token: "example"))
        }
    }

    @Test func rejectUnverifiedSourcesAndInvalidDirectory() async throws {
        await #expect(throws: ServiceError.invalidResponse) {
            try await ConnectionClient(http: http("rogue.test"), profile: .testIOS).startLogin()
        }
        await #expect(throws: ServiceError.forbidden) {
            try await ConnectionClient(http: http("missing.test")).checkService()
        }
        await #expect(throws: ServiceError.unauthorized) {
            try await ConnectionClient(http: http("changed.test")).verify(credential)
        }
        await #expect(throws: ServiceError.invalidResponse) {
            try await ConnectionClient(http: http("cycle.test")).computers(credential)
        }
    }

    @Test func enforceCredentialAndStreamContracts() async throws {
        let client = ConnectionClient(http: http("changed.test"))
        #expect(try await client.pollLogin(id: "a+b") == .authenticated(credential))
        await #expect(throws: ServiceError.unauthorized) { try await client.verify(credential) }
        await #expect(throws: ServiceError.invalidResponse) { try await client.pollLogin(id: "invalid") }
        await #expect(throws: ServiceError.forbidden) {
            try await ConnectionClient(http: http("wrong-owner.test")).computers(credential)
        }
        let scoped = http().scoped(token: credential.token, userID: credential.account.id, nodeID: "c1")
        await #expect(throws: ServiceError.server(code: "eventCursorExpired")) {
            for try await _ in scoped.events("/stale") { Issue.record("Unexpected event") }
        }
    }

    @Test func routeIsolationAndTransportFailures() async throws {
        let scoped = http().scoped(token: credential.token, userID: credential.account.id, nodeID: "c1")
        await #expect(throws: ServiceError.invalidRequest) {
            try await scoped.request("GET", "//unexpected.test/path")
        }
        let plainHTTP = HTTPClient(origin: URL(string: "http://127.0.0.1:8080")!)
        await #expect(throws: ServiceError.invalidRequest) {
            try await plainHTTP.request("GET", "/v1/capabilities")
        }
        #expect(throws: ServiceError.invalidRequest) {
            _ = try HTTPClient(loopbackHTTPOrigin: URL(string: "http://example.com:8080")!)
        }
        await #expect(throws: ServiceError.invalidRequest) {
            try await scoped.request("GET", "/v1/sessions", query: [.init(name: "nodeId", value: "c2")])
        }
        await #expect(throws: ServiceError.invalidRequest) {
            try await scoped.request("POST", "/v1/turns/start", body: Data(#"{"nodeId":"c2"}"#.utf8))
        }
        await #expect(throws: ServiceError.unauthorized) { try await scoped.request("GET", "/expired") }
        await #expect(throws: ServiceError.unavailable) { try await scoped.request("GET", "/offline") }
        await #expect(throws: ServiceError.invalidResponse) { try await scoped.request("GET", "/broken") }
        await #expect(throws: ServiceError.server(code: "conflict")) { try await scoped.request("GET", "/conflict") }
        var values = [ServerEvent]()
        for try await event in scoped.events("/v1/sessions/a%2Fb/events") { values.append(event) }
        #expect(values == [ServerEvent(event: "change", data: "ready")])
    }

    @Test func routeNegotiationRejectsLegacyRelayAndPreservesNativeCloudflareAndStandalone() async throws {
        #expect(throws: RouteError.self) {
            try ComputerRouteCapabilities(versions: Array(1...17)).validate(relay: true)
        }
        for json in [#"{"versions":[1],"extra":true}"#, #"{"versions":[1],"lanDirectVersions":null}"#] {
            #expect(throws: (any Error).self) {
                try JSONDecoder().decode(ComputerRouteCapabilities.self, from: Data(json.utf8))
            }
        }
        let standalonePolicy = ClientNegotiationPolicy(
            supportedVersions: [ComputerRoutesConstants.protocolV1], allowStandalone: true
        )
        let key = Curve25519.Signing.PrivateKey()
        let keyID = "ed25519:" + Data(SHA256.hash(data: key.publicKey.rawRepresentation).prefix(16))
            .base64EncodedString()
            .replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
        let device = try RouteDevice(key: key, approvedDeviceKeyID: keyID, hosts: [])

        await #expect(throws: ServiceError.forbidden) {
            try await ConnectionClient(http: http("no-routes.test")).checkService()
        }

        let nativeClient = ConnectionClient(http: http("native-v1.test"), routes: device)
        try await nativeClient.checkService()
        let nativeGateway = try nativeClient.forComputer("c1", credential: credential)
        let reply = try await nativeGateway.api.sessionSideChat(.init(
            clientRequestId: "side-req-native",
            input: .init(content: [.text(text: "Signed native")]),
            sessionId: "root/1"
        ))
        #expect(reply.sessionId == "side-1")
        #expect(reply.turnId == "turn-1")

        let cloudflare = try await ConnectionClient(http: http("cloudflare-v1.test")).checkServiceNegotiated()
        #expect(cloudflare == .routeAware(
            protocolVersion: 1, publicForwarder: .cloudflare, lanDirectVersion: 1, nativeControlVersion: nil
        ))

        let standalone = try await ConnectionClient(http: http("missing.test"))
            .checkServiceNegotiated(policy: standalonePolicy)
        #expect(standalone == .standalone)
    }

    @Test func nativeProofVerifiesExactRequestBinding() async throws {
        let key = Curve25519.Signing.PrivateKey()
        func url64(_ data: Data) -> String {
            data.base64EncodedString().replacingOccurrences(of: "+", with: "-")
                .replacingOccurrences(of: "/", with: "_").replacingOccurrences(of: "=", with: "")
        }
        let id = "ed25519:" + url64(Data(SHA256.hash(data: key.publicKey.rawRepresentation).prefix(16)))
        let device = try RouteDevice(key: key, approvedDeviceKeyID: id, hosts: [])
        let proof = try await device.signNative(computerID: "computer", deviceKeyID: id, binding: "v2:binding")
        let fields = proof.split(separator: ".").map(String.init)
        #expect(fields.count == 5)
        guard fields.count == 5 else { return }
        func decode(_ value: String) -> Data? {
            let padded = value.replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
                + String(repeating: "=", count: (4 - value.count % 4) % 4)
            return Data(base64Encoded: padded)
        }
        let publicBytes = try #require(decode(fields[1]))
        let signature = try #require(decode(fields[4]))
        let publicKey = try Curve25519.Signing.PublicKey(rawRepresentation: publicBytes)
        #expect(fields[0] == "v2")
        #expect(publicBytes == key.publicKey.rawRepresentation)
        let prefix = "talos-native-v2\ncomputer\n\(id)\n\(fields[2])\n\(fields[3])\n"
        #expect(publicKey.isValidSignature(signature, for: Data((prefix + "v2:binding").utf8)))
        #expect(!publicKey.isValidSignature(signature, for: Data((prefix + "v2:changed").utf8)))
    }

    @Test func eventBoundaries() throws {
        var parser = EventParser()
        let input = "\u{FEFF}: keepalive\r\nid: 7\r\nevent: first\r\ndata: 你好\r\ndata: two\r\n\r\ndata: second\r\rdata: incomplete"
        let events = try input.utf8.compactMap { try parser.consume($0) }
        #expect(events == [
            ServerEvent(event: "first", data: "你好\ntwo", id: "7"),
            ServerEvent(data: "second", id: "7")
        ])
    }
}
