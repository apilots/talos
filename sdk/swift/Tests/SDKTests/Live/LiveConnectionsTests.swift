import Foundation
import TalosModels
@testable import TalosSDK
import TalosWire
import Testing

/// Only the opt-in runner supplies a disposable Cloud and two isolated Computers.
struct LiveConnectionsTests {
    private enum Failure: Error {
        case configuration, pending, approval, login, ownership, catalog, project, admission, terminal, history, session, isolation, logout
    }

    private func required(_ key: String) throws -> String {
        guard let value = ProcessInfo.processInfo.environment["PARITY_" + key], !value.isEmpty else {
            throw Failure.configuration
        }
        return value
    }

    @Test(.enabled(if: ProcessInfo.processInfo.environment["PARITY_MODE"] == "public"))
    func publicLoginHandoff() async throws {
        let connections = ConnectionClient(profile: .testIOS)
        try await connections.checkService()
        let attempt = try await connections.startLogin()
        do {
            guard case .pending = try await connections.pollLogin(id: attempt.id) else { throw Failure.pending }
        } catch {
            try? await connections.cancelLogin(id: attempt.id)
            throw error
        }
        try await connections.cancelLogin(id: attempt.id)
    }

    @Test(.enabled(if: ProcessInfo.processInfo.environment["PARITY_MODE"] == "local"), .timeLimit(.minutes(5)))
    func twoComputerExecution() async throws {
        do {
            let origin = try loopback("ORIGIN", scheme: "https")
            let certificate = try Data(contentsOf: URL(fileURLWithPath: required("CA")))
            let connections = ConnectionClient(http: try HTTPClient(testOrigin: origin, trustCertificate: certificate))
            let credential = try await login(connections)
            let ids = try [required("NODE_A"), required("NODE_B")]
            guard ids[0] != ids[1] else { throw Failure.configuration }
            let computers = try await connections.computers(credential)
            let gateways = try ids.map { id in
                guard let computer = computers.first(where: { $0.id == id && $0.available }) else {
                    throw Failure.ownership
                }
                return connections.gateway(for: computer, credential: credential)
            }
            let modelID = try required("MODEL")
            let model = SessionModel(provider: try required("PROVIDER"), modelID: modelID, name: modelID)
            let report = URL(fileURLWithPath: try required("REPORT"))
            let directories: [String?] = [try required("DIR_A"), nil]
            var results: [String: [String: String]] = [:]
            for (index, label) in ["a", "b"].enumerated() {
                results[label] = try await exercise(gateways[index], other: gateways[1 - index],
                                                    directory: directories[index], model: model)
            }
            let all = try await connections.listAllComputersSessions(credential, limit: 20)
            guard all.unavailableComputers.isEmpty else { throw Failure.ownership }
            for (index, label) in ["a", "b"].enumerated() {
                guard all.items.contains(where: {
                    $0.computer.id == ids[index] && $0.item.id == results[label]?["sessionId"]
                }) else { throw Failure.ownership }
            }
            try await connections.logout(credential)
            do {
                _ = try await connections.verify(credential)
                throw Failure.logout
            } catch ServiceError.unauthorized {}
            try JSONEncoder().encode(results).write(to: report, options: .atomic)
        } catch DecodingError.keyNotFound(let key, let ctx) {
            Issue.record("Missing field \(key.stringValue) at \(ctx.codingPath.map(\.stringValue))")
        } catch DecodingError.typeMismatch(_, let ctx), DecodingError.valueNotFound(_, let ctx),
                DecodingError.dataCorrupted(let ctx) {
            Issue.record("Unexpected value at \(ctx.codingPath.map(\.stringValue))")
        } catch let failure as Failure {
            throw failure
        } catch let error as GatewayAPIError {
            throw error.serviceError
        } catch let error as ServiceError {
            throw error
        } catch {
            // Never attach raw HTTP bodies, login responses or timeline payloads to test diagnostics.
            Issue.record("Live probe failed with \(type(of: error))")
        }
    }

    private func loopback(_ key: String, scheme: String) throws -> URL {
        guard let url = URL(string: try required(key)), url.scheme == scheme, url.host == "127.0.0.1",
              url.user == nil, url.password == nil, url.port != nil, url.query == nil, url.fragment == nil,
              url.path.isEmpty || url.path == "/" else { throw Failure.configuration }
        return url
    }

    private func login(_ connections: ConnectionClient) async throws -> Credential {
        let owner = try required("USER_ID")
        let api = connections.loginAPI
        let attempt = try await api.authLoginStart(.init(client_kind: .mobile, client_name: "Talos iOS"))
        let cloud = try loopback("CLOUD", scheme: "http")
        var request = URLRequest(url: cloud.appending(path: "v1/auth/device/approve"))
        request.httpMethod = "POST"
        request.setValue("Bearer " + (try required("BOOTSTRAP_TOKEN")), forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = try JSONEncoder().encode(["session_id": attempt.login_id, "user_code": attempt.user_code])
        let session = URLSession(configuration: .ephemeral)
        defer { session.invalidateAndCancel() }
        let (_, response) = try await session.data(for: request, delegate: NoRedirect())
        guard let http = response as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
            throw Failure.approval
        }
        var interval = Double(attempt.interval_ms) / 1000
        while Date().timeIntervalSince1970 * 1000 < Double(attempt.expires_at_ms) {
            try await Task.sleep(for: .seconds(max(0.1, interval)))
            switch try await connections.pollLogin(id: attempt.login_id) {
            case .pending(let delay):
                interval = delay
            case .authenticated(let credential):
                guard credential.account.id == owner else { throw Failure.login }
                return try await connections.verify(credential)
            case .expired, .denied: throw Failure.login
            }
        }
        throw Failure.login
    }

