import TalosModels
import TalosWire
import Foundation

extension GatewayClient {
    public func updates(sessionID: String, after: String?) -> AsyncThrowingStream<SessionSnapshot, Error> {
        updates(sessionID: sessionID, after: after, keepListening: false)
    }

    public func updates(sessionID: String, after: String?, keepListening: Bool) -> AsyncThrowingStream<SessionSnapshot, Error> {
        // Snapshots replace each other. Never discard individual wire deltas.
        AsyncThrowingStream(bufferingPolicy: .bufferingNewest(1)) { output in
            let task = Task {
                do {
                    let path = "/v1/sessions/\(try Self.component(sessionID))/events"
                    // A visible snapshot alone lacks the block IDs needed for deltas.
                    // Never apply an arbitrary cursor to a different baseline.
                    var state: SessionProjection
                    if let baseline = await resumePoint.take(sessionID: sessionID, after: after) {
                        state = baseline
                    } else {
                        state = try await projection(sessionID: sessionID)
                        output.yield(try state.snapshot)
                    }
                    try Task.checkCancellation()
                    do {
                        try await stream(path, after: state.cursor, state: &state, keepListening: keepListening, output: output)
                    } catch ServiceError.server(code: "eventCursorExpired") where state.cursor != nil {
                        // Rebuild once, without reusing the rejected cursor.
                        try Task.checkCancellation()
                        state = try await projection(sessionID: sessionID)
                        output.yield(try state.snapshot)
                        guard keepListening || state.activeID != nil else { output.finish(); return }
                        try await stream(path, after: nil, state: &state, keepListening: keepListening, output: output)
                    }
                    // EOF does not establish completion. The observer retries while active.
                    try Task.checkCancellation()
                    output.yield(try await snapshot(sessionID: sessionID))
                    output.finish()
                } catch {
                    output.finish(throwing: HTTPClient.failure(error))
                }
            }
            output.onTermination = { _ in task.cancel() }
        }
    }

    private func stream(_ path: String, after cursor: String?, state: inout SessionProjection, keepListening: Bool,
                        output: AsyncThrowingStream<SessionSnapshot, Error>.Continuation) async throws {
        let sessionID = state.sessionID
        var query = cursor.map { [URLQueryItem(name: "after_event_id", value: $0)] } ?? []
        if keepListening { query.append(URLQueryItem(name: "close_when_idle", value: "false")) }
        let frames: AsyncThrowingStream<ServerEvent, Error>
        if let routeManager {
            frames = try await routeManager.subscribeEvents(sessionID: sessionID, query: query)
        } else {
            frames = http.events(path, query: query)
        }
        for try await event in frames {
            try Task.checkCancellation()
            if event.event == "subscription/terminated" { break }
            if event.event == "session/activeTurnChanged" || event.event == "messageQueue/changed"
                || event.event == "automation/changed" {
                state = try await projection(sessionID: sessionID)
                if event.event == "messageQueue/changed" {
                    struct Change: Decodable { let revision: UInt64 }
                    state.queueRevision = (try? Self.decode(Data(event.data.utf8)) as Change)?.revision
                }
            } else if event.event?.hasPrefix("timeline/") == true {
                let record: TimelineRecord = try Self.decode(Data(event.data.utf8))
                switch try state.apply(record) {
                case .ignore: continue
                case .refresh: state = try await projection(sessionID: sessionID)
                case .publish:
                    // The pending key may have changed on a different client.
                    if state.waiting { state = try await projection(sessionID: sessionID) }
                }
            } else { continue }
            output.yield(try state.snapshot)
        }
    }
}

struct TimelineRecord: Decodable {
    struct Event: Decodable {
        private enum Keys: CodingKey { case type, data }
        struct Agent: Decodable {
            let identity: TurnIdentity
            let payload: Change
        }
        let agent: Agent?
        let notice: PrimaryNotice.Data?

        init(from decoder: Decoder) throws {
            let fields = try decoder.container(keyedBy: Keys.self)
            let type = try fields.decode(String.self, forKey: .type)
            notice = type == "systemNotice" ? try fields.decode(PrimaryNotice.Data.self, forKey: .data) : nil
            agent = type == "agent"
                ? try fields.decode(Agent.self, forKey: .data) : nil
        }
    }

    enum Change: Decodable {
        private enum Keys: CodingKey { case type, data, message, messageId, blockId, block, delta }
        case submitted(WireMessage)
        case message(WireMessage, completed: Bool)
        case metrics(GatewaySchema.AgentRunMetrics)
        case block(String, WireMessage.Block)
        case text(String, String, String)
        case progress(String, String, WireToolProgress)
        case compaction(String, String, GatewaySchema.AgentContextCompactionDelta)
        case waiting, refresh, hidden

