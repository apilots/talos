import Foundation
import TalosModels
import TalosWire
@testable import TalosSDK
import Testing

private func contract<T: Decodable>(_ name: String, as type: T.Type) throws -> T {
    let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        .appendingPathComponent("../../../../contracts/\(name).json").standardizedFileURL
    return try JSONDecoder().decode(type, from: Data(contentsOf: url))
}

@Test func sharedGatewayCasesPreserveEveryField() throws {
    struct Fixture: Decodable {
        let name: String
        let type: String
        let value: GatewayValue
        enum CodingKeys: String, CodingKey { case name = "case", type, value }
    }
    let cases = try contract("cases", as: [Fixture].self)
    #expect(!cases.isEmpty)
    for fixture in cases {
        func verify<T: Codable>(_ type: T.Type) throws {
            let decoded = try fixture.value.decode(type)
            let actual = try GatewayValue.encode(decoded)
            #expect(actual == fixture.value, "\(fixture.name)")
        }
        switch fixture.type {
        case "StartTurnRequest": try verify(Wire.StartTurnRequest.self)
        case "RetryTurnRequest": try verify(Wire.RetryTurnRequest.self)
        case "StartTurnResponse": try verify(Wire.StartTurnResponse.self)
        case "SessionPatchRequest": try verify(Wire.SessionPatchRequest.self)
        case "SubmitTurnInputRequest": try verify(Wire.SubmitTurnInputRequest.self)
        case "MessageQueueAddRequest": try verify(Wire.MessageQueueAddRequest.self)
        case "SessionHistoryResponse": try verify(Wire.SessionHistoryResponse.self)
        case "RecoverTimelineResponse": try verify(Wire.RecoverTimelineResponse.self)
        case "AgentCreateRequest": try verify(Wire.AgentCreateRequest.self)
        case "ModelListRequest": try verify(Wire.ModelListRequest.self)
        case "AutomationRequest": try verify(Wire.AutomationRequest.self)
        case "ProjectCreateRequest": try verify(Wire.ProjectCreateRequest.self)
        case "ProjectPatchRequest": try verify(Wire.ProjectPatchRequest.self)
        case "SessionSideChatRequest": try verify(Wire.SessionSideChatRequest.self)
        case "AgentTurnRef": try verify(Wire.AgentTurnRef.self)
        case "SessionSubagentsRequest": try verify(Wire.SessionSubagentsRequest.self)
        case "SessionSubagentsResponse": try verify(Wire.SessionSubagentsResponse.self)
        default: Issue.record("Missing decoder for \(fixture.type)")
        }
    }
}

@Test func standardBindingsMatchEveryManifestRow() throws {
    struct Row: Decodable {
        let wire, verb, path, mode, scope: String
    }
    let rows = try contract("gateway-http", as: [Row].self)
    #expect(Set(rows.map(\.wire)).count == rows.count)
    #expect(rows.contains { $0.wire == "session/sideChat" && $0.verb == "POST" && $0.path == "/v1/sessions/{sessionId}/side-chat" })
    let http = HTTPClient().scoped(token: "fixture", userID: "owner", nodeID: "mac")
    for row in rows {
        var input: [String: GatewayValue] = ["flag": .bool(false), "field": .null, "count": .integer(0)]
        var path = row.path
        if let start = path.firstIndex(of: "{"), let end = path.firstIndex(of: "}") {
            let key = String(path[path.index(after: start)..<end])
            let name = String(key.prefix(while: { $0 != "." }))
            let id = key == "nodeId" ? "mac" : "a+b"
            input[name] = name == "agentRef" ? .object(["agentId": .string(id), "nodeId": .string("mac")]) : .string(id)
            path.replaceSubrange(start...end, with: id == "mac" ? id : "a%2Bb")
        }
        let bound: HTTPClient.Binding
        do { bound = try http.bind(row.wire, params: input) }
        catch { Issue.record("Could not bind \(row.wire) - \(error)"); continue }
        #expect(bound.route.path == path, "\(row.wire)")
        #expect(bound.route.verb == row.verb)
        #expect(String(describing: bound.route.mode) == row.mode)
        #expect(String(describing: bound.route.scope) == row.scope)
        if row.mode.hasSuffix("Rest") {
            input = input.filter { !row.path.contains("{" + $0.key) }
        }
        if row.scope == "computer" { input["nodeId"] = .string("mac") }
        if row.mode.hasPrefix("json") {
            let body = try #require(bound.body)
            #expect(try JSONDecoder().decode(GatewayValue.self, from: body) == .object(input))
        } else {
            #expect(bound.body == nil)
        }
        if row.mode.hasPrefix("query") {
            let query = Dictionary(uniqueKeysWithValues: bound.query.map { ($0.name, $0.value ?? "") })
            #expect(query["flag"] == "false")
            #expect(query["count"] == "0")
            #expect(Set(query.keys) == Set(input.keys).subtracting(["field"]))
        } else {
            #expect(bound.query.isEmpty)
        }
    }
}

