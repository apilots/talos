import Foundation
import TalosModels

struct PrimaryNotice: Decodable {
    struct Outcome: Decodable {
        let kind: String
        let requestId: String?
        let agentIds: [String]?
        let fileIds: [String]?
        let text: String?
        let error: TurnError?
    }

    struct Content: Decodable {
        enum Keys: CodingKey { case type, data }
        let type: String
        let outcome: Outcome?
        let withdrawnID: String?

        init(from decoder: Decoder) throws {
            let fields = try decoder.container(keyedBy: Keys.self)
            type = try fields.decode(String.self, forKey: .type)
            withdrawnID = type == "steeringWithdrawn" ? try fields.decode(String.self, forKey: .data) : nil
            outcome = type == "primaryOutcome" ? try fields.decode(Outcome.self, forKey: .data) : nil
        }
    }

    struct Data: Decodable {
        struct Notice: Decodable { let content: Content }
        let identity: TurnIdentity
        let notice: Notice
        let occurredAt: Double?
    }

    struct Event: Decodable {
        enum Keys: CodingKey { case type, data }
        let type: String
        let data: Data?

        init(from decoder: Decoder) throws {
            let fields = try decoder.container(keyedBy: Keys.self)
            type = try fields.decode(String.self, forKey: .type)
            data = type == "systemNotice" ? try fields.decode(Data.self, forKey: .data) : nil
        }
    }

    let eventId: String
    let eventSeq: UInt64?
    let event: Event

    func receipt(for identity: TurnIdentity, messages: [WireMessage] = []) throws -> AgentReceipt? {
        guard event.type == "systemNotice", let data = event.data,
              let outcome = data.notice.content.outcome else { return nil }
        guard data.identity == identity, !eventId.isEmpty else { throw ServiceError.invalidResponse }
        // An in-place stop/activity update retains the public acknowledgement.
        let text = outcome.kind == "failed" ? nil : outcome.text.flatMap { $0.allSatisfy(\.isWhitespace) ? nil : $0 }
        // The public answer is keyed by the notice sequence, even when an earlier
        // assistant message in this turn has the same text.
        let prefix = "primary-outcome:\(identity.turnId):"
        let messageID = eventSeq.map { prefix + String($0) } ?? messages.first {
            $0.turnId == identity.turnId && $0.role == "agent" && $0.messageId.hasPrefix(prefix)
        }?.messageId
        return AgentReceipt(id: eventId, turnID: identity.turnId, requestID: outcome.requestId ?? "",
                            kind: outcome.kind, agentIDs: outcome.agentIds ?? [], fileIDs: outcome.fileIds ?? [],
                            text: text,
                            occurredAt: data.occurredAt.map { Date(timeIntervalSince1970: $0) },
                            messageID: messageID)
    }
}

extension HistoryPage.Turn {
    // The wire result also says "completed" for handoff, activity and stopped.
    var primaryCompletion: PrimaryCompletion? {
        guard result.status == "completed" || result.status == "failed",
              result.result.failure?.reason != .cancelled else { return nil }
        let notice = notices?.last { $0.event.data?.notice.content.outcome != nil }?.event.data
        let outcome = notice?.notice.content.outcome
        guard outcome?.error?.reason != .cancelled,
              let time = completedAt ?? notice?.occurredAt else { return nil }
        let failed = result.status == "failed" || outcome?.kind == "failed"
        let delivered = outcome?.kind == "reply" && (outcome?.fileIds?.isEmpty == false ||
            outcome?.text?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty == false)
        guard failed || delivered else { return nil }
        return PrimaryCompletion(turnID: identity.turnId, occurredAt: Date(timeIntervalSince1970: time), failed: failed)
    }
}
