import Foundation
import TalosModels
@testable import TalosSDK
import Testing

private final class AttachmentProtocol: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        guard request.value(forHTTPHeaderField: "x-talos-computer") == "mac",
              request.value(forHTTPHeaderField: "Authorization") == "Bearer fixture",
              let url = request.url, let data = payload(url) else {
            client?.urlProtocol(self, didFailWithError: URLError(.badURL))
            return
        }
        let denied = url.host == "unsupported.invalid" && request.httpMethod == "POST"
        let response = HTTPURLResponse(url: url, statusCode: denied ? 415 : 200, httpVersion: nil,
                                       headerFields: ["Content-Type": "application/json"])!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        let body = denied
            ? #"{"status":"error","error":{"code":"unsupportedMediaType","message":"details","localization":null}}"#
            : #"{"status":"success","data":\#(data)}"#
        client?.urlProtocol(self, didLoad: Data(body.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    private func payload(_ url: URL) -> String? {
        let personal = #"""
        {"fileId":"doc","scope":{"type":"personal"},"originalFilename":"Notes.txt","mimeType":"text/plain",
         "sizeBytes":3,"tags":[],"metadata":{},"createdAt":1,"updatedAt":1}
        """#
        let image = #"""
        {"fileId":"photo","scope":{"type":"project","projectId":"p"},"originalFilename":"Image.png","mimeType":"image/png",
         "sizeBytes":3,"tags":[],"metadata":{},"createdAt":1,"updatedAt":1}
        """#
        let other = image.replacingOccurrences(of: #""p""#, with: #""other""#)
            .replacingOccurrences(of: "photo", with: "foreign")
        switch (request.httpMethod, url.path) {
        case ("POST", "/v1/file-previews"):
            let expiry = url.host == "expired.invalid" ? 1 : 4102444800
            return #"""
            {"previewId":"p","entryPath":"Notes.txt","expiresAt":\#(expiry),
             "metadata":{"mimeType":"text/plain","name":"Notes.txt","sizeBytes":3}}
            """#
        case ("POST", "/v1/file-previews/read"):
            let input = request.httpBodyStream
            input?.open()
            defer { input?.close() }
            var buffer = [UInt8](repeating: 0, count: 4096)
            let count = input?.read(&buffer, maxLength: buffer.count) ?? 0
            let body = request.httpBody ?? Data(buffer.prefix(max(0, count)))
            let payload = try? JSONDecoder().decode(GatewayValue.self, from: body)
            guard payload?["previewId"] == .string("p"), payload?["resourcePath"] == .string("Notes.txt")
            else { return nil }
            let bytes = payload?["limit"]?.nonnegative == 0 ? "" : "QUJD"
            return #"""
            {"metadata":{"mimeType":"text/plain","name":"Notes.txt","sizeBytes":3},"offset":0,"dataBase64":"\#(bytes)"}
            """#
        case ("POST", "/v1/file-previews/close"): return #"{"closed":true}"#
        case ("GET", "/v1/sessions/primary"):
            return #"""
            {"session":{"id":"primary","userId":"u","nodeId":"mac","title":"Member","createdAt":1,
            "lastActivity":2,"messageCount":0,"providerKind":"kernel","sessionKind":"primary","boundAgentId":"lead",
            "sourceProvider":"sdk","sourceType":"http","modelSelection":{"modelRef":{"provider":"engine","id":"m"}}}}
            """#
        case ("GET", "/v1/models") where url.query == "agentId=lead&nodeId=mac":
            let kind = url.host == "limited.invalid" ? "image" : "file"
            return #"""
            {"models":[{"id":"m","provider":"engine","input":["text","\#(kind)"]}],
             "defaultModelSelection":{"modelRef":{"provider":"engine","id":"m"}}}
            """#
        case ("POST", "/v1/turns/start") where request.value(forHTTPHeaderField: "idempotency-key") == "agent-file":
            return #"{"sessionId":"primary","turnId":"attached","status":"accepted"}"#
        case ("GET", "/v1/files") where url.host == "member.invalid":
            guard url.query == "sessionId=primary&limit=100&scope=personal" else { return nil }
            return #"{"data":[\#(personal),\#(image)]}"#
        case ("GET", "/v1/files"):
            return #"{"data":[\#(personal),\#(image),\#(other),\#(personal)],"nextCursor":"page2"}"#
        case ("GET", "/v1/files/doc"):
            return #"{"file":\#(personal)}"#
        case ("GET", "/v1/files/photo"), ("GET", "/v1/files/wrong"):
            return #"{"file":\#(image)}"#
        case ("POST", "/v1/files") where request.value(forHTTPHeaderField: "Content-Type")?.hasPrefix("multipart/") == true:
            return #"{"file":\#(image)}"#
        case ("GET", "/v1/sessions/s"):
            return #"""
            {"session":{"id":"s","userId":"u","nodeId":"mac","title":"Project","createdAt":1,
            "lastActivity":2,"messageCount":0,"providerKind":"kernel","sessionKind":"standard","projectId":"p",
            "sourceProvider":"sdk","sourceType":"http","modelSelection":{"modelRef":{"provider":"engine","id":"m"}}}}
            """#
        case ("GET", "/v1/models") where url.query == "nodeId=mac&providerKind=kernel":
            let agent = url.host == "limited.invalid" ? #""agentInput":["text","image"],"# : ""
            return #"""
            {\#(agent)"models":[{"id":"m","provider":"engine","input":["text","file","image","audio"]}],
             "defaultModelSelection":{"modelRef":{"provider":"engine","id":"m"}}}
            """#
        case ("POST", "/v1/turns/start") where request.value(forHTTPHeaderField: "idempotency-key") == "request":
            return #"{"sessionId":"s","turnId":"t","status":"accepted"}"#
        default: return nil
        }
    }
}

struct SessionAttachmentTests {
    private func client(_ host: String = "files.invalid") -> GatewayClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [AttachmentProtocol.self]
        let http = HTTPClient(origin: URL(string: "https://" + host)!, configuration: config)
        return GatewayClient(http: http, token: "fixture", userID: "u", nodeID: "mac")
    }

    @Test func memberAttachmentsRequireExactBindingAndAgentCatalog() async throws {
        let gateway = client()
        let file = try await gateway.attachment(fileID: "doc", projectID: nil)
        let request = TurnSubmission(sessionID: "primary", requestID: "agent-file", text: "", attachments: [file])
        let admission = try await gateway.sendAgentFiles(request, provider: "kernel", agentID: "lead")
        #expect(admission.turnID == "attached")
        await #expect(throws: ServiceError.forbidden) { try await gateway.start(request) }
        for (agent, provider) in [("peer", "kernel"), ("lead", "codex")] {
            await #expect(throws: ServiceError.forbidden) {
                try await gateway.sendAgentFiles(request, provider: provider, agentID: agent)
            }
        }
        await #expect(throws: ServiceError.invalidRequest) {
            try await self.client("limited.invalid").sendAgentFiles(request, provider: "kernel", agentID: "lead")
        }
        let override = TurnSubmission(sessionID: "primary", requestID: "agent-file", text: "",
                                      providerKind: "kernel", attachments: [file])
        await #expect(throws: ServiceError.invalidRequest) {
            try await gateway.sendAgentFiles(override, provider: "kernel", agentID: "lead")
        }
        let prefs = try await gateway.agentPreferences(sessionID: "primary", provider: "kernel", agentID: "lead")
        #expect(prefs.boundAgentID == "lead")
        #expect(throws: ServiceError.invalidRequest) {
            try GatewayClient.preferencePatch(.permission(.fullAccess), expected: prefs, confirmedAccess: true)
        }
    }

    @Test func memberLibraryRequiresBoundPrimaryAndScopedQuery() async throws {
        let gateway = client("member.invalid")
        let page = try await gateway.agentFiles(agentID: "lead", sessionID: "primary", cursor: nil)
        #expect(page.files.map(\.id) == ["doc"])
        for (agent, id) in [("other", "primary"), ("lead", "s")] {
            await #expect(throws: ServiceError.forbidden) {
                try await gateway.agentFiles(agentID: agent, sessionID: id, cursor: nil)
            }
        }
    }

    @Test func transcriptKeepsFileIDsWithoutTreatingPathsAsReferences() throws {
        let input = #"""
        {"messageId":"input","turnId":"turn","role":"user","blocks":[
          {"blockId":"file","content":{"type":"userContent","data":{"type":"file","fileId":"document"}}}]}
        """#
        let message: WireMessage = try GatewayClient.decode(Data(input.utf8))
        #expect(try message.visible(turn: "turn")?.parts == [.fileReference("document")])
        let output = #"""
        {"callId":"tool","toolName":"Render","isError":false,"content":[
          {"type":"image","fileId":"photo","label":"preview"},
          {"type":"file_read","path":"/tmp/private.txt","content":"text"}]}
        """#
        let result: WireToolResult = try GatewayClient.decode(Data(output.utf8))
        #expect(result.fileIDs == ["photo"])
    }

    @Test func scopedPreviewReadsMetadataAndRejectsExpiredOrForeignFiles() async throws {
        let gateway = client()
        let personal = try await gateway.attachments(projectID: nil)
        #expect(personal.createdAt["doc"] == Date(timeIntervalSince1970: 1))
        let doc = try #require(personal.files.first)
        #expect(try await gateway.preview(doc, projectID: nil) == .text("ABC"))
        await #expect(throws: ServiceError.server(code: "previewExpired")) {
            try await client("expired.invalid").preview(doc, projectID: nil)
        }
        let other = SessionAttachment(id: doc.id, userID: doc.userID, computerID: "other", projectID: nil,
                                      filename: doc.filename, mimeType: doc.mimeType, sizeBytes: doc.sizeBytes)
        await #expect(throws: ServiceError.forbidden) { try await gateway.preview(other, projectID: nil) }
    }

    @Test func unsupportedFormatReachesTheComposerAsAServiceError() async {
        let gateway = client("unsupported.invalid")
        await #expect(throws: ServiceError.server(code: "unsupportedMediaType")) {
            try await gateway.uploadAttachment(filename: "Notes.txt", data: Data("ABC".utf8), projectID: "p")
        }
    }

    @Test func listUploadRestoreAndSendInBothScopes() async throws {
        let gateway = client()
        let personal = try await gateway.attachments(projectID: nil)
        #expect(personal.files.map(\.id) == ["doc"])
        let page = try await gateway.attachments(projectID: "p")
        #expect(page.nextCursor == "page2")
        #expect(page.files.map(\.id) == ["doc", "photo"])
        let bytes = Data([1, 2, 3])
        let uploaded = try await gateway.uploadAttachment(filename: "Image.png", data: bytes, projectID: "p")
        #expect(uploaded == page.files.last)
        #expect(uploaded.isImage)
        #expect(try await gateway.attachment(fileID: uploaded.id, projectID: "p") == uploaded)
        await #expect(throws: ServiceError.forbidden) {
            try await gateway.attachment(fileID: uploaded.id, projectID: nil)
        }
        await #expect(throws: ServiceError.invalidResponse) {
            try await gateway.attachment(fileID: "wrong", projectID: "p")
        }
        await #expect(throws: ServiceError.invalidResponse) {
            try await gateway.uploadAttachment(filename: "Image.png", data: bytes, projectID: nil)
        }
        let first = TurnSubmission(sessionID: "s", requestID: "request", text: "", providerKind: "kernel",
                                   attachments: personal.files)
        let followup = TurnSubmission(sessionID: "s", requestID: "request", text: "Review",
                                      projectID: "p", attachments: page.files)
        #expect(try await gateway.start(first).turnID == "t")
        #expect(try await gateway.start(followup).turnID == "t")
        let limited = client("limited.invalid")
        let catalog = try await limited.sessionCatalog(provider: "kernel")
        #expect(catalog.defaultAttachmentKinds == ["image"])
        #expect(catalog.choices.first?.model.attachmentKinds == ["image"])
        await #expect(throws: ServiceError.invalidRequest) { try await limited.start(first) }
        await #expect(throws: ServiceError.forbidden) { try await gateway.start(.init(
            sessionID: "s", requestID: "request", text: "", attachments: personal.files
        )) }
    }

    @Test func fileOnlyAndAutomationUseOrderedIDsWithoutLocalMetadata() throws {
        let file = SessionAttachment(id: "a", userID: "u", computerID: "mac", projectID: nil,
                                     filename: "private.txt", mimeType: "text/plain", sizeBytes: 3)
        let photo = SessionAttachment(id: "b", userID: "u", computerID: "mac", projectID: "p",
                                      filename: "private.png", mimeType: "image/png", sizeBytes: 2)
        let goal = AutomationActivation(computerID: "mac", mode: .goal, path: "goals", prompt: "Review")
        func body(_ text: String, files: [SessionAttachment], project: String? = "p",
                  activation: AutomationActivation? = nil, model: SessionModel? = nil,
                  user: String = "u", node: String = "mac") throws -> [[String: String]] {
            let submission = TurnSubmission(sessionID: "s", requestID: "req", text: text, providerKind: "kernel",
                                            model: model, projectID: project, activation: activation, attachments: files)
            let retry = try JSONDecoder().decode(TurnSubmission.self, from: JSONEncoder().encode(submission))
            let encoded = try GatewayClient.startBody(retry, nodeID: node, userID: user)
            #expect(try GatewayClient.startBody(submission, nodeID: node, userID: user) == encoded)
            let root = try #require(JSONSerialization.jsonObject(with: encoded) as? [String: Any])
            let input = try #require(root["input"] as? [String: Any])
            return try #require(input["content"] as? [[String: String]])
        }
        let ids = [["type": "file", "fileId": "b"], ["type": "file", "fileId": "a"]]
        #expect(try body(" ", files: [photo, file]) == ids)
        #expect(try body("Read", files: [photo, file]) == [["type": "text", "text": "Read"]] + ids)
        #expect(try body("Review", files: [photo, file], activation: goal) == [
            ["type": "skillSelection", "name": "goal", "path": "goals"], ["type": "text", "text": "Review"]
        ] + ids)
        #expect(throws: ServiceError.invalidRequest) { try body("", files: [file], activation: goal) }
        #expect(throws: ServiceError.invalidRequest) { try body("", files: [file, file]) }
        #expect(throws: ServiceError.forbidden) { try body("", files: [photo], project: "other") }
        #expect(throws: ServiceError.forbidden) { try body("", files: [file], user: "other") }
        #expect(throws: ServiceError.forbidden) { try body("", files: [file], node: "other") }
        let model = SessionModel(provider: "engine", modelID: "m", name: "M", attachmentKinds: ["image"])
        #expect(throws: ServiceError.invalidRequest) { try body("", files: [file], model: model) }
    }

    @Test func legacyDraftRetainsItsTextAndHasNoImplicitCapabilities() throws {
        let legacy = #"""
        {"sessionID":"s","requestID":"req","text":"Draft",
        "model":{"provider":"engine","modelID":"m","name":"M","efforts":[],"providerManaged":false}}
        """#
        let draft = try JSONDecoder().decode(TurnSubmission.self, from: Data(legacy.utf8))
        #expect(draft.text == "Draft")
        #expect(draft.attachments.isEmpty)
        #expect(draft.model?.attachmentKinds == [])
    }
}
