import TalosModels
import TalosWire
import Foundation

extension GatewayClient: SessionHistoryServing {
    public func olderHistory(sessionID: String, cursor: String) async throws -> SessionSnapshot {
        guard !cursor.isEmpty else { throw ServiceError.invalidRequest }
        let query = [URLQueryItem(name: "sort", value: "desc"), URLQueryItem(name: "limit", value: String(historyPageSize)),
                     URLQueryItem(name: "cursor", value: cursor)]
        let page: HistoryPage = try await get(.sessionHistory(sessionID), query: query)
        let inactive = ActiveResponse(historyGeneration: page.historyGeneration, activeTurn: nil, lastCompletedEventSeq: 0)
        guard page.nextCursor != cursor,
              let result = try SessionProjection(sessionID: sessionID, history: page, current: inactive)
        else { throw ServiceError.invalidResponse }
        return try result.snapshot
    }

    public func snapshot(sessionID: String) async throws -> SessionSnapshot {
        let state = try await projection(sessionID: sessionID)
        let visible = try state.snapshot
        if state.activeID != nil { await resumePoint.save(state) }
        return visible
    }

    func projection(sessionID: String) async throws -> SessionProjection {
        let query = [URLQueryItem(name: "sort", value: "desc"), URLQueryItem(name: "limit", value: String(historyPageSize))]
        // The running snapshot can race a terminal event or a history reset. Retry the
        // pair once rather than resuming the stream beyond uncovered messages.
        for _ in 0..<2 {
            async let history: HistoryPage = get(.sessionHistory(sessionID), query: query)
            async let active: ActiveResponse = get(.sessionActiveTurn(sessionID))
            if let result = try await SessionProjection(sessionID: sessionID, history: history, current: active) {
                return result
            }
            try Task.checkCancellation()
        }
        throw ServiceError.invalidResponse
    }
}

/// Single-use handoff from a visible snapshot to its subscriber. One scoped
/// client retains at most one active projection, never an archive of chats.
actor SessionResumePoint {
    private var state: SessionProjection?

    func save(_ value: SessionProjection) { state = value }

    func take(sessionID: String, after: String?) -> SessionProjection? {
        guard let after, state?.sessionID == sessionID, state?.cursor == after else { return nil }
        defer { state = nil }
        return state
    }
}

struct HistoryPage: Decodable {
    struct Turn: Decodable {
        struct Result: Decodable {
            struct Output: Decodable {
                let messages: [WireMessage]
                var failure: TurnError? = nil
                var metrics: GatewaySchema.AgentRunMetrics? = nil
                var completion: GatewaySchema.AgentTurnCompleted? = nil
            }
            let status: String
            let result: Output
        }
        let identity: TurnIdentity
        var notices: [PrimaryNotice]? = nil
        var pendingSteering: [WireMessage]? = nil
        var completedAt: Double? = nil
        let completedEventSeq: UInt64
        let result: Result
    }
    let historyGeneration: UInt64?
    let data: [Turn]
    let lastStableEventId: String?
    var nextCursor: String? = nil
}

struct ActiveResponse: Decodable {
    struct Running: Decodable {
        let identity: TurnIdentity
        let state: String
        let pendingInput: WirePendingAction?
        let cancellationRequested: Bool?
        let messages: [WireMessage]
        var metrics: GatewaySchema.AgentRunMetrics? = nil
        let lastEventId: String
        var notices: [PrimaryNotice]? = nil
        var pendingSteering: [WireMessage]? = nil
        var lastSequence: UInt64? = nil
        let lastEventSeq: UInt64
    }
    let historyGeneration: UInt64?
    let activeTurn: Running?
    let lastCompletedEventSeq: UInt64
}

