package love.talos.sdk

enum class TurnFailureReason {
    MISSING_DECISION, INVALID_DECISION, STALE_DECISION, DECISION_TOO_LONG, ATTACHMENT,
    CODEX_THREAD_ACTIVE_WRITER,
    ACP_OPERATION, AUTHENTICATION, UNAVAILABLE, PERMISSION, TIMEOUT, LIMIT, CONTEXT,
    MODEL_NOT_CONFIGURED, CANCELLED, INVALID_REQUEST, UNKNOWN,
}

// The gateway uses invalidRequest for several distinct Primary failures. Match only
// its reviewed public explanations. Do not infer causes from model or tool text.
internal val Completed.Error.reason: TurnFailureReason
    get() = when {
        code == "conflict" && localization?.string("type") == "codexThreadActiveWriter" ->
            TurnFailureReason.CODEX_THREAD_ACTIVE_WRITER
        message == "ACP Agent operation failed" -> TurnFailureReason.ACP_OPERATION
        message == "ACP Agent authentication required" -> TurnFailureReason.AUTHENTICATION
        message == "ACP Agent operation was cancelled" -> TurnFailureReason.CANCELLED
        localization?.string("type") == "modelNotConfigured" -> TurnFailureReason.MODEL_NOT_CONFIGURED
        else -> when (code) {
            "cancelled" -> TurnFailureReason.CANCELLED
            "timeout" -> TurnFailureReason.TIMEOUT
            "providerAuthenticationRequired", "unauthenticated" -> TurnFailureReason.AUTHENTICATION
            "providerUnavailable", "serviceUnavailable" -> TurnFailureReason.UNAVAILABLE
            "permissionDenied" -> TurnFailureReason.PERMISSION
            "sessionBudgetExceeded", "usageLimitExceeded" -> TurnFailureReason.LIMIT
            "contextWindowExceeded" -> TurnFailureReason.CONTEXT
            "fileInputRejected", "unsupportedAttachment", "unsupportedMediaType" -> TurnFailureReason.ATTACHMENT
            "invalidRequest", null -> when (message) {
                "The Agent ended without a decision." -> TurnFailureReason.MISSING_DECISION
                "The Agent decision exceeded the size limit." -> TurnFailureReason.DECISION_TOO_LONG
                "The Agent selected an unavailable attachment." -> TurnFailureReason.ATTACHMENT
                "The Agent could not complete this request due to an invalid decision.",
                "The Agent returned an invalid decision." -> TurnFailureReason.INVALID_DECISION
                "The Agent decision is no longer valid." -> TurnFailureReason.STALE_DECISION
                else -> if (code == null) TurnFailureReason.UNKNOWN else TurnFailureReason.INVALID_REQUEST
            }
            else -> TurnFailureReason.UNKNOWN
        }
    }
