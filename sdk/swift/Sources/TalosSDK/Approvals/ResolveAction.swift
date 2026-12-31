import TalosModels
import Foundation

extension GatewayClient {
    public func resolve(_ action: PendingAction, response: ActionResponse) async throws {
        let body = try Self.responseBody(action, response: response)
        let route = try GatewayRoute.sessionActiveTurn(action.sessionID)
        let active: ActiveResponse = try await get(route)
        let identity = TurnIdentity(sessionId: action.sessionID, turnId: action.turnID)
        guard let turn = active.activeTurn, turn.identity == identity, turn.cancellationRequested != true,
              turn.state == "waitingForInput",
              let current = try turn.pendingInput?.domain(sessionID: turn.identity.sessionId,
                                                          turnID: turn.identity.turnId),
              current == action, current.allows(response) else { throw ServiceError.invalidRequest }

        try Task.checkCancellation()
        let data = try await http.request(.turnInput, body: body)
        let receipt: InputReceipt = try Self.decode(data)
        guard receipt.identity == identity, receipt.messageId == "msg_action_\(action.actionID)",
              !receipt.requestId.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        else { throw ServiceError.invalidResponse }
    }

    static func responseBody(_ action: PendingAction, response: ActionResponse) throws -> Data {
        guard action.allows(response) else { throw ServiceError.invalidRequest }
        let value: [String: Any]
        switch response {
        case .decision(let decision):
            value = ["type": "sandboxApproval", "response": decision.rawValue]
        case .option(let id):
            let type: String
            if case .permission = action.request { type = "externalPermission" } else { type = "question" }
            value = ["type": type, "response": ["type": "selectedOption", "optionId": id]]
        case .answer(let text):
            value = ["type": "question", "response": ["type": "freeForm", "text": text]]
        case .cancelPermission:
            value = ["type": "externalPermission", "response": ["type": "cancelled"]]
        }
        let body: [String: Any] = [
            "identity": ["sessionId": action.sessionID, "turnId": action.turnID],
            "input": ["type": "userActionResponse", "actionId": action.actionID, "response": value],
            "clientRequestId": NSNull()
        ]
        return try JSONSerialization.data(withJSONObject: body)
    }
}

private struct InputReceipt: Decodable {
    let identity: TurnIdentity
    let requestId: String
    let messageId: String
}