struct SessionProjection {
    let sessionID: String
    let completed: [String]
    let primaryCompletion: PrimaryCompletion?
    let agentReceipts: [AgentReceipt]
    let history: [SessionMessage]
    let completedCompaction: SessionCompaction?
    let processTimings: [String: TurnProcessTiming]
    let turnFailures: [String: TurnFailureReason]
    let executions: [TurnExecution]
    let pendingAction: PendingAction?
    let cancelling: Bool
    let acceptsSteering: Bool
    let historyGeneration: UInt64?
    let olderCursor: String?
    var queueRevision: UInt64?
    var activeID: String?
    var waiting: Bool
    var live: [WireMessage]
    var pendingSteering: [WireMessage]
    var liveMetrics: GatewaySchema.AgentRunMetrics?
    var cursor: String?
    var sequence: UInt64

    init?(sessionID: String, history page: HistoryPage, current: ActiveResponse) throws {
        if let before = page.historyGeneration, let after = current.historyGeneration, before != after {
            return nil
        }
        let ordered = page.data.sorted { $0.completedEventSeq < $1.completedEventSeq }
        let stable = ordered.last?.completedEventSeq ?? 0
        guard stable >= current.lastCompletedEventSeq else { return nil }
        guard ordered.allSatisfy({ $0.identity.sessionId == sessionID }),
              current.activeTurn.map({ $0.identity.sessionId == sessionID }) ?? true
        else { throw ServiceError.invalidResponse }

        self.sessionID = sessionID
        historyGeneration = page.historyGeneration
        olderCursor = page.nextCursor
        self.completed = ordered.map(\.identity.turnId)
        self.turnFailures = ordered.reduce(into: [:]) { failures, turn in
            let failed = turn.notices?.compactMap { $0.event.data?.notice.content.outcome }
                .last(where: { $0.kind == "failed" })
            guard turn.result.status == "failed" || failed != nil else { return }
            let reasons = [turn.result.result.failure?.reason, failed?.error?.reason].compactMap { $0 }
            // A generic Primary decision failure can accompany a concrete provider error.
            let specific = reasons.first { ![.missingDecision, .invalidRequest, .unknown].contains($0) }
            failures[turn.identity.turnId] = specific ?? reasons.first(where: { $0 == .missingDecision })
                ?? reasons.first(where: { $0 != .unknown }) ?? .unknown
        }
        primaryCompletion = ordered.last?.primaryCompletion
        self.processTimings = ordered.reduce(into: [:]) { timings, turn in
            let output = turn.result.result
            timings[turn.identity.turnId] = TurnProcessTiming.project(
                output.messages, metrics: output.metrics, status: turn.result.status,
                interrupted: output.failure?.reason == .cancelled, stopReason: output.completion?.stopReason
            )
        }
        self.executions = ordered.compactMap { turn in
            TurnExecution.project(turnID: turn.identity.turnId, messages: turn.result.result.messages,
                                  state: turn.result.status == "failed" ? .failed : .completed)
        }
        completedCompaction = ordered.reversed().lazy.compactMap {
            WireMessage.latestCompaction(in: $0.result.result.messages, live: false)
        }.first
        self.history = try ordered.flatMap { turn -> [SessionMessage] in
            let id = turn.identity.turnId
            let output = turn.result.result
            var messages = try WireMessage.project(output.messages, turn: id, metrics: output.metrics)
            messages += try WireMessage.steeringRows(turn.pendingSteering ?? [], turn: id,
                                                     excluding: output.messages, ended: true)
            if turn.result.status == "failed" {
                messages.append(SessionMessage(id: "status:\(id)", role: .system, parts: [.turnFailed], turnID: id))
            }
            return messages
        }
        let running = current.activeTurn.flatMap { turn in
            ordered.contains(where: { $0.identity == turn.identity }) ? nil : turn
        }
        if let running {
            // A Primary Turn can be running internally before it publishes a new visible event.
            // Its redacted snapshot then points at the last completed event, or zero on first use.
            // A background return can advance the public cursor past a new, still private turn.
            let hasReturn = ordered.last?.notices?.contains { $0.event.data?.notice.content.outcome != nil } == true
            let atPublicBoundary = running.lastSequence == 0 && current.lastCompletedEventSeq == stable
                && (running.lastEventSeq == stable || hasReturn)
            guard running.messages.allSatisfy({ $0.turnId == running.identity.turnId }),
                  running.lastEventSeq > stable || atPublicBoundary else { return nil }
        }
        var receipts = try ordered.flatMap { turn in
            try (turn.notices ?? []).compactMap { try $0.receipt(for: turn.identity, messages: turn.result.result.messages) }
        }
        if let running {
            receipts += try (running.notices ?? []).compactMap { try $0.receipt(for: running.identity, messages: running.messages) }
        }
        agentReceipts = receipts
        activeID = running?.identity.turnId
        cancelling = running?.state == "cancelling" || running?.cancellationRequested == true
        acceptsSteering = running?.state == "running" && running?.pendingInput == nil && !cancelling
        waiting = running?.state == "waitingForInput" && !cancelling
        if waiting, let running {
            pendingAction = try running.pendingInput?.domain(sessionID: sessionID, turnID: running.identity.turnId)
        } else {
            pendingAction = nil
        }
        live = running?.messages ?? []
        pendingSteering = running?.pendingSteering ?? []
        liveMetrics = running?.metrics
        sequence = max(running?.lastEventSeq ?? 0, stable)
        if let running, running.lastEventSeq < stable {
            cursor = page.lastStableEventId
        } else {
            cursor = sequence == 0 ? nil : running?.lastEventId ?? page.lastStableEventId
        }
    }