@Test func typedWirePreservesNullFalseLargeNumbersAndVariantSpecificCasing() throws {
    let patch = Wire.SessionPatchRequest(conf: .null, pinned: .value(false), sessionId: "s")
    #expect(try GatewayValue.encode(patch) == .object(["conf": .null, "pinned": .bool(false), "sessionId": .string("s")]))
    let error = GatewayValue.object(["code": .string("invalidRequest"), "localization": .null, "message": .string("bad")])
    #expect(try GatewayValue.encode(error.decode(Wire.ApiError.self)) == error)
    #expect(try GatewayValue.encode(UInt64.max) == .unsigned(UInt64.max))
    #expect(try GatewayValue.encode(Wire.AgentConfigValue.string("false")) == .string("false"))
    let file = Wire.FilePreviewSource.file(fileId: "f", nodeId: .value("mac"))
    #expect(try GatewayValue.encode(file)["fileId"] == .string("f"))
    let artifact = GatewayValue.object(["type": .string("artifact_ref"), "artifact_id": .string("a"),
                                        "mime_type": .string("text/plain")])
    #expect(try GatewayValue.encode(artifact.decode(Wire.TalosContentItem.self)) == artifact)
}

@Test func sideChatOmissionNullEnumsAndErrorDecoding() throws {
    let omitted = Wire.SessionSideChatRequest(
        clientRequestId: "req-1",
        input: .init(content: [.text(text: "hi")]),
        sessionId: "root"
    )
    let omittedEncoded = try GatewayValue.encode(omitted)
    #expect(omittedEncoded["sideId"] == nil)
    #expect(omittedEncoded["modelSelection"] == nil)
    #expect(omittedEncoded["userPermissionMode"] == nil)

    let explicitNull = Wire.SessionSideChatRequest(
        clientRequestId: "req-2",
        input: .init(content: [.text(text: "hi")]),
        modelSelection: .null,
        sessionId: "root",
        sideId: .null,
        userPermissionMode: .null
    )
    let nullEncoded = try GatewayValue.encode(explicitNull)
    #expect(nullEncoded["sideId"] == .null)
    #expect(nullEncoded["modelSelection"] == .null)
    #expect(nullEncoded["userPermissionMode"] == .null)

    let subagentsReq = Wire.SessionSubagentsRequest(sessionId: "root", sides: .value(false))
    #expect(try GatewayValue.encode(subagentsReq) == .object(["sessionId": .string("root"), "sides": .bool(false)]))
    let subagentsOmitted = Wire.SessionSubagentsRequest(sessionId: "root")
    #expect(try GatewayValue.encode(subagentsOmitted)["sides"] == nil)

    #expect(throws: DecodingError.self) {
        _ = try GatewayValue.string("unknownMode").decode(Wire.UserPermissionMode.self)
    }
    #expect(throws: DecodingError.self) {
        _ = try GatewayValue.string("unknownStatus").decode(Wire.SessionSubagentStatus.self)
    }
    #expect(throws: DecodingError.self) {
        _ = try GatewayValue.string("unknownCode").decode(Wire.ErrorCode.self)
    }

    let wireError = GatewayValue.object([
        "code": .string("permissionDenied"),
        "localization": .null,
        "message": .string("secret detail")
    ])
    let apiError = try #require(GatewayAPIError.decode(wireError, status: 403))
    #expect(apiError.detail.code == .permissionDenied)
    #expect(apiError.serviceError == .forbidden)
    #expect(!apiError.description.contains("secret detail"))
}

@Test func generatedCallDispatchesTypedRequestAndDecodesResult() async throws {
    struct Mock: GatewayTransport {
        func call(_ method: String, params: GatewayValue) async throws -> GatewayValue {
            #expect(method == "project/delete")
            #expect(params == .object(["project_id": .string("p")]))
            return .object(["success": .bool(true)])
        }
    }
    let result = try await GatewayAPI(transport: Mock()).projectDelete(.init(project_id: "p"))
    #expect(result.success)
}

@Test func crossComputerCallsFailBeforeTransport() async throws {
    let http = HTTPClient().scoped(token: "fixture", userID: "owner", nodeID: "mac")
    let client = HTTPGateway(http: http, access: .computer)
    await #expect(throws: ServiceError.invalidRequest) {
        try await client.call("agent/read", params: .object(["agentRef": .object(["nodeId": .string("another")])]))
    }
    await #expect(throws: GatewayTransportError.unsupported("initialize")) {
        try await client.call("initialize", params: .null)
    }
}