        init(from decoder: Decoder) throws {
            let fields = try decoder.container(keyedBy: Keys.self)
            let type = try fields.decode(String.self, forKey: .type)
            switch type {
            case "steeringSubmitted": self = .submitted(try fields.decode(WireMessage.self, forKey: .data))
            case "metricsUpdated": self = .metrics(try fields.decode(GatewaySchema.AgentRunMetrics.self, forKey: .data))
            case "messageStarted":
                let data = try fields.nestedContainer(keyedBy: Keys.self, forKey: .data)
                self = .message(try data.decode(WireMessage.self, forKey: .message), completed: false)
            case "messageSnapshot", "messageCompleted":
                self = .message(try fields.decode(WireMessage.self, forKey: .data), completed: type == "messageCompleted")
            case "messageBlockStarted", "messageBlockCompleted":
                let data = try fields.nestedContainer(keyedBy: Keys.self, forKey: .data)
                self = .block(try data.decode(String.self, forKey: .messageId),
                              try data.decode(WireMessage.Block.self, forKey: .block))
            case "messageBlockDelta":
                let data = try fields.nestedContainer(keyedBy: Keys.self, forKey: .data)
                let delta = try data.nestedContainer(keyedBy: Keys.self, forKey: .delta)
                switch try delta.decode(String.self, forKey: .type) {
                case "text":
                    self = .text(try data.decode(String.self, forKey: .messageId),
                                 try data.decode(String.self, forKey: .blockId),
                                 try delta.decode(String.self, forKey: .data))
                case "contextCompaction":
                    self = .compaction(try data.decode(String.self, forKey: .messageId),
                                       try data.decode(String.self, forKey: .blockId),
                                       try delta.decode(GatewaySchema.AgentContextCompactionDelta.self, forKey: .data))
                case "toolProgress":
                    self = .progress(try data.decode(String.self, forKey: .messageId),
                                     try data.decode(String.self, forKey: .blockId),
                                     try delta.decode(WireToolProgress.self, forKey: .data))
                default: self = .hidden
                }
            case "waitingForInput": self = .waiting
            case "turnStarted", "turnCompleted", "turnFailed": self = .refresh
            default: self = .hidden
            }
        }
    }

    let eventId: String
    let eventSeq: UInt64
    let event: Event
}

extension SessionProjection {
    enum Action { case refresh, publish, ignore }

    mutating func apply(_ record: TimelineRecord) throws -> Action {
        guard record.eventSeq > sequence else { return .ignore }
        guard record.eventSeq == sequence + 1 else { return .refresh }
        if let notice = record.event.notice {
            guard notice.identity.sessionId == sessionID else { throw ServiceError.invalidResponse }
            if notice.notice.content.type == "primaryOutcome" { return .refresh }
            if let id = notice.notice.content.withdrawnID {
                guard !id.isEmpty else { throw ServiceError.invalidResponse }
                guard notice.identity.turnId == activeID else { return .refresh }
                pendingSteering.removeAll { $0.messageId == id }
            }
        }
        if let agent = record.event.agent {
            guard agent.identity.sessionId == sessionID else { throw ServiceError.invalidResponse }
            guard agent.identity.turnId == activeID else { return .refresh }
            switch agent.payload {
            case .refresh: return .refresh
            case .waiting: waiting = true
            case .metrics(let metrics): liveMetrics = metrics
            case .submitted(let message):
                guard message.turnId == activeID, message.isSteeringCandidate else { throw ServiceError.invalidResponse }
                if !pendingSteering.contains(where: { $0.messageId == message.messageId }),
                   !live.contains(where: { $0.messageId == message.messageId }) {
                    pendingSteering.append(message)
                }
            case .message(let message, let completed):
                guard message.turnId == activeID else { throw ServiceError.invalidResponse }
                if pendingSteering.contains(where: { $0.messageId == message.messageId }) {
                    guard message.role == "user" else { throw ServiceError.invalidResponse }
                    guard completed else { break }
                    pendingSteering.removeAll { $0.messageId == message.messageId }
                }
                if let index = live.firstIndex(where: { $0.messageId == message.messageId }) {
                    live[index] = message
                } else { live.append(message) }
            case .block(let id, let block):
                guard let i = live.firstIndex(where: { $0.messageId == id }) else { return .refresh }
                if let j = live[i].blocks.firstIndex(where: { $0.blockId == block.blockId }) {
                    live[i].blocks[j] = block
                } else { live[i].blocks.append(block) }
            case .text(let id, let blockID, let text):
                guard let i = live.firstIndex(where: { $0.messageId == id }),
                      let j = live[i].blocks.firstIndex(where: { $0.blockId == blockID })
                else { return .refresh }
                if ["assistantText", "executionSummary"].contains(live[i].blocks[j].content.type) {
                    live[i].blocks[j].content.text?.append(text)
                } else if live[i].role == "agent", live[i].blocks[j].content.type == "reasoning" {
                    live[i].blocks[j].content.publicReasoning?.append(text)
                }
            case .compaction(let id, let blockID, let delta):
                guard let i = live.firstIndex(where: { $0.messageId == id }),
                      let j = live[i].blocks.firstIndex(where: { $0.blockId == blockID }),
                      var data = live[i].blocks[j].content.compaction else { return .refresh }
                if let stage = delta.stage.value { data.stage = stage }
                if let outcome = delta.outcome.value { data.outcome = .value(outcome) }
                if let message = delta.message.value {
                    data.message = .value(message)
                    live[i].blocks[j].content.notice = message
                }
                live[i].blocks[j].content.compaction = data
            case .progress(let id, let blockID, let progress):
                guard let i = live.firstIndex(where: { $0.messageId == id }),
                      let j = live[i].blocks.firstIndex(where: { $0.blockId == blockID }),
                      live[i].blocks[j].content.call != nil else { return .refresh }
                live[i].blocks[j].content.call?.observe(progress)
            case .hidden: break
            }
        }
        sequence = record.eventSeq
        cursor = record.eventId
        return .publish
    }
}
