package love.talos.sdk

import love.talos.sdk.generated.ActiveTurnSnapshot
import love.talos.sdk.generated.SessionActiveTurnRequest
import love.talos.sdk.generated.StartTurnRequest
import love.talos.sdk.generated.StartTurnResponse

sealed interface TurnStartResult {
    class Acknowledged(val response: StartTurnResponse) : TurnStartResult

    /** An active turn is a reconciliation candidate, not proof that this request was admitted. */
    class Uncertain(val cause: TalosException, val activeTurn: ActiveTurnSnapshot?) : TurnStartResult
}

/** Submit once. If transport fails, inspect the same session without repeating the write. */
suspend fun GatewayClient.startTurnWithReconciliation(request: StartTurnRequest): TurnStartResult {
    val api = typed
    val ack = try {
        api.turnStart(request)
    } catch (error: TalosException) {
        if (error.reason != TalosException.Reason.NETWORK && error.reason != TalosException.Reason.UNAVAILABLE) {
            throw error
        }
        val active = api.sessionActiveTurn(SessionActiveTurnRequest(request.sessionId)).activeTurn
        if (active != null) Identity(active.identity.sessionId, active.identity.turnId).checked(request.sessionId)
        return TurnStartResult.Uncertain(error, active)
    }
    if (ack.sessionId != request.sessionId || ack.turnId.isBlank()) fail()
    return TurnStartResult.Acknowledged(ack)
}
