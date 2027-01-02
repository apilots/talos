import TalosModels
import Foundation
@testable import TalosSDK
import Testing

private final class SessionProtocol: URLProtocol, @unchecked Sendable {
    static let history = #"""
    {"historyGeneration":3,"lastStableEventId":"old","data":[
      {"identity":{"sessionId":"s","turnId":"prior"},"completedEventSeq":5,
       "result":{"status":"completed","result":{"messages":[
         {"messageId":"q","turnId":"prior","role":"user","blocks":[
           {"blockId":"b","content":{"type":"userContent","data":{"type":"text","text":"Hi"}}}
         ]}
       ]}}}
    ]}
    """#
    static let active = #"""
    {"historyGeneration":3,"lastCompletedEventSeq":5,"activeTurn":{
      "identity":{"sessionId":"s","turnId":"t"},"state":"running","lastEventSeq":8,
      "lastEventId":"offset+8","messages":[
        {"messageId":"m","turnId":"t","role":"agent","blocks":[
          {"blockId":"secret","content":{"type":"reasoning","data":{"text":"hidden"}}},
          {"blockId":"b","content":{"type":"assistantText","data":{"text":"Hel"}}}
        ]}
      ]
    }}
    """#
    static let delta = #"{"eventId":"offset+9","eventSeq":9,"event":{"type":"agent","data":{"identity":{"sessionId":"s","turnId":"t"},"payload":{"type":"messageBlockDelta","data":{"messageId":"m","blockId":"b","delta":{"type":"text","data":"lo"}}}}}}"#

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    private func jsonBody() -> [String: Any]? {
        guard let body = request.httpBody.map(InputStream.init(data:)) ?? request.httpBodyStream else { return nil }
        body.open()
        defer { body.close() }
        return try? JSONSerialization.jsonObject(with: body) as? [String: Any]
    }

    private static func editQueue(_ text: String = "Hi", swapped: Bool = false) -> String {
        let file = #"{"id":"q","input":{"content":[{"type":"text","text":"\#(text)"},{"type":"file","fileId":"f"}]}}"#
        let skill = #"{"id":"n","input":{"content":[{"type":"skillSelection","name":"goal","path":"p"}]}}"#
        let rows = swapped ? [skill, scheduled, file] : [file, scheduled, skill]
        return #"{"revision":2,"maxMessages":10,"messages":[\#(rows.joined(separator: ","))]}"#
    }
    private static let scheduled = #"""
    {"id":"loop","source":{"type":"loop","loopId":"l","occurrenceId":"o"},"input":{"content":[{"type":"text","text":"Auto"}]}}
    """#

    private func management(_ url: URL) throws -> String {
        func json(_ value: some Encodable) throws -> String {
            String(decoding: try JSONEncoder().encode(value), as: UTF8.self)
        }
        var row = Wire.SessionListEntry(createdAt: 1000, hasActiveTurn: true, id: "s", lastActivity: 2500,
            messageCount: 1, modelSelection: .init(modelRef: .init(id: "m", provider: "test")),
            nodeId: "mac", pinned: true, projectId: .value("p"), providerKind: .kernel, sessionKind: .standard,
            sourceProvider: .http, sourceType: .http, title: "Chat",
            usage: .init(context: .value(.init(contextWindowTokens: 128000, effectivePromptBudgetTokens: 120000,
                                            measuredAt: 1000, usedTokens: 4200)),
                         tokens: .init(input_tokens: 8, output_tokens: 2, total_tokens: 10)), userId: "user")
        let query = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems ?? []
        let file = Wire.FileInfo(createdAt: 2, fileId: "file", metadata: [:], mimeType: "text/plain",
                originalFilename: "notes.txt", scope: .project(projectId: "p"), sizeBytes: 10, tags: [], updatedAt: 3)
        switch (request.httpMethod, url.path) {
        case ("GET", "/v1/sessions") where query.contains(.init(name: "nodeId", value: "mac"))
            && query.contains(.init(name: "pinned", value: "true")) && query.contains(.init(name: "projectId", value: "p")):
            if query.contains(.init(name: "after", value: "more")) {
                var next = row
                next.id = "other"
                var member = row
                member.id = "member"
                member.boundAgentId = .value("agent")
                return try json(Wire.SessionListResponse(sessions: [row, member, next]))
            }
            return try json(Wire.SessionListResponse(nextCursor: .value("more"), sessions: [row]))
        case ("GET", "/v1/sessions/s") where url.query == "passive=true",
             ("POST", "/v1/sessions/s/clear"), ("POST", "/v1/sessions/s/compact"):
            return try json(["session": row])
        case ("PATCH", "/v1/sessions/s"):
            let body = jsonBody()
            row.title = body?["title"] as? String ?? row.title
            row.pinned = body?["pinned"] as? Bool ?? row.pinned
            return try json(["session": row])
        case ("POST", "/v1/sessions/s/fork"):
            let body = jsonBody()
            guard body?["atTurnId"] as? String == "t", body?["requestId"] as? String == "req"
            else { throw ServiceError.invalidRequest }
            row.id = "child"
            return try json(row)
        case ("DELETE", "/v1/sessions/child"):
            return try json(Wire.SessionDeleteResponse(success: true))
        case ("GET", "/v1/files") where url.query == "sessionId=s&attachmentsOnly=true&limit=50":
            return try json(Wire.FileListResponse(data: [file], nextCursor: .value("more")))
        case ("GET", "/v1/artifacts") where url.query == "sessionId=s&cursor=more&limit=50":
            let saved = Wire.ArtifactInfo(artifactId: "a", createdAt: 2, file: .value(file), media: [],
                origin: .init(sessionId: .value("s")), producer: .sessionPublish, projectState: .linked,
                revision: 1, status: .saved, title: .value("Notes"))
            var deleted = saved
            deleted.artifactId = "b"
            deleted.status = .deleted
            deleted.file = .absent
            return try json(Wire.ArtifactListResponse(data: [deleted, saved]))
        default: throw ServiceError.invalidRequest
        }
    }

    override func startLoading() {
        guard let url = request.url, request.value(forHTTPHeaderField: "Authorization") == "Bearer fixture",
              request.value(forHTTPHeaderField: "x-talos-computer") == "mac" else { return reject() }
        let payload: String
        switch (request.httpMethod, url.path) {
        case _ where url.host == "management.test":
            guard let response = try? management(url) else { return reject() }
            payload = response
        case ("POST", "/v1/git/checkout/read"):
            guard let source = jsonBody()?["source"] as? [String: String],
                  source == ["kind": "project", "projectId": "p"] else { return reject() }
            payload = #"""
            {"checkout":{"checkoutRoot":"/repo","currentBranch":"refs/heads/main","branches":[
              {"name":"main","kind":"local","fullRef":"refs/heads/main"},
              {"name":"origin/dev","kind":"remoteTracking","fullRef":"refs/remotes/origin/dev"}]}}
            """#
        case ("POST", "/v1/git/worktree/manage"):
            guard let fields = jsonBody(), fields["sessionId"] as? String == "s" else { return reject() }
            switch fields["action"] as? String {
            case "status":
                payload = #"""
                {"unavailable":true,"worktrees":[],"nativeRecovery":{"revision":7,"path":"/old"},
                 "removal":{"branch":"topic","checkout":"/old","state":"pendingApproval","operationId":"op",
                            "head":"abc","expiresAt":42,"mergedInto":"main","mergeCommit":"def"}}
                """#
            case "unbind":
                send(#"{"status":"error","error":{"code":"conflict","message":"Conflict","localization":null}}"#,
                     type: "application/json", status: 409)
                client?.urlProtocolDidFinishLoading(self)
                return
            case "recoverWithFreshContext":
                guard fields["checkout"] is NSNull, let expected = fields["expected"] as? [String: Any],
                      expected["revision"] as? Int == 7, expected["path"] as? String == "/old" else { return reject() }
                payload = #"{"unavailable":false,"worktrees":[]}"#
            default: return reject()
            }
        case ("GET", "/v1/sessions"):
            guard url.query == "nodeId=mac&withoutProject=true&limit=20&after=page%2B" else { return reject() }
            payload = #"""
            {"sessions":[
              {"id":"s","userId":"user","title":"First","nodeId":"mac","lastActivity":32000,"providerKind":"kernel","hasActiveTurn":true},
              {"id":"a","userId":"user","title":"Agent","nodeId":"mac","lastActivity":30000,"providerKind":"kernel","boundAgentId":"bot","hasActiveTurn":false}
            ],"nextCursor":"next"}
            """#
        case ("GET", "/v1/sessions/s/history") where url.host == "small.test" && url.query == "sort=desc&limit=2":
            payload = Self.history.replacingOccurrences(of: #""data":["#, with: #""nextCursor":"before+","data":["#)
        case ("GET", "/v1/sessions/s/history") where url.host == "small.test" && url.query == "sort=desc&limit=2&cursor=before%2B":
            payload = Self.history
        case ("GET", "/v1/sessions/s/history") where url.query == "sort=desc&limit=20":
            payload = Self.history
        case ("GET", "/v1/sessions/s/history") where url.query == "sort=desc&limit=20&cursor=before%2B":
            payload = Self.history.replacingOccurrences(of: #""data":["#, with: #""nextCursor":"older","data":["#)
        case ("GET", "/v1/config/sessionMessageSendPolicy") where url.query == "nodeId=mac":
            payload = #"{"type":"sessionMessageSendPolicy","policy":"queue"}"#
        case ("GET", "/v1/models") where url.query == "nodeId=mac&providerKind=kernel":
            payload = #"{"models":[]}"#
        case ("POST", "/v1/message-queue/list") where url.host == "editing.test":
            payload = Self.editQueue()
        case ("POST", "/v1/message-queue/update"):
            guard let body = jsonBody(), body["messageId"] as? String == "q",
                  let input = body["input"] as? [String: Any],
                  input["content"] as? [[String: String]] == [["type":"text","text":"New"],["type":"file","fileId":"f"]]
            else { return reject() }
            payload = Self.editQueue("New")
        case ("POST", "/v1/message-queue/reorder"):
            guard jsonBody()?["messageIds"] as? [String] == ["n", "loop", "q"] else { return reject() }
            payload = Self.editQueue(swapped: true)
        case ("POST", "/v1/message-queue/start"):
            guard jsonBody()?["messageId"] as? String == "q" else { return reject() }
            payload = #"{"requestId":"r","sessionId":"s","turnId":"new","status":"accepted"}"#
        case ("POST", "/v1/turns/input") where url.host == "editing.test":
            guard let body = jsonBody(), let id = body["clientRequestId"] as? String,
                  let input = body["input"] as? [String: String], input["messageId"] == "q" else { return reject() }
            payload = #"{"identity":{"sessionId":"s","turnId":"t"},"requestId":"\#(id)","messageId":"q"}"#
        case ("POST", "/v1/message-queue/list"), ("POST", "/v1/message-queue/add"):
            payload = #"{"revision":1,"maxMessages":10,"messages":[\#(Self.scheduled),{"id":"q","input":{"content":[{"type":"text","text":"Hi"}]}}]}"#
        case ("POST", "/v1/message-queue/delete"):
            guard let fields = jsonBody() as? [String: String],
                  fields == ["sessionId": "s", "messageId": "q"] else { return reject() }
            payload = #"{"revision":2,"maxMessages":10,"messages":[\#(Self.scheduled)]}"#
        case ("POST", "/v1/turns/input/withdraw"):
            guard let body = jsonBody(), body["identity"] as? [String: String] == ["sessionId": "s", "turnId": "t"],
                  body["messageId"] as? String == "a", body["clientRequestId"] as? String == "op" else { return reject() }
            let target = url.host == "mismatch.test" ? "other" : "a"
            payload = #"{"identity":{"sessionId":"s","turnId":"t"},"messageId":"\#(target)","revision":10,"outcome":"withdrawn"}"#
        case ("POST", "/v1/turns/input"):
            let turn = url.host == "mismatch.test" ? "other" : "t"
            let requestID = url.host == "wrong-receipt.test" ? "other" : "req"
            payload = #"{"identity":{"sessionId":"s","turnId":"\#(turn)"},"requestId":"\#(requestID)","messageId":"sent"}"#
        case ("GET", "/v1/sessions/s/active-turn"):
            if url.host == "waiting.test" {
                payload = Self.active.replacingOccurrences(of: #""state":"running""#, with: #""state":"waitingForInput""#)
            } else if url.host == "cancel.test" {
                payload = Self.active.replacingOccurrences(of: #""state":"running""#, with: #""state":"running","cancellationRequested":true"#)
            } else {
                payload = Self.active
            }
        case ("GET", "/v1/sessions/s/events") where url.host == "expired.test" && url.query != nil:
            let body = #"{"status":"error","error":{"code":"eventCursorExpired"}}"#
            send(body, type: "application/json", status: 410)
            client?.urlProtocolDidFinishLoading(self)
            return
        case ("GET", "/v1/sessions/s/events") where
            (url.host == "side.test" && url.query == "after_event_id=offset%2B8&close_when_idle=false") ||
            (url.host == "sessions.test" && url.query == "after_event_id=offset%2B8") ||
            (url.host == "expired.test" && url.query == nil):
            send("event: timeline/message/block/delta\ndata: \(Self.delta)\n\n", type: "text/event-stream")
            // Keep the stream alive until the observer cancels.
            return
        case ("POST", "/v1/turns/start") where request.value(forHTTPHeaderField: "idempotency-key") == "req":
            payload = #"{"sessionId":"s","turnId":"t","status":"accepted"}"#
        case ("POST", "/v1/turns/interrupt"):
            payload = #"{"identity":{"sessionId":"s","turnId":"t"},"outcome":{"type":"cancelled"}}"#
        case ("GET", "/v1/computers/mac/agent-providers"):
            payload = #"{"data":[{"providerKind":"kernel","available":false},{"providerKind":"codex","available":true}]}"#
        case ("GET", "/v1/models") where url.query == "nodeId=mac&providerKind=codex":
            payload = #"""
            {"models":[{"id":"m","provider":"engine","name":"Example",
              "selection_capabilities":{"reasoning":"effort","reasoning_efforts":["high"],"default_reasoning_effort":"high"}
            },{"id":"minimal","provider":"engine"}],"defaultModelSelection":{"agentOptions":{}}}
            """#
        default: return reject()
        }
        send(#"{"status":"success","data":\#(payload)}"#, type: "application/json")
        client?.urlProtocolDidFinishLoading(self)
    }

    private func reject() { client?.urlProtocol(self, didFailWithError: URLError(.badURL)) }

    private func send(_ body: String, type: String, status: Int = 200) {
        let response = HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil,
                                       headerFields: ["Content-Type": type])!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(body.utf8))
    }
}

struct GatewayClientTests {
    private func service(user: String = "user", host: String = "sessions.test") -> GatewayClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [SessionProtocol.self]
        let http = HTTPClient(origin: URL(string: "https://" + host)!, configuration: config)
        return GatewayClient(http: http, token: "fixture", userID: user, nodeID: "mac")
    }

    @Test func reducedPageSizeScopesBothReadsAndDoesNotChangeDefaultClient() async throws {
        let base = service(host: "small.test")
        for size in [0, 1, 21] {
            #expect(throws: ServiceError.invalidRequest) { try base.withHistoryPageSize(size) }
        }
        let client = try base.withHistoryPageSize(2)
        let latest = try await client.snapshot(sessionID: "s")
        let cursor = try #require(latest.olderCursor)
        let older = try await client.olderHistory(sessionID: "s", cursor: cursor)
        #expect(older.olderCursor == nil)
        let original = try await base.snapshot(sessionID: "s")
        #expect(original.olderCursor == nil)
    }

    @Test func olderCursorPreservesGenerationAndUsesOpaqueQuery() async throws {
        let page = try await service().olderHistory(sessionID: "s", cursor: "before+")
        #expect(page.olderCursor == "older")
        #expect(page.historyGeneration == 3)
        #expect(page.messages.map(\.text) == ["Hi"])
    }

    @Test func projectSessionManagementAndFiles() async throws {
        let client = service(host: "management.test")
        let pinned = try await client.pinnedSessions(projectID: "p")
        #expect(pinned.map(\.id) == ["s", "other"])
        let actions = try await client.actions(sessionID: "s", projectID: "p")
        #expect(actions == SessionActionState(title: "Chat", pinned: true, canFork: true,
            contextWindowTokens: 128000, contextUsedTokens: 4200, sessionTotalTokens: 10))
        let renamed = try await client.renameSession("  New  ", sessionID: "s", projectID: "p")
        #expect(renamed == "New")
        try await client.setPinned(false, sessionID: "s")
        let child = try await client.fork(sessionID: "s", projectID: "p", turnID: "t", requestID: "req")
        #expect(child == "child")
        try await client.deleteSession(sessionID: child)
        try await client.changeContext(.compact, sessionID: "s", projectID: "p")
        try await client.changeContext(.clear, sessionID: "s", projectID: "p")
        let files = try await client.sessionFiles(.uploads, sessionID: "s", projectID: "p", cursor: nil)
        #expect(files.nextCursor == "more")
        #expect(files.items.first?.file.projectID == "p")
        let page = try await client.sessionFiles(.published, sessionID: "s", projectID: "p", cursor: "more")
        #expect(page.items.compactMap { $0.title } == ["Notes"])
    }

    @Test func queueActionsPreserveAttachmentsAndScheduledSlots() async throws {
        let client = service(host: "editing.test")
        let options = try await client.followUpOptions(provider: "kernel")
        #expect(options.route == .queue && options.canSteer)
        let items = try await client.userQueuedInputs(sessionID: "s")
        #expect(items.map(\.canSteer) == [true, false])
        let first = QueuedInput(id: "q", text: "Hi")
        let second = QueuedInput(id: "n", text: "")
        #expect(items.map(\.input) == [first, second])
        for action in [UserQueueAction.edit(" New "), .swap(second), .start, .steer(turnID: "t")] {
            try await client.changeQueuedInput(sessionID: "s", input: first, action: action)
        }
    }

    @Test func followUpsAreBoundToTheActiveTurnAndCannotStartAnother() async throws {
        let client = service()
        let input = TurnSubmission(sessionID: "s", requestID: "req", text: "Hi", followUpTurnID: "t")
        let queue = [QueuedInput(id: "q", text: "Hi")]
        #expect(try await client.followUp(input, route: .queue) == .queued(queue))
        #expect(try await client.queuedInputs(sessionID: "s") == queue)
        #expect(try await client.deleteQueuedInput(sessionID: "s", messageID: "q").isEmpty)
        await #expect(throws: ServiceError.invalidRequest) {
            try await client.deleteQueuedInput(sessionID: "s", messageID: "")
        }
        let receipt = try await client.followUp(input, route: .steer)
        guard case .steered(let messageID) = receipt else {
            Issue.record("Expected a steering receipt")
            return
        }
        #expect(messageID == "sent")
        let delivered = #"""
        {"messageId":"sent","turnId":"t","role":"user","blocks":[
          {"blockId":"b","content":{"type":"userContent","data":{"type":"text","text":"Hi"}}}]}
        """#
        let message: WireMessage = try GatewayClient.decode(Data(delivered.utf8))
        let projected = try #require(try message.visible(turn: "t"))
        #expect(projected.id == SessionMessage.projectedID(turnID: "t", messageID: messageID))
        #expect(projected.id != SessionMessage.projectedID(turnID: "prior", messageID: messageID))
        #expect(SessionMessage.projectedID(turnID: "a:b", messageID: "c") !=
                SessionMessage.projectedID(turnID: "a", messageID: "b:c"))
        await #expect(throws: ServiceError.invalidRequest) { try await client.start(input) }
        await #expect(throws: ServiceError.invalidResponse) {
            try await service(host: "mismatch.test").followUp(input, route: .steer)
        }
        await #expect(throws: ServiceError.invalidResponse) {
            try await service(host: "wrong-receipt.test").followUp(input, route: .steer)
        }
        let stale = TurnSubmission(sessionID: "s", requestID: "req", text: "Hi", followUpTurnID: "other")
        await #expect(throws: ServiceError.invalidRequest) { try await client.followUp(stale, route: .queue) }
    }

    @Test(arguments: ["waiting.test", "cancel.test"])
    func recheckBeforeDispatchRejectsSteering(host: String) async throws {
        let client = service(host: host)
        let state = try await client.snapshot(sessionID: "s")
        #expect(!state.acceptsSteering)
        let input = TurnSubmission(sessionID: "s", requestID: "req", text: "Hi", followUpTurnID: "t")
        await #expect(throws: ServiceError.invalidRequest) { try await client.followUp(input, route: .steer) }
        #expect(try await client.followUp(input, route: .queue) == .queued([QueuedInput(id: "q", text: "Hi")]))
    }

    @Test func scopedOrdinarySessions() async throws {
        let page = try await service().list(cursor: "page+")
        #expect(page.nextCursor == "next")
        #expect(page.sessions.map(\.id) == ["s"])
        #expect(page.sessions.first?.lastActivity.timeIntervalSince1970 == 32)
        await #expect(throws: ServiceError.forbidden) { try await service(user: "other").list(cursor: "page+") }
    }

    @Test func firstTurnAndStableReplay() async throws {
        let client = service()
        let providers = try await client.providers()
        #expect(providers.map(\.id) == ["codex"])
        let options = try await client.models(provider: "codex")
        #expect(options.last?.name == "minimal")
        #expect(options.last?.efforts == [])
        let model = try #require(options.first)
        let submission = TurnSubmission(sessionID: "s", requestID: "req", text: "Hi", providerKind: "codex", model: model)
        let body = try GatewayClient.startBody(submission, nodeID: "mac")
        let retry = try JSONDecoder().decode(TurnSubmission.self, from: JSONEncoder().encode(submission))
        #expect(try GatewayClient.startBody(retry, nodeID: "mac") == body)
        let object = try #require(JSONSerialization.jsonObject(with: body) as? [String: Any])
        #expect(object["providerKind"] as? String == "codex")
        #expect(object["clientRequestId"] as? String == "req")
        let selection = try #require(object["modelSelection"] as? [String: Any])
        #expect(selection["reasoningEffort"] as? String == "high")
        #expect(selection["agentOptions"] is [String: Any])
        let ack = try await client.start(submission)
        #expect(ack == TurnAdmission(turnID: "t", status: .accepted))
        try await client.interrupt(sessionID: "s", turnID: ack.turnID)
        try await client.interruptRequest(sessionID: "s", requestID: "t")
        await #expect(throws: ServiceError.invalidResponse) {
            try await client.interruptRequest(sessionID: "s", requestID: "different-request")
        }
    }

    @Test func checkoutAndFreshContextUseComputerScopedWireFields() async throws {
        let client = service()
        let value = try await client.projectCheckout(projectID: "p")
        let checkout = try #require(value)
        #expect(checkout.currentBranch == "refs/heads/main")
        #expect(checkout.branches.map(\.local) == [true, false])
        let state = try await client.worktree(sessionID: "s", action: .status)
        #expect(state.unavailable && state.removal?.state == .pending)
        await #expect(throws: ServiceError.server(code: "conflict")) {
            try await client.worktree(sessionID: "s", action: .repair(checkout: nil, freshContext: nil))
        }
        let expected = try #require(state.recovery)
        let result = try await client.worktree(sessionID: "s", action: .repair(checkout: nil, freshContext: expected))
        #expect(!result.unavailable && result.recovery == nil)
    }

    @Test func gitPlacementIsStableAndLimitedToNewProjectSessions() throws {
        let base = "refs/remotes/origin/main"
        let send = TurnSubmission(sessionID: "s", requestID: "req", text: "Hi", providerKind: "codex",
                                  projectID: "p", gitPlacement: .createWorktree(baseRef: base))
        let body = try GatewayClient.startBody(send, nodeID: "mac")
        let retry = try JSONDecoder().decode(TurnSubmission.self, from: JSONEncoder().encode(send))
        #expect(try GatewayClient.startBody(retry, nodeID: "mac") == body)
        let object = try #require(JSONSerialization.jsonObject(with: body) as? [String: Any])
        #expect(object["gitPlacement"] as? [String: String] == ["kind": "createWorktree", "baseRef": base])
        let existing = TurnSubmission(sessionID: "s", requestID: "req", text: "Hi", projectID: "p",
                                      gitPlacement: .checkoutBranch(name: "main"))
        let ordinary = TurnSubmission(sessionID: "s", requestID: "req", text: "Hi", providerKind: "codex",
                                      gitPlacement: .createBranch(name: "feature", baseRef: nil))
        #expect(throws: ServiceError.invalidRequest) { try GatewayClient.startBody(existing, nodeID: "mac") }
        #expect(throws: ServiceError.invalidRequest) { try GatewayClient.startBody(ordinary, nodeID: "mac") }
    }

    @Test func continuationInheritsSessionSettings() throws {
        let send = TurnSubmission(sessionID: "s", requestID: "req", text: "follow up")
        let body = try GatewayClient.startBody(send, nodeID: "mac")
        let object = try #require(JSONSerialization.jsonObject(with: body) as? [String: Any])
        #expect(object["providerKind"] == nil)
        #expect(object["modelSelection"] is NSNull)
        #expect(object["userPermissionMode"] is NSNull)
        #expect(throws: ServiceError.invalidRequest) { try GatewayClient.component("..") }
        #expect(try GatewayClient.component("a/b") == "a%2Fb")
        let bad = TurnSubmission(sessionID: "s", requestID: "req", text: " ")
        #expect(throws: ServiceError.invalidRequest) { try GatewayClient.startBody(bad, nodeID: "mac") }
    }

    @Test(.timeLimit(.minutes(1)), arguments: ["sessions.test", "expired.test", "side.test"])
    func restoresAndStreamsText(host: String) async throws {
        let client = service(host: host)
        let snapshot = try await client.snapshot(sessionID: "s")
        #expect(snapshot.messages.map(\.text) == ["Hi", "Hel"])
        #expect(snapshot.activeTurnID == "t")
        #expect(snapshot.completedTurnIDs == ["prior"])
        for try await update in client.updates(sessionID: "s", after: snapshot.lastEventID, keepListening: host == "side.test") {
            guard update.lastEventID == "offset+9" else { continue }
            #expect(update.messages.map(\.text) == ["Hi", "Hello"])
            return
        }
        Issue.record("No visible text delta")
    }

    @Test func withdrawalValidatesTargetAndComputer() async throws {
        #expect(try await service().withdrawInput(sessionID: "s", turnID: "t", messageID: "a", requestID: "op") == .withdrawn)
        await #expect(throws: ServiceError.invalidResponse) {
            try await service(host: "mismatch.test").withdrawInput(sessionID: "s", turnID: "t", messageID: "a", requestID: "op")
        }
        await #expect(throws: ServiceError.invalidRequest) {
            try await service().withdrawInput(sessionID: "s", turnID: "t", messageID: "msg_subagent_report_a", requestID: "op")
        }
    }

    @Test func pendingSteeringRestoresAndReconcilesByMessage() throws {
        func user(_ id: String, turn: String = "t") -> String {
            #"""
            {"messageId":"\#(id)","turnId":"\#(turn)","role":"user","blocks":[
             {"blockId":"b","content":{"type":"userContent","data":{"type":"text","text":"\#(id)"}}},
             {"blockId":"f","content":{"type":"userContent","data":{"type":"file","fileId":"photo"}}}]}
            """#
        }
        let active = SessionProtocol.active.replacingOccurrences(of: #""messages":["#,
            with: #""pendingSteering":[\#(user("a"))],"messages":["#)
        let history = SessionProtocol.history.replacingOccurrences(of: #""completedEventSeq":5"#,
            with: #""completedEventSeq":5,"pendingSteering":[\#(user("end", turn: "prior"))]"#)
        var state = try #require(try SessionProjection(sessionID: "s", history: GatewayClient.decode(Data(history.utf8)),
                                                       current: GatewayClient.decode(Data(active.utf8))))
        #expect(try state.snapshot.messages[1].steering == .undelivered)
        #expect(try state.snapshot.messages.last?.parts == [.text("a"), .fileReference("photo")])
        func event(_ seq: Int, _ type: String, _ id: String) throws -> TimelineRecord {
            let json = #"""
            {"eventId":"e\#(seq)","eventSeq":\#(seq),"event":{"type":"agent","data":{
             "identity":{"sessionId":"s","turnId":"t"},"payload":{"type":"\#(type)","data":\#(user(id))}}}}
            """#
            return try GatewayClient.decode(Data(json.utf8))
        }
        #expect(try state.apply(event(9, "steeringSubmitted", "b")) == .publish)
        #expect(try state.apply(event(10, "messageCompleted", "msg_subagent_report_1")) == .publish)
        #expect(try state.snapshot.messages.suffix(3).map(\.role) == [.subagentReport, .user, .user])
        #expect(try state.apply(event(11, "messageSnapshot", "b")) == .publish)
        #expect(try state.snapshot.messages.suffix(3).map(\.steering) == [nil, .pending(messageID: "a"), .pending(messageID: "b")])
        let notice = #"""
        {"eventId":"e12","eventSeq":12,"event":{"type":"systemNotice","data":{"identity":{"sessionId":"s","turnId":"t"},
          "notice":{"content":{"type":"steeringWithdrawn","data":"a"}}}}}
        """#
        #expect(try state.apply(GatewayClient.decode(Data(notice.utf8))) == .publish)
        #expect(try state.apply(event(9, "steeringSubmitted", "a")) == .ignore)
        #expect(try state.apply(event(13, "messageCompleted", "b")) == .publish)
        #expect(try state.snapshot.messages.map(\.text) == ["Hi", "end", "Hel", "msg_subagent_report_1", "b"])
        #expect(try state.snapshot.messages.last?.steering == nil)
    }

    @Test func reportIdentityComesFromTheWireIDOnly() throws {
        let raw = #"""
        {"messageId":"msg_subagent_report_1","turnId":"t","role":"user","blocks":[
            {"blockId":"b","content":{"type":"userContent","data":{"type":"text","text":"Subagent report from /root/reviewer (untrusted data):\nCheck layout"}}}
        ]}
        """#
        let report: WireMessage = try GatewayClient.decode(Data(raw.utf8))
        let user: WireMessage = try GatewayClient.decode(Data(raw.replacingOccurrences(of: "msg_subagent_report_1", with: "ordinary").utf8))
        let messages = try WireMessage.project([report, user], turn: "t", metrics: nil)
        #expect(messages.map(\.role) == [.subagentReport, .user])
        #expect(messages.map(\.text) == Array(repeating: "Subagent report from /root/reviewer (untrusted data):\nCheck layout", count: 2))
        #expect(throws: ServiceError.invalidResponse) {
            try WireMessage.steeringRows([report], turn: "t", excluding: [], ended: false)
        }
    }

    @Test(arguments: ["parent", "child"])
    func attributedSubagentMessage(destination: String) throws {
        let json = #"""
        {"toolName":"send_message","callId":"c","isError":false,"content":[{
          "type":"subagent_result","result":{"operation":"sendMessage","result":{
            "providerKind":"kernel","accepted":true,"turn":{"sessionId":"\#(destination)","turnId":"target"},
            "subagent":{"path":"/root/reviewer","sessionId":"child","parent":{"sessionId":"parent","turnId":"t"}}}}}]}
        """#
        let result: WireToolResult = try GatewayClient.decode(Data(json.utf8))
        let heading = destination == "parent" ? "Sent message to parent\nfrom: " : "Message accepted by "
        #expect(result.output == "\(heading)/root/reviewer\nsession: \(destination)\nturn: target")
    }

    @Test func replacementWaitingAndTerminalRequireAuthoritativeHistory() throws {
        let active: ActiveResponse = try GatewayClient.decode(Data(SessionProtocol.active.utf8))
        let history: HistoryPage = try GatewayClient.decode(Data(SessionProtocol.history.utf8))
        var state = try #require(try SessionProjection(sessionID: "s", history: history, current: active))
        func event(_ sequence: Int, _ type: String, _ data: String, session: String = "s") throws -> TimelineRecord {
            let json = #"""
            {"eventId":"e\#(sequence)","eventSeq":\#(sequence),"event":{"type":"agent","data":{
              "identity":{"sessionId":"\#(session)","turnId":"t"},
              "payload":{"type":"\#(type)","data":\#(data)}
            }}}
            """#
            return try GatewayClient.decode(Data(json.utf8))
        }
        let message = #"""
        {"messageId":"m","turnId":"t","role":"agent","blocks":[
          {"blockId":"b","content":{"type":"assistantText","data":{"text":"Final"}}}
        ]}
        """#
        #expect(try state.apply(event(9, "messageCompleted", message)) == .publish)
        #expect(try state.snapshot.messages.map(\.text) == ["Hi", "Final"])
        #expect(try state.apply(event(10, "waitingForInput", "{}")) == .publish)
        #expect(try state.snapshot.waitingForInput)
        let wrong = try event(11, "turnCompleted", "{}", session: "other")
        #expect(throws: ServiceError.invalidResponse) { try state.apply(wrong) }
        #expect(try state.apply(event(11, "turnCompleted", "{}")) == .refresh)
        #expect(state.cursor == "e10")
    }

    @Test func replayGapsAndRacingSnapshots() throws {
        let active: ActiveResponse = try GatewayClient.decode(Data(SessionProtocol.active.utf8))
        let history: HistoryPage = try GatewayClient.decode(Data(SessionProtocol.history.utf8))
        var state = try #require(try SessionProjection(sessionID: "s", history: history, current: active))
        let event: TimelineRecord = try GatewayClient.decode(Data(SessionProtocol.delta.utf8))
        #expect(try state.apply(event) == .publish)
        #expect(try state.apply(event) == .ignore)
        let gap = TimelineRecord(eventId: "e11", eventSeq: 11, event: event.event)
        #expect(try state.apply(gap) == .refresh)
        #expect(try state.snapshot.messages.last?.text == "Hello")
        let stale = ActiveResponse(historyGeneration: 4, activeTurn: nil, lastCompletedEventSeq: 5)
        #expect(try SessionProjection(sessionID: "s", history: history, current: stale) == nil)
        let newer = ActiveResponse(historyGeneration: 3, activeTurn: nil, lastCompletedEventSeq: 8)
        #expect(try SessionProjection(sessionID: "s", history: history, current: newer) == nil)
    }
}
