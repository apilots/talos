import Foundation
import TalosModels
@testable import TalosSDK
import Testing

private final class TeamProtocol: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    private func reject() { client?.urlProtocol(self, didFailWithError: URLError(.badURL)) }

    override func startLoading() {
        guard let url = request.url, request.value(forHTTPHeaderField: "x-talos-computer") == "mac",
              request.value(forHTTPHeaderField: "Authorization") == "Bearer fixture" else { return reject() }
        var body: [String: Any] = [:]
        if let stream = request.httpBody.map(InputStream.init(data:)) ?? request.httpBodyStream {
            stream.open()
            defer { stream.close() }
            guard let object = try? JSONSerialization.jsonObject(with: stream) as? [String: Any] else { return reject() }
            body = object
        }
        let node = url.host == "foreign.invalid" ? "other" : "mac"
        let team = #"{"teamId":"research","name":"Research","nodeId":"\#(node)","isDefault":false,"createdAt":1,"updatedAt":2}"#
        let ref = #"{"nodeId":"\#(node)","agentId":"a"}"#
        let definition = #"""
        {"agentId":"a","name":"Ada","conversationSessionId":"s","enabled":true,"providerKind":"kernel",
         "description":"Review","definitionRevision":8,"system":false}
        """#
        let summary = #"""
        {"agentRef":\#(ref),"name":"Ada","teamId":"research","role":"leader","conversationSessionId":"s",
         "enabled":true,"providerKind":"kernel","definitionRevision":8,"system":false,"available":true,
         "metadata":{"agentRef":\#(ref),"avatar":{"type":"preset","shape":"orbit","color":"blue","material":"jelly"},
         "metadataRevision":4,"createdAt":1,"updatedAt":2}}
        """#
        let info = #"{"summary":\#(summary),"definition":\#(definition)}"#
        let session = #"""
        {"id":"s","userId":"u","nodeId":"\#(node)","title":"Review","createdAt":1,"lastActivity":2,
         "messageCount":1,"providerKind":"kernel","sessionKind":"work","boundAgentId":"a","hasActiveTurn":false,
         "sourceProvider":"sdk","sourceType":"http","modelSelection":{"modelRef":{"provider":"engine","id":"m"}}}
        """#
        let payload: String
        var code = 200
        switch (request.httpMethod, url.path) {
        case ("GET", "/v1/agent-teams") where url.query == "nodeId=mac":
            payload = #"{"data":[\#(team)]}"#
        case ("POST", "/v1/agent-teams"):
            guard body["teamId"] as? String == "research", body["nodeId"] as? String == "mac",
                  body["name"] as? String == "Research" else { return reject() }
            payload = team
        case ("GET", "/v1/agents") where url.query == "limit=100&nodeId=mac":
            let unassigned = summary.replacingOccurrences(of: #""teamId":"research","role":"leader","#, with: "")
            payload = #"{"data":[\#(unassigned),\#(summary)],"nextCursor":null}"#
        case ("GET", "/v1/agents") where url.query == "limit=100&nodeId=mac&teamId=research":
            payload = #"{"data":[\#(summary)],"nextCursor":null}"#
        case ("GET", "/v1/agents/a") where url.query == "nodeId=mac":
            if url.host == "reserved.invalid" {
                payload = info.replacingOccurrences(of: #""metadataRevision":4"#,
                    with: #""metadataRevision":4,"modelSelection":{"modelRef":{"provider":"engine","id":"vision"}}"#)
            } else {
                payload = info
            }
        case ("POST", "/v1/agents"):
            guard body["teamId"] as? String == "research", body["providerKind"] as? String == "kernel",
                  body["modelSelection"] is NSNull, (body["agentRef"] as? [String: String])?["agentId"] == "a"
            else { return reject() }
            payload = info
        case ("PUT", "/v1/agents/a"):
            guard body["expectedDefinitionRevision"] as? Int == 8, body["expectedMetadataRevision"] as? Int == 4,
                  (body["avatar"] as? [String: String])?["material"] == "jelly",
                  body["providerKind"] == nil else { return reject() }
            if url.host == "stale.invalid" { code = 409 }
            payload = info
        case ("DELETE", "/v1/agents/a"):
            guard body["expectedDefinitionRevision"] as? Int == 8 else { return reject() }
            payload = #"{"agentRef":\#(ref)}"#
        case ("GET", "/v1/models") where url.query == "agentId=a&nodeId=mac" &&
            ["reserved.invalid", "text.invalid"].contains(url.host):
            payload = #"""
            {"models":[{"id":"m","provider":"engine","input":["text"]},
                       {"id":"vision","provider":"engine","input":["text","image"]}],
             "defaultModelSelection":{"modelRef":{"provider":"engine","id":"m"}}}
            """#
        case ("GET", "/v1/files/photo"):
            payload = #"""
            {"file":{"fileId":"photo","scope":{"type":"personal"},"originalFilename":"Image.png","mimeType":"image/png",
             "sizeBytes":3,"tags":[],"metadata":{},"createdAt":1,"updatedAt":1}}
            """#
        case ("POST", "/v1/turns/start"):
            guard body["sessionId"] as? String == "s", body["nodeId"] as? String == "mac",
                  body["providerKind"] == nil, body["projectId"] == nil, body["modelSelection"] is NSNull,
                  body["userPermissionMode"] is NSNull, request.value(forHTTPHeaderField: "idempotency-key") == "first",
                  (body["input"] as? [String: [[String: String]]])?["content"] == [["type": "file", "fileId": "photo"]]
            else { return reject() }
            payload = #"{"sessionId":"s","turnId":"image","status":"accepted"}"#
        case ("GET", "/v1/models") where url.query == "agentId=a&nodeId=mac":
            payload = #"{"models":[{"id":"m","provider":"engine"}],"defaultModelSelection":{"modelRef":{"provider":"engine","id":"m"}}}"#
        case ("POST", "/v1/agents/a/handoff"), ("POST", "/v1/agents/a/move-team"):
            let peer = summary.replacingOccurrences(of: #""agentId":"a""#, with: #""agentId":"b""#)
            guard body["expectedSuccessorRevision"] as? Int == 5, body["successorAgentId"] as? String == "b"
            else { return reject() }
            let previous = summary.replacingOccurrences(of: "leader", with: "member")
            if url.path.hasSuffix("/handoff") {
                guard body["expectedLeaderRevision"] as? Int == 4 else { return reject() }
                payload = #"{"teamId":"research","previousLeader":\#(previous),"newLeader":\#(peer)}"#
            } else {
                guard body["expectedMetadataRevision"] as? Int == 4, body["targetTeamId"] as? String == "review"
                else { return reject() }
                let moved = previous.replacingOccurrences(of: "research", with: "review")
                payload = #"{"agent":\#(moved),"newSourceLeader":\#(peer)}"#
            }
        case ("POST", "/v1/agents/a/send"):
            guard body["clientRequestId"] as? String == "r", body["text"] as? String == "Hello" else { return reject() }
            payload = #"{"turnId":"t","sessionId":"s","requestId":"r","status":"accepted","messageId":"prompt"}"#
        case ("GET", "/v1/sessions") where url.query == "boundAgentId=a&kind=work&limit=20&nodeId=mac":
            payload = #"{"sessions":[\#(session)]}"#
        case ("GET", "/v1/sessions/s"), ("GET", "/v1/sessions/other"):
            code = ["reserved.invalid", "text.invalid", "foreign.invalid"].contains(url.host) ? 404 : 403
            payload = "{}"
        case ("GET", "/v1/sessions/primary"):
            let primary = session.replacingOccurrences(of: #""id":"s""#, with: #""id":"primary""#)
                .replacingOccurrences(of: #""sessionKind":"work""#, with: #""sessionKind":"primary""#)
            payload = #"{"session":\#(primary)}"#
        case ("GET", "/v1/sessions/primary/active-turn"):
            payload = #"{"activeTurn":null,"lastCompletedEventSeq":0}"#
        case ("GET", "/v1/sessions/s/active-turn"):
            payload = #"""
            {"activeTurn":{"identity":{"sessionId":"s","turnId":"t"},"state":"waitingForInput","messages":[],
            "notices":[],"lastEventId":"e","lastEventSeq":5,"pendingInput":{"type":"userAction","action":{
            "actionId":"action","callId":"call","state":"pending","params":{"type":"question",
            "params":{"question":"Proceed?","header":"Confirm","options":[]}}}}},"lastCompletedEventSeq":2}
            """#
        case ("POST", "/v1/sessions/s/activity"):
            switch body["type"] as? String {
            case "delegations":
                payload = #"{"type":"delegations","completedIds":["earlier"],"items":[{"agentId":"peer","id":"d","queued":false,"requestId":"r","waitingSessionIds":["w"]}]}"#
            case "cancelDelegation" where body["id"] as? String == "d":
                payload = #"{"type":"delegations","completedIds":["sibling"],"items":[]}"#
            case "exchange" where body["requestId"] as? String == "r":
                payload = #"{"type":"exchange","items":[{"sender":"a","recipient":"peer","text":"Review"}]}"#
            default: return reject()
            }
        default: return reject()
        }
        let response = HTTPURLResponse(url: url, statusCode: code, httpVersion: nil,
                                       headerFields: ["Content-Type": "application/json"])!
        let envelope = code == 404 ? #"{"status":"error","error":{"code":"sessionNotFound","message":"Missing","localization":null}}"# :
            code == 200 ? #"{"status":"success","data":\#(payload)}"# : #"{"status":"error","error":{"code":"conflict"}}"#
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(envelope.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }
}

struct AgentTeamsTests {
    private func gateway(_ host: String = "teams.invalid", user: String = "u") -> GatewayClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [TeamProtocol.self]
        let http = HTTPClient(origin: URL(string: "https://" + host)!, configuration: config)
        return GatewayClient(http: http, token: "fixture", userID: user, nodeID: "mac")
    }

    @Test func reservedPrimaryInheritsMemberSelectionAndAcceptsImageOnlyFirstContact() async throws {
        let service = gateway("reserved.invalid")
        let file = try await service.attachment(fileID: "photo", projectID: nil)
        let request = TurnSubmission(sessionID: "s", requestID: "first", text: "", attachments: [file])
        let preferences = try await service.agentPreferences(sessionID: "s", provider: "kernel", agentID: "a")
        #expect(preferences.selected.modelID == "vision")
        #expect(preferences.models.isEmpty)
        #expect(preferences.selected.supports(file))
        let admission = try await service.sendAgentFiles(request, provider: "kernel", agentID: "a")
        #expect(admission.turnID == "image")
        await #expect(throws: ServiceError.invalidRequest) {
            try await self.gateway("text.invalid").sendAgentFiles(request, provider: "kernel", agentID: "a")
        }
        await #expect(throws: ServiceError.forbidden) {
            try await self.gateway("foreign.invalid").sendAgentFiles(request, provider: "kernel", agentID: "a")
        }
        await #expect(throws: ServiceError.forbidden) {
            try await service.agentPreferences(sessionID: "other", provider: "kernel", agentID: "a")
        }
        await #expect(throws: ServiceError.forbidden) {
            try await service.agentPreferences(sessionID: "s", provider: "codex", agentID: "a")
        }
        await #expect(throws: ServiceError.server(code: "sessionNotFound")) {
            try await service.sessionPreferences(sessionID: "s", provider: "kernel")
        }
    }

    @Test func teamAndMemberLifecycle() async throws {
        let service = gateway()
        let team = try await service.createAgentTeam(name: " Research ", teamID: "research")
        #expect(try await service.agentTeams() == [team])
        var draft = AgentDraft(agentID: "a", name: "Ada", description: "Review")
        let member = try await service.createAgent(teamID: team.id, draft: draft)
        #expect(member.isLeader && member.metadataRevision == 4)
        #expect(member.avatar == .preset(shape: "orbit", color: "blue", material: "jelly"))
        draft.avatar = try #require(member.avatar)
        #expect(try await service.agentMembers(teamID: team.id).first?.id == member.id)
        #expect(try await service.agentMember(agentID: "a") == member)
        #expect(try await service.updateAgent(member, draft: draft) == member)
        await #expect(throws: ServiceError.server(code: "conflict")) {
            try await gateway("stale.invalid").updateAgent(member, draft: draft)
        }
        await #expect(throws: ServiceError.forbidden) { try await gateway(user: "other").deleteAgent(member) }
        try await service.deleteAgent(member)
    }

    @Test func transferUsesBothRevisionsAndTheBoundModelCatalog() async throws {
        let service = gateway()
        let members = try await service.agentMembers(teamID: nil)
        #expect(members.count == 1)
        let leader = try #require(members.first)
        let peer = AgentMember(id: "b", nodeID: "mac", userID: "u", name: "Peer", teamID: "research",
                               isLeader: false, providerKind: "kernel", enabled: true, available: true,
                               system: false, metadataRevision: 5)
        let catalog = try await service.agentCatalog(agentID: leader.id)
        #expect(catalog.choices.first?.model.modelID == "m")
        try await service.handoffAgent(leader, successor: peer)
        try await service.moveAgent(leader, teamID: "review", successor: peer)
        await #expect(throws: ServiceError.invalidRequest) { try await service.handoffAgent(leader, successor: leader) }
    }

    @Test func workAndExchangeStayOnTheirOwner() async throws {
        let service = gateway()
        let admission = try await service.sendAgent(agentID: "a", text: "Hello", requestID: "r")
        #expect(admission.turn.status == .accepted)
        #expect(admission.turn.messageID == "prompt")
        let page = try await service.agentWork(agentID: "a", cursor: nil)
        #expect(try await service.agentWorkOwner(sessionID: "s") == "a")
        await #expect(throws: ServiceError.forbidden) { try await gateway(user: "other").agentWorkOwner(sessionID: "s") }
        #expect(try await service.agentWorkSession(agentID: "a", sessionID: "s") == page.sessions.first)
        await #expect(throws: ServiceError.forbidden) { try await service.agentWorkSession(agentID: "a", sessionID: "missing") }
        let state = try await service.agentWorkSnapshot(sessionID: "s")
        #expect(state.messages.isEmpty && state.waitingForInput && !state.acceptsSteering)
        #expect(state.pendingAction?.actionID == "action")
        #expect(try await service.verifyAgentSession(agentID: "a", sessionID: "primary")?.id == "primary")
        await #expect(throws: ServiceError.forbidden) { try await service.verifyAgentSession(agentID: "a", sessionID: "s") }
        await #expect(throws: ServiceError.forbidden) { try await service.verifyAgentSession(agentID: "b", sessionID: "s") }
        await #expect(throws: ServiceError.forbidden) { try await gateway("foreign.invalid").agentWork(agentID: "a", cursor: nil) }
        let snapshot = try await service.agentDelegationSnapshot(sessionID: "s")
        #expect(snapshot.completedIDs == ["earlier"])
        let tasks = try await service.agentDelegations(sessionID: "s")
        #expect(tasks == snapshot.items)
        #expect(tasks.first?.waitingSessionIDs == ["w"])
        #expect(try await service.agentExchange(sessionID: "s", requestID: "r").first?.recipient == "peer")
        let cancelled = try await service.cancelDelegationSnapshot(sessionID: "s", id: "d")
        #expect(cancelled == AgentDelegationSnapshot(items: [], completedIDs: ["sibling"]))
        #expect(try await service.cancelDelegation(sessionID: "s", id: "d").isEmpty)
        await #expect(throws: ServiceError.forbidden) { try await gateway("foreign.invalid").agentTeams() }
        await #expect(throws: ServiceError.forbidden) { try await gateway("foreign.invalid").agentMembers(teamID: "research") }
    }

    @Test(arguments: ["UPPER", "unsafe/path", "", String(repeating: "a", count: 129)])
    func invalidAgentIDsAreRejectedLocally(_ id: String) async {
        await #expect(throws: ServiceError.invalidRequest) {
            try await gateway().createAgent(teamID: "research", draft: .init(agentID: id, name: "Ada"))
        }
    }

    @Test func primaryOutcomesMatchSharedCases() throws {
        let file = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../../../contracts/primary-outcomes.json").standardizedFileURL
        let cases = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: file)) as? [[String: Any]])
        let identity = ["sessionId": "s", "turnId": "t"]
        for item in cases {
            var notices: [[String: Any]] = []
            if let data = item["notice"] as? [String: Any] {
                let content: [String: Any] = ["type": "primaryOutcome", "data": data]
                let event: [String: Any] = ["identity": identity, "notice": ["content": content]]
                notices.append(["eventId": "e", "event": ["type": "systemNotice", "data": event]])
            }
            let status = try #require(item["status"] as? String)
            let turn: [String: Any] = ["identity": identity, "completedEventSeq": 2, "completedAt": 123,
                "result": ["status": status, "result": ["messages": []]], "notices": notices]
            let page: HistoryPage = try GatewayClient.decode(JSONSerialization.data(withJSONObject: ["data": [turn]]))
            let active = ActiveResponse(historyGeneration: nil, activeTurn: nil, lastCompletedEventSeq: 2)
            let projection = try #require(try SessionProjection(sessionID: "s", history: page, current: active))
            let expected = try #require(item["expected"] as? String)
            let snapshot = try projection.snapshot
            #expect(snapshot.agentReceipts.first?.text == (item["publicText"] as? String))
            let result = snapshot.primaryCompletion
            #expect(result == (expected == "quiet" ? nil : PrimaryCompletion(
                turnID: "t", occurredAt: Date(timeIntervalSince1970: 123), failed: expected == "failed")))
        }
    }

    @Test func missingRecipientsDoNotBreakHistoryOrInventContacts() throws {
        let raw = #"""
        {"data":[{"identity":{"sessionId":"s","turnId":"t"},"completedEventSeq":2,
        "result":{"status":"completed","result":{"messages":[]}},"notices":[
        {"eventId":"ignore","event":{"type":"agent","data":{}}},
        {"eventId":"e","event":{"type":"systemNotice","data":{"identity":{"sessionId":"s","turnId":"t"},
        "notice":{"content":{"type":"primaryOutcome","data":{"kind":"reply","text":"@peer"}}}}}}]}]}
        """#
        let page: HistoryPage = try GatewayClient.decode(Data(raw.utf8))
        let active = ActiveResponse(historyGeneration: nil, activeTurn: nil, lastCompletedEventSeq: 2)
        let projection = try #require(try SessionProjection(sessionID: "s", history: page, current: active))
        let receipts = try projection.snapshot.agentReceipts
        #expect(receipts.count == 1)
        #expect(receipts.first?.agentIDs == [])
        #expect(receipts.first?.requestID == "")
        #expect(receipts.first?.text == "@peer")
    }

    @Test func primaryFailuresExposeOnlyKnownReasons() throws {
        func snapshot(_ error: String, notice: Bool = false, direct: Bool = false,
                      additionalNotice: String = "null") throws -> SessionSnapshot {
            let failure = direct ? error : notice ? "null" : #"{"error":\#(error)}"#
            let raw = #"""
            {"data":[{"identity":{"sessionId":"s","turnId":"t"},"completedEventSeq":2,
            "result":{"status":"failed","result":{"messages":[],"failure":\#(failure)}},"notices":[
            {"eventId":"e","event":{"type":"systemNotice","data":{"identity":{"sessionId":"s","turnId":"t"},
            "notice":{"content":{"type":"primaryOutcome","data":{"kind":"failed","error":\#(notice ? error : additionalNotice)}}}}}}]}]}
            """#
            let page: HistoryPage = try GatewayClient.decode(Data(raw.utf8))
            let active = ActiveResponse(historyGeneration: nil, activeTurn: nil, lastCompletedEventSeq: 2)
            let projection = try #require(try SessionProjection(sessionID: "s", history: page, current: active))
            return try projection.snapshot
        }
        let missing = #"{"code":"invalidRequest","message":"The Agent ended without a decision."}"#
        let invalid = #"{"code":"invalidRequest","message":"The Agent could not complete this request due to an invalid decision."}"#
        let writer = #"{"code":"conflict","message":"ignored","localization":{"type":"codexThreadActiveWriter"}}"#
        #expect(try snapshot(writer, direct: true).turnFailures["t"] == .codexThreadActiveWriter)
        #expect(try snapshot(writer).turnFailures["t"] == .codexThreadActiveWriter)
        let mismatchedCode = writer.replacingOccurrences(of: "conflict", with: "invalidRequest")
        #expect(try snapshot(mismatchedCode).turnFailures["t"] == .invalidRequest)
        let acp = #""ACP Agent operation failed""#
        #expect(try snapshot(acp, additionalNotice: missing).turnFailures["t"] == .acpOperation)
        #expect(try snapshot(acp, direct: true).turnFailures["t"] == .acpOperation)
        #expect(try snapshot(acp).turnFailures["t"] == .acpOperation)
        #expect(try snapshot(#"{"code":"invalidRequest","message":"ACP Agent operation failed"}"#).turnFailures["t"] == .acpOperation)
        #expect(try snapshot(#"{"message":"ACP Agent authentication required"}"#).turnFailures["t"] == .authentication)
        #expect(try snapshot(missing).turnFailures["t"] == .missingDecision)
        #expect(try snapshot(invalid, notice: true).turnFailures["t"] == .invalidDecision)
        #expect(try snapshot(#"{"code":"providerUnavailable"}"#).turnFailures["t"] == .unavailable)
        #expect(try snapshot(#"{"code":"invalidRequest","localization":{"type":"modelNotConfigured"}}"#).turnFailures["t"] == .modelNotConfigured)
        let unknown = try snapshot(#"{"code":"future","message":"secret provider data"}"#)
        #expect(unknown.turnFailures["t"] == .unknown)
        #expect(unknown.messages.map(\.parts) == [[.turnFailed]])
        #expect(unknown.agentReceipts.first?.text == nil)
    }

    @Test func activePrimaryMayHaveNoNewPublicEvents() throws {
        let raw = #"""
        {"historyGeneration":1,"lastCompletedEventSeq":0,"activeTurn":{"identity":{"sessionId":"s","turnId":"t"},
        "lastEventId":"ev_00000000000000000000","lastEventSeq":0,"lastSequence":0,"state":"running",
        "messages":[],"pendingInput":null,"notices":[]}}
        """#
        let active: ActiveResponse = try GatewayClient.decode(Data(raw.utf8))
        let empty = HistoryPage(historyGeneration: 1, data: [], lastStableEventId: nil)
        let initial = try #require(try SessionProjection(sessionID: "s", history: empty, current: active))
        #expect(initial.cursor == nil && initial.activeID == "t")

        let history = #"""
        {"historyGeneration":1,"lastStableEventId":"e5","data":[{"identity":{"sessionId":"s","turnId":"previous"},
        "completedEventSeq":5,"result":{"status":"completed","result":{"messages":[]}}}]}
        """#
        let page: HistoryPage = try GatewayClient.decode(Data(history.utf8))
        let tail = raw.replacingOccurrences(of: "ev_00000000000000000000", with: "e5")
            .replacingOccurrences(of: #"EventSeq":0"#, with: #"EventSeq":5"#)
        let resumed: ActiveResponse = try GatewayClient.decode(Data(tail.utf8))
        let valid = try #require(try SessionProjection(sessionID: "s", history: page, current: resumed))
        #expect(valid.cursor == "e5" && valid.activeID == "t")
        #expect(try SessionProjection(sessionID: "s", history: page, current: active) == nil)
        let ordinary: ActiveResponse = try GatewayClient.decode(Data(tail.replacingOccurrences(
            of: #""lastSequence":0"#, with: #""lastSequence":3"#).utf8))
        #expect(try SessionProjection(sessionID: "s", history: page, current: ordinary) == nil)

        let notice = #"""
        {"eventId":"r","eventSeq":5,"event":{"type":"systemNotice","data":{"identity":{"sessionId":"s","turnId":"previous"},
        "notice":{"content":{"type":"primaryOutcome","data":{"kind":"reply","requestId":"r","text":"Done"}}}}}}
        """#
        let returned: HistoryPage = try GatewayClient.decode(Data(history.replacingOccurrences(
            of: #""completedEventSeq":5"#, with: #""completedEventSeq":5,"notices":[\#(notice)]"#).utf8))
        let concurrent: ActiveResponse = try GatewayClient.decode(Data(raw.replacingOccurrences(
            of: #""lastCompletedEventSeq":0"#, with: #""lastCompletedEventSeq":5"#).utf8))
        let overlap = try #require(try SessionProjection(sessionID: "s", history: returned, current: concurrent))
        #expect(overlap.cursor == "e5" && overlap.sequence == 5 && overlap.activeID == "t")
        #expect(try overlap.snapshot.agentReceipts.first?.messageID == "primary-outcome:previous:5")
        #expect(try SessionProjection(sessionID: "s", history: page, current: concurrent) == nil)
    }

    @Test func receiptsRequireAnExactTurnIdentity() throws {
        let raw = #"""
        {"eventId":"e","eventSeq":1,"event":{"type":"systemNotice","data":{"identity":{"sessionId":"s","turnId":"t"},
        "occurredAt":1700000000,"notice":{"content":{"type":"primaryOutcome","data":{"kind":"handoff","agentIds":["peer"],"requestId":"r"}}}}}}
        """#
        let notice: PrimaryNotice = try GatewayClient.decode(Data(raw.utf8))
        let receipt = try notice.receipt(for: .init(sessionId: "s", turnId: "t"))
        #expect(receipt?.agentIDs == ["peer"])
        #expect(receipt?.requestID == "r")
        #expect(receipt?.messageID == "primary-outcome:t:1")
        let earlier = WireMessage(messageId: "commentary", turnId: "t", role: "agent", blocks: [])
        let projected = try notice.receipt(for: .init(sessionId: "s", turnId: "t"), messages: [earlier])
        #expect(projected?.messageID == "primary-outcome:t:1")
        #expect(receipt?.occurredAt == Date(timeIntervalSince1970: 1_700_000_000))
        #expect(throws: ServiceError.invalidResponse) { try notice.receipt(for: .init(sessionId: "s", turnId: "other")) }
    }
}
