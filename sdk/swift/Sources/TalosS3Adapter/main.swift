import Foundation
import TalosModels
import TalosSDK
import TalosWire

private struct AdapterInput: Decodable {
    let targetComputer: String
    let alternateComputer: String?
    let sessionId: String
    let previewId: String?
    let entryPath: String?
    let bearerToken: String
    let casePayloads: [String: GatewayValue]?
}

private struct AdapterOutput: Encodable {
    var status: String
    var errorCode: String?
    var lateReplyDiscarded: Bool?
    var receivedEventIds: [String]?
    var reconciledTurnId: String?
    var admittedTurnId: String?
    var turnId: String?
    var directoryNodeId: String?
    var writeUncertain: Bool?
    var previewClosed: Bool?
    var previewRangeBytes: Int?
}

private func emit(_ output: AdapterOutput) -> Never {
    let encoder = JSONEncoder()
    encoder.outputFormatting = [.sortedKeys]
    let data = (try? encoder.encode(output)) ?? Data(#"{"status":"error","errorCode":"encode_failed"}"#.utf8)
    FileHandle.standardOutput.write(data)
    FileHandle.standardOutput.write(Data([0x0A]))
    exit(0)
}

private func safeErrorCode(_ error: Error) -> String {
    if let apiError = error as? GatewayAPIError {
        return apiError.detail.code.rawValue
    }
    if let serviceError = error as? ServiceError {
        switch serviceError {
        case .unauthorized: return "unauthorized"
        case .forbidden: return "forbidden"
        case .unavailable: return "unavailable"
        case .invalidRequest: return "invalidRequest"
        case .invalidResponse: return "invalidResponse"
        case .server(let code): return code
        case .network: return "network"
        }
    }
    if let termination = error as? TimelineTermination {
        return "timeline_\(termination.reason)"
    }
    return String(describing: type(of: error))
}

struct TalosS3Adapter {
    private static func runPositiveOperations(
        env: [String: String], http: HTTPClient, gateway: GatewayClient
    ) async throws {
        guard let source = env["TALOS_S3_CASES"], let destination = env["TALOS_S3_RESULTS"] else {
            throw ServiceError.invalidRequest
        }
        let data = try Data(contentsOf: URL(fileURLWithPath: source))
        let cases = try JSONDecoder().decode([String: GatewayValue].self, from: data)
        var results: [String: GatewayValue] = [:]
        for (method, params) in cases.sorted(by: { $0.key < $1.key }) {
            switch method {
            case "auth/mcpOauthCallback":
                guard let state = params["state"]?.string, let code = params["code"]?.string else {
                    throw ServiceError.invalidRequest
                }
                let url = try http.mcpOAuthCallbackURL(state: state, result: .code(code))
                results[method] = .string(url.absoluteString)
            case "transfer/llmConfigRead":
                results[method] = try await .encode(gateway.getLLM())
            case "transfer/llmConfigWrite":
                results[method] = try await .encode(gateway.updateLLM(params.decode(Wire.LlmConfig.self)))
            case "stream/desktop":
                let grant = try await gateway.api.desktopOpen(params.decode(Wire.DesktopOpenRequest.self))
                let stream = try await gateway.connectDesktop(grant)
                var frames = stream.frames.makeAsyncIterator()
                guard let frame = try await frames.next() else { throw ServiceError.invalidResponse }
                await stream.close()
                results[method] = try .encode(Array(frame))
            default:
                results[method] = try await positiveRPC(method, params, gateway.api)
            }
        }
        try JSONEncoder().encode(results).write(to: URL(fileURLWithPath: destination))
    }

    static func main() async {
        let env = ProcessInfo.processInfo.environment
        guard let originString = env["TALOS_S3_ORIGIN"],
              let origin = URL(string: originString),
              let scenario = env["TALOS_S3_SCENARIO"],
              let rawInput = env["TALOS_S3_INPUT"],
              let input = try? JSONDecoder().decode(AdapterInput.self, from: Data(rawInput.utf8)) else {
            emit(AdapterOutput(status: "error", errorCode: "invalid_adapter_env"))
        }

        let http: HTTPClient
        do {
            if origin.scheme == "http" {
                http = try HTTPClient(loopbackHTTPOrigin: origin)
            } else {
                http = HTTPClient(origin: origin)
            }
        } catch {
            emit(AdapterOutput(status: "error", errorCode: safeErrorCode(error)))
        }

        let credential = Credential(
            account: Account(id: "s3-conformance-user", username: "conformance"),
            token: input.bearerToken
        )
        let talos = TalosClient(http: http)

        do {
            switch scenario {
            case "positive-operations":
                let gateway = try talos.forComputer(input.targetComputer, credential: credential)
                try await runPositiveOperations(env: env, http: http, gateway: gateway)
                emit(AdapterOutput(status: "ok"))
            case "account-directory":
                func params<T: Decodable>(_ method: String) throws -> T {
                    guard let payload = input.casePayloads?[method] else { throw ServiceError.invalidRequest }
                    return try payload.decode(T.self)
                }
                let login = talos.loginAPI
                _ = try await login.authLoginStart(params("auth/login/start"))
                _ = try await login.authLoginStatus(params("auth/login/status"))
                _ = try await login.authLoginCancel(params("auth/login/cancel"))
                let api = try talos.forComputer(input.targetComputer, credential: credential).api
                _ = try await api.userCurrent(params("user/current"))
                _ = try await api.computerLocal()
                _ = try await api.computerList(params("computer/list"))
                _ = try await api.computerCreate(params("computer/create"))
                let node = try await api.computerRead(params("computer/read"))
                _ = try await api.computerRename(params("computer/rename"))
                _ = try await api.computerSetStatus(params("computer/setStatus"))
                _ = try await api.computerRotateCredential(params("computer/rotateCredential"))
                _ = try await api.computerDelete(params("computer/delete"))
                emit(AdapterOutput(status: "ok", directoryNodeId: node.nodeId))
            case "target-isolation-and-logout":
                emit(try await runTargetIsolationAndLogout(talos: talos, input: input, credential: credential))
            case "history-and-timeline-resume":
                emit(try await runHistoryAndTimelineResume(talos: talos, input: input, credential: credential))
            case "retry-admission":
                let gateway = try talos.forComputer(input.targetComputer, credential: credential)
                guard let payload = input.casePayloads?["retry-user-message"] else { throw ServiceError.invalidRequest }
                let ack = try await gateway.api.turnRetry(payload.decode(Wire.RetryTurnRequest.self))
                guard ack.status == .accepted, ack.sessionId == input.sessionId else { throw ServiceError.invalidResponse }
                emit(AdapterOutput(status: "ok", admittedTurnId: ack.turnId))
            case "write-uncertain-reconcile", "project-turn-admission":
                emit(try await runProjectTurn(scenario: scenario, talos: talos, input: input, credential: credential))
            case "preview-cancel-and-range":
                emit(try await runPreviewCancelAndRange(talos: talos, input: input, credential: credential))
            case "supported-relay-discovery":
                try await talos.checkService()
                emit(AdapterOutput(status: "ok"))
            default:
                emit(AdapterOutput(status: "error", errorCode: "unknown_scenario"))
            }
        } catch {
            emit(AdapterOutput(status: "error", errorCode: safeErrorCode(error)))
        }
    }

    private static func runTargetIsolationAndLogout(
        talos: TalosClient, input: AdapterInput, credential: Credential
    ) async throws -> AdapterOutput {
        let gateway = try talos.forComputer(input.targetComputer, credential: credential)
        _ = try await gateway.api.sessionHistory(.init(sessionId: input.sessionId))

        let subscription = try gateway.subscribeTimeline(sessionID: input.sessionId)
        actor State {
            var beforeLogout = 0
            var afterLogout = 0
            var loggedOut = false
            var finished = false
            var firstWaiter: CheckedContinuation<Void, Never>?

            func waitForFirst() async {
                if beforeLogout > 0 || finished { return }
                await withCheckedContinuation { firstWaiter = $0 }
            }
            func finishWaiting() {
                finished = true
                firstWaiter?.resume()
                firstWaiter = nil
            }
            func onEvent() {
                if loggedOut {
                    afterLogout += 1
                } else {
                    beforeLogout += 1
                    firstWaiter?.resume()
                    firstWaiter = nil
                }
            }
            func markLoggedOut() { loggedOut = true }
            func summary() -> (Int, Int) { (beforeLogout, afterLogout) }
        }
        let state = State()

        let streamTask = Task {
            do {
                for try await notification in subscription.events {
                    if case .timeline = notification {
                        await state.onEvent()
                    }
                }
            } catch {
                // Expected cancellation or stream termination on unsubscribe/logout.
            }
            await state.finishWaiting()
        }

        let waiterGuard = Task {
            try? await Task.sleep(nanoseconds: 2_000_000_000)
            await state.finishWaiting()
        }
        await state.waitForFirst()
        waiterGuard.cancel()
        let (initialCount, _) = await state.summary()
        guard initialCount >= 1 else {
            streamTask.cancel()
            _ = await streamTask.value
            return AdapterOutput(status: "error", errorCode: "missing_initial_event", lateReplyDiscarded: false)
        }
        await state.markLoggedOut()
        let logout = try await gateway.api.authLogout(.init())
        guard logout.success else { throw ServiceError.invalidResponse }
        try? await Task.sleep(nanoseconds: 120_000_000)
        streamTask.cancel()
        _ = await streamTask.value
        let (before, after) = await state.summary()
        return AdapterOutput(status: "ok", lateReplyDiscarded: before >= 1 && after == 0)
    }

    private static func runHistoryAndTimelineResume(
        talos: TalosClient, input: AdapterInput, credential: Credential
    ) async throws -> AdapterOutput {
        let gateway = try talos.forComputer(input.targetComputer, credential: credential)
        let history = try await gateway.api.sessionHistory(.init(sessionId: input.sessionId))

        var seen = Set<String>()
        var ordered: [String] = []
        var cursor: String? = history.lastStableEventId.value

        func record(_ eventID: String) {
            if seen.insert(eventID).inserted {
                ordered.append(eventID)
            }
            cursor = eventID
        }

        let initial = try gateway.subscribeTimeline(sessionID: input.sessionId)
        do {
            for try await notification in initial.events {
                if case .timeline(_, let event) = notification {
                    record(event.eventId)
                }
            }
        } catch let termination as TimelineTermination where termination.reason == "interrupted" {
            // Expected stream interruption before recovery.
        }

        let recovery = try await gateway.api.timelineRecover(.init(
            afterEventId: cursor.map(GatewayField.value) ?? .absent,
            sessionId: input.sessionId
        ))
        for event in recovery.replay.events {
            record(event.eventId)
        }
        if let hwm = recovery.replay.highWaterMarkEventId.value {
            cursor = hwm
        }

        let resumed = try gateway.subscribeTimeline(sessionID: input.sessionId, sinceEventID: cursor)
        do {
            for try await notification in resumed.events {
                if case .timeline(_, let event) = notification {
                    record(event.eventId)
                }
            }
        } catch let termination as TimelineTermination where termination.reason == "interrupted" {
            // Stream closed after final event.
        }

        return AdapterOutput(status: "ok", receivedEventIds: ordered)
    }

    private static func runProjectTurn(
        scenario: String, talos: TalosClient, input: AdapterInput, credential: Credential
    ) async throws -> AdapterOutput {
        let gateway = try talos.forComputer(input.targetComputer, credential: credential)
        guard let payload = input.casePayloads?["project-first-turn"] else { throw ServiceError.invalidRequest }
        let startRequest = try payload.decode(Wire.StartTurnRequest.self)
        if scenario == "project-turn-admission" {
            let ack = try await gateway.api.turnStart(startRequest)
            guard ack.status == .accepted, ack.sessionId == input.sessionId else { throw ServiceError.invalidResponse }
            return AdapterOutput(status: "ok", turnId: ack.turnId)
        }
        var writeUncertain = false
        do {
            _ = try await gateway.api.turnStart(startRequest)
        } catch ServiceError.network {
            writeUncertain = true
        }

        guard writeUncertain else {
            return AdapterOutput(status: "error", errorCode: "expected_uncertain_write", writeUncertain: false)
        }

        let active = try await gateway.api.sessionActiveTurn(.init(sessionId: input.sessionId))
        if let turnID = active.activeTurn.value?.identity.turnId {
            return AdapterOutput(status: "ok", reconciledTurnId: turnID, writeUncertain: true)
        }
        let recovery = try await gateway.api.timelineRecover(.init(sessionId: input.sessionId))
        if let turnID = recovery.activeTurn.value?.identity.turnId {
            return AdapterOutput(status: "ok", reconciledTurnId: turnID, writeUncertain: true)
        }
        return AdapterOutput(status: "error", errorCode: "turn_not_reconciled", writeUncertain: true)
    }

    private static func runPreviewCancelAndRange(
        talos: TalosClient, input: AdapterInput, credential: Credential
    ) async throws -> AdapterOutput {
        let gateway = try talos.forComputer(input.targetComputer, credential: credential)
        let descriptor = try await gateway.api.filePreviewPrepare(.init(
            source: .file(fileId: "demo-file", nodeId: .value(input.targetComputer))
        ))

        let chunk = try await gateway.previewResource(
            previewID: descriptor.previewId,
            resourcePath: descriptor.entryPath,
            offset: 0,
            limit: 16
        )

        let content = try await gateway.api.readFilePreviewBytes(
            previewID: descriptor.previewId, resourcePath: descriptor.entryPath, offset: 0, limit: 16
        )
        guard chunk == content.data else { throw ServiceError.invalidResponse }
        guard let signal = ProcessInfo.processInfo.environment["TALOS_S3_READ_STARTED"] else {
            throw ServiceError.invalidRequest
        }
        let inFlight = Task {
            try await gateway.api.readFilePreviewBytes(
                previewID: descriptor.previewId,
                resourcePath: descriptor.entryPath,
                offset: 16,
                limit: 22
            )
        }
        let deadline = ContinuousClock.now + .seconds(2)
        while !FileManager.default.fileExists(atPath: signal) {
            guard ContinuousClock.now < deadline else {
                inFlight.cancel()
                throw ServiceError.unavailable
            }
            try await Task.sleep(for: .milliseconds(5))
        }
        inFlight.cancel()
        let cancelled: Bool
        switch await inFlight.result {
        case .success: cancelled = false
        case .failure: cancelled = true
        }

        let closed = try await gateway.api.filePreviewClose(.init(previewId: descriptor.previewId))
        return AdapterOutput(
            status: (cancelled && closed.closed) ? "ok" : "error",
            errorCode: (cancelled && closed.closed) ? nil : "preview_cancel_failed",
            previewClosed: closed.closed,
            previewRangeBytes: chunk.count
        )
    }
}

await TalosS3Adapter.main()
