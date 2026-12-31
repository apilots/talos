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

@main
struct TalosS3Adapter {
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
            case "write-uncertain-reconcile":
                emit(try await runWriteUncertainReconcile(talos: talos, input: input, credential: credential))
            case "preview-cancel-and-range":
                emit(try await runPreviewCancelAndRange(talos: talos, input: input, credential: credential))
            case "supported-relay-discovery", "unsupported-method-or-version":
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
        _ = try await subscription.unsubscribe()
        try await talos.logout(credential)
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

    private static func runWriteUncertainReconcile(
        talos: TalosClient, input: AdapterInput, credential: Credential
    ) async throws -> AdapterOutput {
        let gateway = try talos.forComputer(input.targetComputer, credential: credential)
        let basePayload = input.casePayloads?["project-first-turn"]
        var startRequest: Wire.StartTurnRequest
        if let basePayload {
            startRequest = try basePayload.decode(Wire.StartTurnRequest.self)
            startRequest.nodeId = .value(input.targetComputer)
            startRequest.sessionId = input.sessionId
        } else {
            startRequest = Wire.StartTurnRequest(
                clientRequestId: .value("s3-write-1"),
                input: .init(content: [.text(text: "Summarize the attached report.")]),
                nodeId: .value(input.targetComputer),
                sessionId: input.sessionId
            )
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

        let chunk = try await gateway.api.readFilePreviewBytes(
            previewID: descriptor.previewId,
            resourcePath: descriptor.entryPath,
            offset: 0,
            limit: 16
        )

        let inFlight = Task {
            try await gateway.api.readFilePreviewBytes(
                previewID: descriptor.previewId,
                resourcePath: descriptor.entryPath,
                offset: 16,
                limit: 22
            )
        }
        try? await Task.sleep(nanoseconds: 60_000_000)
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
            previewRangeBytes: chunk.data.count
        )
    }
}
