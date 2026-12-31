import Foundation
import TalosModels
import TalosSDK
import Testing

private final class SwarmProtocol: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        guard let url = request.url, url.path == "/v1/app/request", request.httpMethod == "POST",
              request.value(forHTTPHeaderField: "x-talos-computer") == "mac",
              request.value(forHTTPHeaderField: "Authorization") == "Bearer fixture",
              let stream = request.httpBody.map(InputStream.init(data:)) ?? request.httpBodyStream else { return reject() }
        stream.open()
        defer { stream.close() }
        guard let data = try? JSONSerialization.jsonObject(with: stream) as? [String: Any],
              let params = data["params"] as? [String: Any], params["sessionId"] as? String == "source"
        else { return reject() }
        let payload: String
        switch data["method"] as? String {
        case "swarm/list":
            let enabled = url.host != "disabled.invalid"
            let member = url.host == "invalid.invalid" ? "foreign" : "m"
            payload = #"""
            {"enabled":\#(enabled),"tasks":[{"taskId":"task","revision":{"objectiveRevision":1,"planRevision":2},
             "objective":"Review","status":"cancelling","plan":{"successCriteria":["Reviewed"],"costWarning":"Cost",
             "members":[{"memberId":"m","name":"Check","responsibility":"Review","role":"verifier","dependsOn":[]}]},
             "reservations":[{"memberId":"m","assignmentId":"private"}],
             "progress":[{"memberId":"\#(member)","state":"running"}],"latestSeq":4}]}
            """#
        case "swarm/decide":
            guard let decision = params["decision"] as? [String: Any],
                  decision["taskId"] as? String == "task",
                  decision["clientRequestId"] as? String == "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa",
                  decision["expectedRevision"] as? [String: Int] == ["objectiveRevision": 1, "planRevision": 2]
            else { return reject() }
            let status: String
            switch decision["action"] as? String {
            case "confirm": status = "active"
            case "cancel": status = "cancelled"
            default:
                guard let action = decision["action"] as? [String: Any],
                      let edit = action["edit"] as? [String: Any],
                      let members = edit["members"] as? [[String: Any]],
                      members.last?["dependsOn"] as? [String] == ["m"],
                      members.first?["responsibility"] as? String == "Inspect",
                      edit["costWarning"] as? String == "Cost",
                      edit["successCriteria"] as? [String] == ["Verified"]
                else { return reject() }
                status = "pendingConfirmation"
            }
            let id = url.host == "foreign.invalid" ? "other" : "task"
            let revision = status == "pendingConfirmation" ? 3 : 2
            payload = decisionFixture(id: id, status: status, revision: revision)
        case "swarm/board/list":
            guard params["taskId"] as? String == "task", let page = params["page"] as? [String: Any],
                  page["limit"] as? Int == 10, page["afterSeq"] is NSNull, page["beforeSeq"] as? Int == 4
            else { return reject() }
            let seq = url.host == "invalid.invalid" ? 4 : 3
            payload = #"{"posts":[{"seq":\#(seq),"sender":"Check","body":"Reviewed"}],"latestSeq":4,"hasMore":true}"#
        default: return reject()
        }
        let response = HTTPURLResponse(url: url, statusCode: url.host == "old.invalid" ? 404 : 200,
                                       httpVersion: nil, headerFields: ["Content-Type": "application/json"])!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(#"{"status":"success","data":\#(payload)}"#.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    private func reject() { client?.urlProtocol(self, didFailWithError: URLError(.badURL)) }
}

private func decisionFixture(id: String = "task", status: String = "pendingConfirmation", revision: Int = 2) -> String {
    #"""
    {"taskId":"\#(id)","revision":{"objectiveRevision":1,"planRevision":\#(revision)},
     "objective":"Review","status":"\#(status)","plan":{"successCriteria":["Verified"],"costWarning":"Cost",
     "members":[{"memberId":"m","name":"Check","responsibility":"Inspect","role":"verifier","dependsOn":[]},
                {"memberId":"i","name":"Integrate","responsibility":"Merge","role":"integrator","dependsOn":["m"]}]},
     "reservations":[],"progress":[],"latestSeq":0}
    """#
}

struct SwarmClientTests {
    @Test func decisionsUseOriginalRevisionAndPreserveDependencies() async throws {
        let id = try #require(UUID(uuidString: "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa"))
        let task = try JSONDecoder().decode(SessionSwarm.self, from: Data(decisionFixture().utf8))
        var plan = task.plan
        plan.members[0].responsibility = " "
        await #expect(throws: ServiceError.invalidRequest) {
            try await gateway().decideSwarm(sessionID: "source", task: task, action: .edit(plan), requestID: id)
        }
        plan.members[0].responsibility = "Inspect"
        let edit = try await gateway().decideSwarm(sessionID: "source", task: task, action: .edit(plan), requestID: id)
        #expect(edit.status == .pendingConfirmation && edit.revision.planRevision == 3)
        let active = try await gateway().decideSwarm(sessionID: "source", task: task, action: .confirm, requestID: id)
        #expect(active.status == .active)
        let end = try await gateway().decideSwarm(sessionID: "source", task: active, action: .cancel, requestID: id)
        #expect(end.status == .cancelled)
        await #expect(throws: ServiceError.invalidRequest) {
            try await gateway().decideSwarm(sessionID: "source", task: end, action: .cancel, requestID: id)
        }
        await #expect(throws: ServiceError.invalidResponse) {
            try await gateway("foreign.invalid").decideSwarm(sessionID: "source", task: task, action: .cancel, requestID: id)
        }
    }

    private func gateway(_ host: String = "swarm.invalid") -> GatewayClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [SwarmProtocol.self]
        let http = HTTPClient(origin: URL(string: "https://" + host)!, configuration: config)
        return GatewayClient(http: http, token: "fixture", userID: "u", nodeID: "mac")
    }

    @Test func ownerProjectionAndEligibility() async throws {
        let tasks = try await gateway().swarms(sessionID: "source")
        let task = try #require(tasks.first)
        #expect(task.id == "task" && task.status == .cancelling && task.status.isLive)
        #expect(task.progress.first?.state == .running)
        #expect(!String(describing: task).contains("private"))
        #expect(try await gateway("disabled.invalid").swarms(sessionID: "source").isEmpty)
        await #expect(throws: ServiceError.invalidResponse) {
            try await gateway("invalid.invalid").swarms(sessionID: "source")
        }
        await #expect(throws: ServiceError.server(code: "resourceNotFound")) {
            try await gateway("old.invalid").swarms(sessionID: "source")
        }
    }

    @Test func boardUsesExclusiveCursorAndSessionOwner() async throws {
        let page = try await gateway().swarmBoard(sessionID: "source", taskID: "task", before: 4)
        #expect(page.hasMore && page.posts.map(\.seq) == [3])
        await #expect(throws: ServiceError.invalidResponse) {
            try await gateway("invalid.invalid").swarmBoard(sessionID: "source", taskID: "task", before: 4)
        }
    }
}