    var snapshot: SessionSnapshot {
        get throws {
            let tail = try WireMessage.project(live, turn: activeID, metrics: liveMetrics)
            let pending = try WireMessage.steeringRows(pendingSteering, turn: activeID, excluding: live, ended: false)
            var timings = processTimings
            if let activeID {
                timings[activeID] = TurnProcessTiming.project(live, metrics: liveMetrics, status: "running")
            }
            var activity = executions
            if let activeID, let current = TurnExecution.project(
                turnID: activeID, messages: live, state: cancelling ? .cancelling : waiting ? .waiting : .running
            ) {
                activity.append(current)
            }
            return SessionSnapshot(messages: history + tail + pending, activeTurnID: activeID,
                                   waitingForInput: waiting, lastEventID: cursor, completedTurnIDs: completed,
                                   executions: activity, pendingAction: pendingAction,
                                   historyGeneration: historyGeneration, olderCursor: olderCursor,
                                   acceptsSteering: acceptsSteering, queueRevision: queueRevision,
                                   agentReceipts: agentReceipts, processTimings: timings,
                                   compaction: WireMessage.latestCompaction(in: live, live: true) ?? completedCompaction,
                                   turnFailures: turnFailures, primaryCompletion: primaryCompletion,
                                   cancellationRequested: cancelling)
        }
    }
}

struct WireMessage: Decodable {
    let messageId: String
    let turnId: String
    let role: String
    var blocks: [Block]

    static func latestCompaction(in messages: [WireMessage], live: Bool) -> SessionCompaction? {
        for message in messages.reversed() {
            for block in message.blocks.reversed() {
                guard let data = block.content.compaction, let status = block.status,
                      live || status != "running" else { continue }
                return SessionCompaction(turnID: message.turnId, messageID: message.messageId, blockID: block.blockId,
                                         stage: data.stage.rawValue, trigger: data.trigger.rawValue,
                                         status: status, outcome: data.outcome.value?.rawValue)
            }
        }
        return nil
    }

    struct Block: Decodable {
        let blockId: String
        let status: String?
        let startedAt: Int64?
        let completedAt: Int64?
        var content: Content
    }

