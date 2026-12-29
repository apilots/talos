import Foundation
import TalosModels

extension WireMessage {
    // Only the runtime assigns this ID prefix. Report text is untrusted.
    static func isSubagentReport(_ id: String) -> Bool { id.hasPrefix("msg_subagent_report_") }

    var isSteeringCandidate: Bool {
        role == "user" && !messageId.isEmpty && !Self.isSubagentReport(messageId)
    }

    static func steeringRows(_ pending: [Self], turn: String?, excluding canonical: [Self],
                             ended: Bool) throws -> [SessionMessage] {
        guard !pending.isEmpty else { return [] }
        var seen = Set(canonical.map(\.messageId))
        return try pending.compactMap { message in
            guard message.turnId == turn, message.isSteeringCandidate else { throw ServiceError.invalidResponse }
            guard seen.insert(message.messageId).inserted else { return nil }
            return try message.visible(turn: turn, steering: ended ? .undelivered : .pending(messageID: message.messageId))
        }
    }
}

extension GatewayClient: SteeringServing {
    public func withdrawInput(sessionID: String, turnID: String, messageID: String,
                              requestID: String) async throws -> WithdrawalOutcome {
        struct Request: Encodable {
            let identity: TurnIdentity
            let messageId, clientRequestId: String
        }
        struct Receipt: Decodable {
            let identity: TurnIdentity
            let messageId: String
            let revision: UInt64
            let outcome: WithdrawalOutcome
        }
        guard [sessionID, turnID, messageID, requestID].allSatisfy({ !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }),
              !WireMessage.isSubagentReport(messageID) else { throw ServiceError.invalidRequest }
        let identity = TurnIdentity(sessionId: sessionID, turnId: turnID)
        let request = Request(identity: identity, messageId: messageID, clientRequestId: requestID)
        let route = GatewayRoute("POST", "/v1/turns/input/withdraw", .json, .computer)
        let receipt: Receipt = try Self.decode(try await http.request(route, body: JSONEncoder().encode(request)))
        guard receipt.identity == identity, receipt.messageId == messageID else { throw ServiceError.invalidResponse }
        return receipt.outcome
    }
}