    private func exercise(_ gateway: GatewayClient, other: GatewayClient, directory: String?,
                          model: SessionModel) async throws -> [String: String] {
        let sessionID = "sess_" + UUID().uuidString.lowercased().replacingOccurrences(of: "-", with: "")
        guard try await gateway.providers().contains(where: { $0.id == "kernel" }),
              try await gateway.models(provider: "kernel").contains(where: {
                  $0.provider == model.provider && $0.modelID == model.modelID
              }) else { throw Failure.catalog }
        var projectID: String?
        if let directory {
            let project = try await gateway.createProject(name: "Swift-\(sessionID)", directory: directory)
            guard try await gateway.projects().contains(where: { $0.id == project.id && $0.directory == directory }),
                  try await !other.projects().contains(where: { $0.id == project.id }) else { throw Failure.project }
            projectID = project.id
        }
        let submission = TurnSubmission(
            sessionID: sessionID, requestID: UUID().uuidString.lowercased(),
            text: "Reply only with TALOS_OK. Do not use tools.", providerKind: "kernel",
            model: model, projectID: projectID)
        let admission = try await gateway.start(submission)
        let replay = try await gateway.start(submission)
        guard replay.turnID == admission.turnID else { throw Failure.admission }
        guard admission.status == .accepted || admission.status == .pending else { throw Failure.admission }
        let turnID = admission.turnID
        let stream = try gateway.subscribeTimeline(sessionID: sessionID, turnID: turnID,
                                                   replayLimit: 100, closeOnTerminal: true)
        var completed = false
        for try await notification in stream.events {
            guard case .timeline(_, let record) = notification, case .agent(let event) = record.event else { continue }
            guard event.identity.turnId == turnID else { throw Failure.terminal }
            switch event.payload {
            case .turnCompleted: completed = true
            case .turnFailed: throw Failure.terminal
            default: break
            }
        }
        guard completed else { throw Failure.terminal }
        try await verifyHistory(gateway, sessionID: sessionID, turnID: turnID)
        let snapshot = try await gateway.snapshot(sessionID: sessionID)
        guard snapshot.completedTurnIDs == [turnID], snapshot.activeTurnID == nil,
              snapshot.messages.contains(where: {
                  $0.role == .assistant && $0.text.trimmingCharacters(in: .whitespacesAndNewlines) == "TALOS_OK"
              }) else { throw Failure.history }
        let page: SessionPage
        if let projectID { page = try await gateway.list(projectID: projectID, cursor: nil) }
        else { page = try await gateway.list(cursor: nil) }
        guard page.sessions.contains(where: { $0.id == sessionID && $0.projectID == projectID }) else {
            throw Failure.session
        }
        let session = try await gateway.session(id: sessionID)
        guard session.projectID == projectID, !session.hasActiveTurn else { throw Failure.session }
        do {
            _ = try await other.api.sessionGet(.init(sessionId: sessionID))
            throw Failure.isolation
        } catch let error as GatewayAPIError {
            let code = error.detail.code
            guard [.resourceNotFound, .sessionNotFound, .permissionDenied].contains(code) else { throw error }
            return ["sessionId": sessionID, "turnId": turnID, "projectId": projectID ?? "", "denied": code.rawValue]
        }
    }

    private func verifyHistory(_ gateway: GatewayClient, sessionID: String, turnID: String) async throws {
        // The SSE terminal can precede the committed history record.
        let deadline = ContinuousClock.now + .seconds(30)
        while ContinuousClock.now < deadline {
            let history = try await gateway.api.sessionHistory(.init(sessionId: sessionID))
            guard let turn = history.data.first(where: {
                $0.identity.sessionId == sessionID && $0.identity.turnId == turnID
            }) else {
                try await Task.sleep(for: .milliseconds(500))
                continue
            }
            guard case .completed(let result) = turn.result, result.completion.stopReason == .endTurn else {
                throw Failure.history
            }
            let answer = result.messages
                .filter { $0.turnId == turnID && $0.role == .agent && $0.status == .completed }
                .flatMap { $0.blocks }
                .compactMap { block -> String? in
                    guard case .assistantText(let text) = block.content, text.phase == .finalAnswer else { return nil }
                    return text.text
                }.joined()
            guard answer.trimmingCharacters(in: .whitespacesAndNewlines) == "TALOS_OK" else { throw Failure.history }
            return
        }
        throw Failure.history
    }
}

private final class NoRedirect: NSObject, URLSessionTaskDelegate {
    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}