    /// Only user and assistant text enters chat. Keep tool previews separate.
    struct Content: Decodable {
        private enum Keys: CodingKey { case type, data }
        let type: String
        var text: String?
        var isPendingText = false
        var isFinalAnswer = false
        var isCommentary = false
        var publicReasoning: String?
        var notice: String?
        var compaction: GatewaySchema.AgentContextCompaction?
        var mode: AutomationMode?
        var media: SessionMessage.Part?
        var call: WireToolCall?
        var result: WireToolResult?

        init(from decoder: Decoder) throws {
            let fields = try decoder.container(keyedBy: Keys.self)
            type = try fields.decode(String.self, forKey: .type)
            switch type {
            case "userContent":
                struct Input: Decodable { let type: String; let text: String?; let name: String?; let fileId: String? }
                let input = try fields.decode(Input.self, forKey: .data)
                switch input.type {
                case "text": text = input.text
                case "skillSelection": mode = input.name.flatMap(AutomationMode.init(rawValue:))
                case "file": media = input.fileId.map(SessionMessage.Part.fileReference) ?? .file
                case "audio": media = .audio
                case "video": media = .video
                default: text = nil
                }
            case "toolCall":
                call = try fields.decode(WireToolCall.self, forKey: .data)
            case "toolResult":
                result = try fields.decode(WireToolResult.self, forKey: .data)
            case "reasoning":
                struct Reasoning: Decodable { let text: String }
                publicReasoning = try? fields.decode(Reasoning.self, forKey: .data).text
            case "contextCompaction":
                compaction = try? fields.decode(GatewaySchema.AgentContextCompaction.self, forKey: .data)
                struct Compaction: Decodable { let message: String? }
                notice = try? fields.decode(Compaction.self, forKey: .data).message
            case "systemNotice":
                struct Notice: Decodable {
                    struct Body: Decodable { let type, data: String }
                    let content: Body
                }
                if let body = try? fields.decode(Notice.self, forKey: .data).content, body.type == "text" {
                    notice = body.data
                }
            case "assistantText", "executionSummary":
                struct Answer: Decodable { let text: String; let phase: String? }
                let answer = try fields.decode(Answer.self, forKey: .data)
                text = answer.text
                isFinalAnswer = type == "assistantText" && answer.phase == "finalAnswer"
                isPendingText = type == "assistantText" && answer.phase == "pending"
                isCommentary = isPendingText || (type == "assistantText" && answer.phase == "commentary")
            default:
                text = nil
            }
        }
    }

    func visiblePart(_ block: Block) -> SessionMessage.Part? {
        let content = block.content
        guard (role == "user" && content.type == "userContent")
                || (role == "agent" && content.type == "assistantText") else { return nil }
        if let text = content.text, !text.isEmpty { return .text(text) }
        return content.media
    }

