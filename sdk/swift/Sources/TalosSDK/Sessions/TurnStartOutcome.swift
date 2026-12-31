import TalosModels
import TalosWire

public enum TurnStartOutcome: Sendable {
    case acknowledged(Wire.StartTurnResponse)
    /// An active turn in the same session is evidence, not confirmation of this request.
    case uncertain(observedTurnID: String?)
}

extension GatewayAPI {
    /// Dispatch once. If the response is lost, inspect the session without retrying the write.
    /// Keep the original client request ID for any subsequent reconciliation.
    public func startTurnWithReconciliation(_ request: Wire.StartTurnRequest) async throws -> TurnStartOutcome {
        do {
            return .acknowledged(try await turnStart(request))
        } catch ServiceError.network {
            try Task.checkCancellation()
            let sessionID = request.sessionId
            let active = try await sessionActiveTurn(.init(sessionId: sessionID))
            let identity = active.activeTurn.value?.identity
            if let identity, identity.sessionId != sessionID || identity.turnId.isEmpty {
                throw ServiceError.invalidResponse
            }
            return .uncertain(observedTurnID: identity?.turnId)
        }
    }
}
