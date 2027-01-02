import AutomationFeature
import TalosModels
import Foundation
import SessionStorage
@testable import SessionsFeature
import TalosSDK
import Testing
import os

private final class ProjectGateway: GatewayFixture, @unchecked Sendable {
    static let starts = OSAllocatedUnfairLock(initialState: [String]())
    static let skillReads = OSAllocatedUnfairLock(initialState: 0)
    static let answers = OSAllocatedUnfairLock(initialState: 0)

    override func startLoading() {
        guard let url = request.url, url.host == "project.invalid",
              request.value(forHTTPHeaderField: "x-talos-computer") == "mac",
              request.value(forHTTPHeaderField: "Authorization") == "Bearer fixture" else { return reject() }
        let result: String
        switch (request.httpMethod, url.path) {
        case ("GET", "/v1/sessions/source/history"):
            result = #"{"data":[]}"#
        case ("GET", "/v1/sessions/source/active-turn"):
            result = #"{"lastCompletedEventSeq":0}"#
        case ("POST", "/v1/automation/read"):
            result = #"{"sessionId":"source","goal":null,"loops":[]}"#
        case ("GET", "/v1/skills"):
            Self.skillReads.withLock { $0 += 1 }
            result = #"{"data":[{"name":"goal","scope":"system","enabled":true,"read_only":true,"path":"/skills/goal/SKILL.md"}]}"#
        case ("POST", "/v1/turns/start"):
            guard let requestID = request.value(forHTTPHeaderField: "idempotency-key"),
                  let fields = body(), fields["sessionId"] as? String == "source",
                  fields["clientRequestId"] as? String == requestID,
                  fields["providerKind"] == nil, fields["projectId"] == nil,
                  let input = fields["input"] as? NSDictionary,
                  input["content"] as? [[String: String]] == [
                    ["type": "skillSelection", "name": "goal", "path": "/skills/goal/SKILL.md"],
                    ["type": "text", "text": "Fix CI"]
                  ] else { return reject() }
            if Self.starts.withLock({ $0.append(requestID); return $0.count }) == 1 {
                return reject(.networkConnectionLost)
            }
            result = #"{"sessionId":"source","turnId":"t1","status":"accepted"}"#
        case ("GET", "/v1/projects"):
            result = #"{"projects":[{"nodeId":"mac","project_id":"p","name":"Notes","directory":"/notes","session_count":1}]}"#
        case ("GET", "/v1/sessions") where url.query?.contains("pinned=true") == true:
            result = #"{"sessions":[]}"#
        case ("GET", "/v1/sessions") where url.query == "nodeId=mac&projectId=p&limit=20":
            result = #"{"sessions":[{"userId":"u","nodeId":"mac","id":"s","projectId":"p","providerKind":"kernel","sessionKind":"standard","lastActivity":1,"hasActiveTurn":true,"title":"Test"}]}"#
        case ("GET", "/v1/sessions/s/subagents") where url.query == "limit=32&sides=true":
            result = #"{"data":[]}"#
        case ("POST", "/v1/sessions/s/side-chat"):
            guard let fields = body(), fields["sessionId"] as? String == "s", fields["sideId"] is NSNull,
                  let request = fields["clientRequestId"] as? String, !request.isEmpty,
                  let input = fields["input"] as? NSDictionary,
                  input["content"] as? [[String: String]] == [["type": "text", "text": "What needs review?"]]
            else { return reject() }
            result = #"{"sessionId":"private","turnId":"discussion"}"#
        case ("GET", "/v1/sessions/s/subagents"):
            let first = url.query == "limit=32"
            guard first || url.query == "limit=32&cursor=page%2B" else { return reject() }
            let row = #"{"subagent":{"sessionId":"child","path":"/root/test"},"status":"running","statusAt":10}"#
            result = first ? #"{"data":[\#(row)],"nextCursor":"page+"}"# : #"{"data":[\#(row)]}"#
        case ("GET", "/v1/sessions/s/history"):
            result = #"{"data":[]}"#
        case ("GET", "/v1/sessions/s/active-turn"):
            if Self.answers.withLock({ $0 }) > 0 {
                result = #"{"lastCompletedEventSeq":0}"#
            } else {
                result = #"""
                {"lastCompletedEventSeq":0,"activeTurn":{"identity":{"sessionId":"s","turnId":"t"},
                 "lastEventId":"offset","lastEventSeq":7,"state":"waitingForInput",
                 "messages":[{"turnId":"t","messageId":"m","role":"agent","blocks":[
                   {"blockId":"b","status":"waitingForInput","content":{"type":"toolCall","data":{
                     "callId":"c","name":"shell","arguments":{"state":"complete","value":{"command":"make test"}}}}}
                 ]}],"pendingInput":{"type":"userAction","action":{
                   "actionId":"a","callId":"c","state":"pending","params":{"type":"sandboxApproval","params":{
                     "toolName":"shell","reason":"riskyCommand","availableDecisions":["deny","allowOnce"],
                     "presentation":{"type":"command","command":"make test","cwd":"/notes"}
                   }}}}}}
                """#
            }
        case ("GET", "/v1/sessions/s/events"):
            reply("", type: "text/event-stream")
            return
        case ("POST", "/v1/turns/input"):
            let json = #"{"identity":{"sessionId":"s","turnId":"t"},"clientRequestId":null,"input":{"type":"userActionResponse","actionId":"a","response":{"type":"sandboxApproval","response":"deny"}}}"#
            guard let body = body(), let expected = try? JSONSerialization.jsonObject(with: Data(json.utf8)) as? NSDictionary,
                  body == expected else { return reject() }
            Self.answers.withLock { $0 += 1 }
            result = #"{"identity":{"sessionId":"s","turnId":"t"},"requestId":"r","messageId":"msg_action_a"}"#
        default: return reject()
        }
        success(result)
    }
}

@MainActor
struct ProjectApprovalTests {
    @Test func goalSurvivesUncertainAdmissionAndIsConsumedOnce() async throws {
        ProjectGateway.starts.withLock { $0 = [] }
        ProjectGateway.skillReads.withLock { $0 = 0 }
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let service = GatewayClient(http: ProjectGateway.http("project"), token: "fixture", userID: "u", nodeID: "mac")
        let scope = SessionScope(service: service, drafts: SessionDraftStore(userID: "u", computerID: "mac", root: root),
                                 computerName: "Laptop", onUnauthorized: {}, onUnavailable: {})
        let session = SessionSummary(id: "source", title: "CI", lastActivity: .now, hasActiveTurn: false,
                                     providerKind: "kernel", projectID: "p")
        let project = try #require(try await service.projects().first)
        let chat = ConversationStore(scope: scope, session: session, project: project)
        await chat.observe()
        await chat.automation?.reload()
        chat.selectMode(.goal)
        chat.setText("Fix CI")
        chat.flush()
        #expect(ProjectGateway.skillReads.withLock { $0 } == 0)
        #expect(ProjectGateway.starts.withLock { $0 }.isEmpty)
        await chat.send()
        try #require(chat.draft.pending?.activation?.mode == .goal)
        let reopened = ConversationStore(scope: scope, session: session, project: project)
        #expect(reopened.draft.mode == .goal)
        await reopened.observe()
        await reopened.send()
        let ids = ProjectGateway.starts.withLock { $0 }
        #expect(ids.count == 2 && Set(ids).count == 1)
        #expect(ProjectGateway.skillReads.withLock { $0 } == 1)
        #expect(reopened.draft == SessionDraft())
        #expect(reopened.submittedMode == .goal)
    }

    @Test func scopedExecutionDecisionAndReconciliation() async throws {
        ProjectGateway.answers.withLock { $0 = 0 }
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let service = GatewayClient(http: ProjectGateway.http("project"), token: "fixture", userID: "u", nodeID: "mac")
        let scope = SessionScope(service: service, drafts: SessionDraftStore(userID: "u", computerID: "mac", root: root),
                                 computerName: "Laptop", onUnauthorized: {}, onUnavailable: {})
        let home = SessionListStore(scope: scope)
        await home.loadProjects()
        let project = try #require(home.projects.first)
        let list = SessionListStore(scope: scope, project: project)
        await list.reload()
        #expect(list.pinFailure == nil)
        let row = try #require(list.sessions.first)
        let store = ConversationStore(scope: scope, session: row, project: project)
        let children = try await service.subagents(sessionID: row.id)
        #expect(children.map(\.id) == ["child"])
        #expect(children.first?.status.active == true)
        let reader = Task { await store.observe() }
        defer { reader.cancel() }
        let deadline = ContinuousClock.now.advanced(by: .seconds(3))
        while store.snapshot == nil {
            try #require(ContinuousClock.now < deadline)
            try await Task.sleep(for: .milliseconds(5))
        }
        #expect(store.snapshot?.executions.first?.steps.first?.input == "make test")
        let action = try #require(store.approval.current)
        let owner = try #require(store.sideRoot)
        await store.sides.refresh(owner, parent: store, service: service)
        store.setText("/side What needs review?")
        await store.send()
        let side = try #require(store.sides.destination?.store)
        #expect(side.projectID == project.id && side.draft.text == "What needs review?")
        await side.send()
        #expect(side.sessionID == "private" && side.acceptedTurnID == "discussion")
        #expect(store.approval.current == action && !store.approval.acknowledged)
        #expect(ProjectGateway.answers.withLock { $0 } == 0)
        store.sides.destination = nil
        store.setText("Preserve this draft")
        await store.respond(to: action, with: .decision(.deny))
        try #require(store.approval.acknowledged)
        reader.cancel()
        await store.observe()
        #expect(store.approval.current == nil)
        await store.respond(to: action, with: .decision(.allowOnce))
        #expect(ProjectGateway.answers.withLock { $0 } == 1)
        #expect(store.canSend)
        store.flush()
        #expect(try scope.drafts.scoped(projectID: "p").load("s").text == "Preserve this draft")
        #expect(try scope.drafts.load("s").text.isEmpty)
    }
}