    /// Each final answer is an independent copy target. Commentary remains grouped
    /// until the transcript inserts intervening activity at its part offsets.
    static func project(_ messages: [WireMessage], turn: String?,
                        metrics: GatewaySchema.AgentRunMetrics?) throws -> [SessionMessage] {
        var result: [SessionMessage] = []
        var lastAnswer: Int?
        for message in messages {
            guard let visible = try message.visible(turn: turn) else { continue }
            guard visible.role == .assistant, message.blocks.contains(where: { $0.content.isFinalAnswer || $0.content.isCommentary }) else {
                result.append(visible)
                continue
            }
            var start = 0
            var index = 0
            var commentary = false
            func append(until end: Int, answer: Block? = nil) {
                guard start < end else { return }
                let id = start == 0 ? visible.id : "block:\(visible.id.utf8.count):\(visible.id):\(start)"
                if answer != nil { lastAnswer = result.count }
                let time = answer?.completedAt.flatMap { $0 > 0 ? Date(timeIntervalSince1970: Double($0)) : nil }
                result.append(SessionMessage(id: id, role: .assistant, parts: Array(visible.parts[start..<end]),
                                             turnID: turn, isFinalAnswer: answer != nil, completedAt: time,
                                             isCommentary: commentary))
                start = end
            }
            for block in message.blocks where message.visiblePart(block) != nil {
                // The server keeps interrupted answer fragments as cancelled pending text.
                // Preserve their position outside the collapsed reasoning group.
                let fragment = block.content.isPendingText && block.status == "cancelled"
                let grouped = block.content.isCommentary && !fragment
                if commentary != grouped {
                    append(until: index)
                    commentary = grouped
                }
                if block.content.isFinalAnswer {
                    append(until: index)
                    append(until: index + 1, answer: block)
                }
                index += 1
            }
            append(until: index)
        }
        if let lastAnswer {
            let answer = result[lastAnswer]
            let usage = metrics.map {
                TurnMetrics(inputTokens: Int($0.usage.input_tokens), outputTokens: Int($0.usage.output_tokens),
                            totalTokens: Int($0.usage.total_tokens), modelRounds: Int($0.modelRounds),
                            toolCalls: Int($0.toolCalls), toolErrors: Int($0.toolErrors), durationMS: $0.durationMs.value)
            }
            result[lastAnswer] = SessionMessage(id: answer.id, role: .assistant, parts: answer.parts, turnID: turn,
                                                isFinalAnswer: true, isLastFinalAnswer: true,
                                                completedAt: answer.completedAt, metrics: usage)
        }
        return result
    }

    func visible(turn: String?, steering: SteeringStatus? = nil) throws -> SessionMessage? {
        guard turn == turnId else { throw ServiceError.invalidResponse }
        let displayRole: SessionMessage.Role
        switch role {
        case "user": displayRole = Self.isSubagentReport(messageId) ? .subagentReport : .user
        case "agent": displayRole = .assistant
        default: return nil
        }
        let parts = blocks.compactMap(visiblePart)
        guard !parts.isEmpty else { return nil }
        return SessionMessage(id: SessionMessage.projectedID(turnID: turnId, messageID: messageId), role: displayRole,
                              parts: parts, turnID: turnId, mode: displayRole == .user ? blocks.compactMap(\.content.mode).first : nil,
                              steering: steering)
    }
}

extension TurnProcessTiming {
    /// Match the Web process header. User input and the final answer have their
    /// own timestamps. A tool result updates the call instead of starting a row.
    static func project(_ messages: [WireMessage], metrics: GatewaySchema.AgentRunMetrics?,
                        status: String, interrupted: Bool = false, stopReason: GatewaySchema.AgentStopReason? = nil) -> Self {
        var first: Int64?
        var last: Int64 = 0
        var cancelled = false
        for message in messages where message.role != "user" {
            for block in message.blocks {
                switch block.content.type {
                case "assistantText" where block.content.isFinalAnswer: continue
                case "assistantText", "executionSummary", "reasoning", "toolCall", "toolResult",
                     "systemNotice", "contextCompaction": break
                default: continue
                }
                if block.content.result == nil, let start = block.startedAt, start > 0 {
                    first = min(first ?? start, start)
                }
                last = max(last, block.completedAt ?? 0)
                if block.status == "cancelled" { cancelled = true }
            }
        }
        let outcome: Outcome
        if interrupted { outcome = .interrupted }
        else if status == "failed" { outcome = .failed }
        else if status != "completed" && (status != "running" || cancelled) { outcome = .stopped }
        else { outcome = .worked }

        var duration = metrics?.durationMs.value
        if duration == nil, let first, last > first {
            let ms = UInt64(last - first).multipliedReportingOverflow(by: 1_000)
            if !ms.overflow { duration = ms.partialValue }
        }
        return Self(startedAt: first.map { Date(timeIntervalSince1970: Double($0)) },
                    durationMS: duration == 0 ? nil : duration, outcome: outcome,
                    endedNormally: stopReason == nil || stopReason == .endTurn)
    }
}
