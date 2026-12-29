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
    let event: Event

    func receipt(for identity: TurnIdentity) throws -> AgentReceipt? {
        guard event.type == "systemNotice", let data = event.data,
              let outcome = data.notice.content.outcome else { return nil }
        guard data.identity == identity, !eventId.isEmpty else { throw ServiceError.invalidResponse }
        return AgentReceipt(id: eventId, turnID: identity.turnId, requestID: outcome.requestId ?? "",
                            kind: outcome.kind, agentIDs: outcome.agentIds ?? [], fileIDs: outcome.fileIds ?? [],
                            text: outcome.kind == "reply" ? outcome.text : nil,
                            occurredAt: data.occurredAt.map { Date(timeIntervalSince1970: $0) })
    }
}
