import Foundation
import TalosModels
import TalosWire
@testable import TalosSDK
import Testing

private final class EchoRoute: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        let url = request.url!
        let parts = URLComponents(url: url, resolvingAgainstBaseURL: false)!
        var echo: [String: Any] = [
            "route": "\(request.httpMethod!) \(parts.percentEncodedPath)",
            "query": parts.percentEncodedQuery ?? "",
            "authorized": request.value(forHTTPHeaderField: "Authorization") != nil
        ]
        if let data = request.httpBody {
            echo["body"] = try? JSONSerialization.jsonObject(with: data)
        } else if let stream = request.httpBodyStream {
            stream.open()
            defer { stream.close() }
            echo["body"] = try? JSONSerialization.jsonObject(with: stream)
        }
        if parts.percentEncodedPath == "/v1/capabilities" { echo = ["relay": true, "sessionArtifacts": false] }
        if parts.percentEncodedPath == "/v1/projects" {
            #expect(request.value(forHTTPHeaderField: "x-talos-computer") == nil)
            #expect(request.value(forHTTPHeaderField: "Authorization") == "Bearer sample")
            echo = ["projects": []]
        }
        if parts.percentEncodedPath == "/v1/app/request",
           let body = echo["body"] as? [String: Any], body["method"] as? String == "config/delete" {
            #expect(request.httpMethod == "POST")
            #expect(request.value(forHTTPHeaderField: "Authorization") == "Bearer example")
            #expect(request.value(forHTTPHeaderField: "x-talos-computer") == "mac")
            #expect(body["params"] as? [String: String] == ["nodeId": "mac", "path": "webSearch"])
            echo = ["success": true]
        }
        if parts.percentEncodedPath == "/v1/llm" {
            #expect(parts.percentEncodedQuery == "nodeId=mac")
            if request.httpMethod == "PUT" {
                #expect(echo["body"] as? [String: String] == ["model": "sample"])
            }
            echo = [
                "type": "llm", "config": ["model": request.httpMethod!],
                "model_readiness": ["issues": [], "model": "sample", "provider": "test", "ready": true],
                "provider_capabilities": [:], "provider_keys": [:]
            ]
        }
        let response = HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: try! JSONSerialization.data(withJSONObject: ["status": "success", "data": echo]))
        client?.urlProtocolDidFinishLoading(self)
    }

    static func http() -> HTTPClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [EchoRoute.self]
        return HTTPClient(configuration: config)
    }
}

@Test func workspaceDocVersionPreconditionAndScope() async throws {
    let http = EchoRoute.http().scoped(token: "example", userID: "owner", nodeID: "mac")
    var params: [String: GatewayValue] = ["kind": .string("identity"), "agentId": .string("a+b")]
    let read = try await http.specialOperation("workspace/doc/read", params: params)
    #expect(read["route"] == .string("GET /v1/workspace/docs/identity"))
    #expect(read["query"] == .string("nodeId=mac&agentId=a%2Bb"))
    params["content"] = .string("new")
    let create = try await http.specialOperation("workspace/doc/write", params: params)
    #expect(create["body"]?["base_version"] == .object(["mode": .string("must_not_exist")]))
    params["expected_version"] = .string("v1")
    let update = try await http.specialOperation("workspace/doc/write", params: params)
    #expect(update["route"] == .string("PUT /v1/workspace/docs/identity"))
    #expect(update["query"] == read["query"])
    #expect(update["body"] == .object([
        "content": .string("new"),
        "base_version": .object(["mode": .string("match"), "version_token": .string("v1")])
    ]))
    params["nodeId"] = .string("different")
    await #expect(throws: ServiceError.invalidRequest) {
        try await http.specialOperation("workspace/doc/write", params: params)
    }
}

@Test func agentAndConfigurationRoutes() async throws {
    let client = GatewayClient(http: EchoRoute.http(), token: "example", userID: "owner", nodeID: "mac")
    let http = client.http
    let agent = try await http.specialOperation("agent/read", params: [
        "agentRef": .object(["agentId": .string("a/b"), "nodeId": .string("mac")])
    ])
    #expect(agent["route"] == .string("GET /v1/agents/a%2Fb"))
    #expect(agent["query"] == .string("nodeId=mac"))
    let defaultConfig = try await http.specialOperation("config/get", params: [:])
    #expect(defaultConfig["route"] == .string("GET /v1/config/llm"))
    let get = try await http.specialOperation("config/get", params: ["path": .string("webSearch")])
    #expect(get["route"] == .string("GET /v1/config/webSearch"))
    let config = GatewayValue.object(["type": .string("llm"), "value": .object([:])])
    let put = try await http.specialOperation("config/update", params: ["value": config])
    #expect(put["route"] == .string("PUT /v1/config"))
    #expect(put["body"] == config)
    #expect(put["query"] == .string("nodeId=mac"))
    let deleted = try await client.api.configDelete(.init(path: "webSearch"))
    #expect(deleted.success)
    guard case .llm(let read, _, _, _) = try await client.getLLM(),
          case .llm(let saved, _, _, _) = try await client.updateLLM(.init(model: "sample")) else {
        Issue.record("Unexpected LLM response")
        return
    }
    #expect(read.model == "GET")
    #expect(saved.model == "PUT")
}

@Test func anonymousLoginAndUnsupportedSpecialOperations() async throws {
    let http = EchoRoute.http()
    let callback = try http.mcpOAuthCallbackURL(state: "s+1", result: .code("ok&done"))
    #expect(callback.path == "/v1/mcp/oauth/callback")
    #expect(callback.query == "state=s%2B1&code=ok%26done")
    let login = try await http.specialOperation("auth/login/start", params: [
        "client_kind": .string("web"), "client_name": .string("Swift")
    ])
    #expect(login["route"] == .string("POST /v1/auth/login/start"))
    #expect(login["authorized"] == .bool(false))
    let fields: [String: GatewayValue] = ["login_id": .string("a+b")]
    let selected = GatewayClient(http: http, token: "example", userID: "owner", nodeID: "mac")
    let status = try await selected.api.transport.call("auth/login/status", params: .object(fields))
    #expect(status["authorized"] == .bool(false))
    #expect(status["query"] == .string("login_id=a%2Bb"))
    let cancel = try await http.specialOperation("auth/login/cancel", params: fields)
    #expect(cancel["body"] == .object(fields))
    for method in ["config/delete", "auth/session/read", "auth/session/clear"] {
        await #expect(throws: GatewayTransportError.unsupported(method)) {
            try await http.specialOperation(method, params: [:])
        }
    }
}

func desktopGrant() -> Wire.DesktopViewGrant {
    .init(expiresAt: 9999999999999, generation: "generation", inputMode: .readOnly,
          streamId: "stream+1", ticket: "one-use-ticket", viewerId: "viewer")
}

private actor FixtureSocket: DesktopSocket {
    var text: [String] = []
    var sizes: [Int] = []
    private var sentBanner = false

    func send(_ message: URLSessionWebSocketTask.Message) async throws {
        switch message {
        case .string(let value): text.append(value)
        case .data(let bytes): sizes.append(bytes.count)
        @unknown default: throw ServiceError.invalidRequest
        }
    }

    func receive() async throws -> URLSessionWebSocketTask.Message {
        if sentBanner { return .string("unexpected") }
        sentBanner = true
        return .data(Data("RFB".utf8))
    }

    nonisolated func cancel() {}
}

@Test func desktopWebSocketAdmissionAndBinaryFraming() async throws {
    let http = EchoRoute.http()
    let caps = try await http.capabilities()
    #expect(caps.relay && caps.sessionArtifacts == false)
    let client = GatewayClient(http: http, token: "example", userID: "owner", nodeID: "mac")
    let socket = FixtureSocket()
    let stream = try await client.connectDesktop(desktopGrant()) { request in
        #expect(request.url?.absoluteString == "wss://connections.talos.love/v1/desktop/stream?streamId=stream%2B1")
        #expect(request.value(forHTTPHeaderField: "Origin") == "https://connections.talos.love")
        #expect(request.value(forHTTPHeaderField: "Authorization") == nil)
        #expect(request.value(forHTTPHeaderField: "x-talos-computer") == nil)
        return socket
    }
    let text = await socket.text
    #expect(text.count == 1)
    let payload = try JSONDecoder().decode([String: String].self, from: Data(text[0].utf8))
    #expect(payload == ["ticket": "one-use-ticket", "accessToken": "example"])
    try await stream.send(Data(repeating: 7, count: 65537))
    #expect(await socket.sizes == [65536, 1])
    var iterator = stream.frames.makeAsyncIterator()
    #expect(try await iterator.next() == Data("RFB".utf8))
    await #expect(throws: ServiceError.invalidResponse) { try await iterator.next() }
    await stream.close()
}

@Test func directGatewayDoesNotRequireRelayHeader() async throws {
    let actor = Credential(account: Account(id: "owner", username: "test"), token: "sample")
    let api = EchoRoute.http().directGatewayAPI(credential: actor)
    let result = try await api.projectList(.init())
    #expect(result.projects.isEmpty)
}

@Test func publicErrorsRetainLocalizationWithoutLoggingMessages() throws {
    let body = Data(#"{"status":"error","error":{"code":"invalidRequest","message":"details","localization":null}}"#.utf8)
    var http = EchoRoute.http()
    http.detailedErrors = true
    let response = HTTPURLResponse(url: HTTPClient.production, statusCode: 400, httpVersion: nil, headerFields: nil)!
    do {
        _ = try http.payload(body, response, raw: false)
        Issue.record("Expected a public error")
    } catch let error as GatewayAPIError {
        #expect(error.httpStatus == 400)
        #expect(error.detail.code == .invalidRequest)
        #expect(error.detail.message == "details")
        #expect(!error.description.contains("details"))
    }
}

@Test func appRequestPreservesSwarmOwnerActionAndSessionScope() async throws {
    let http = EchoRoute.http().scoped(token: "example", userID: "owner", nodeID: "mac")
    let gateway = HTTPGateway(http: http, access: .computer)
    for method in ["swarm/start", "swarm/list", "swarm/get", "swarm/board/list", "swarm/decide"] {
        let params = GatewayValue.object(["sessionId": .string("s")])
        let response = try await gateway.call(method, params: params)
        #expect(response["route"] == .string("POST /v1/app/request"))
        #expect(response["body"] == .object(["method": .string(method), "params": params]))
    }
    let actions: [Wire.SwarmOwnerAction] = [.confirm, .reject, .cancel]
    for (action, tag) in zip(actions, ["confirm", "reject", "cancel"]) {
        #expect(try GatewayValue.encode(action) == .string(tag))
    }
    let edit = Wire.SwarmOwnerAction.edit(.init(costWarning: "review", members: [], successCriteria: ["ok"]))
    let value = try GatewayValue.encode(edit)
    #expect(value["edit"]?["costWarning"] == .string("review"))
    #expect(try GatewayValue.encode(value.decode(Wire.SwarmOwnerAction.self)) == value)
}
