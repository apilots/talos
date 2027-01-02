import TalosModels

/// Primary decisions share one invalidRequest code. Only known public reasons
/// cross the model boundary. Never surface provider messages or decision JSON.
struct TurnError: Decodable {
    struct Localization: Decodable { let type: String? }
    let code: String?
    let message: String?
    let localization: Localization?

    private enum Keys: CodingKey { case error, code, message, localization }

    init(from decoder: Decoder) throws {
        if let text = try? decoder.singleValueContainer().decode(String.self) {
            code = nil
            message = text
            localization = nil
            return
        }
        let fields = try decoder.container(keyedBy: Keys.self)
        if let nested = try fields.decodeIfPresent(TurnError.self, forKey: .error) {
            self = nested
            return
        }
        code = try fields.decodeIfPresent(String.self, forKey: .code)
        message = try fields.decodeIfPresent(String.self, forKey: .message)
        localization = try fields.decodeIfPresent(Localization.self, forKey: .localization)
    }

    var reason: TurnFailureReason {
        if code == "conflict", localization?.type == "codexThreadActiveWriter" { return .codexThreadActiveWriter }
        if message == "ACP Agent operation failed" { return .acpOperation }
        if message == "ACP Agent authentication required" { return .authentication }
        if message == "ACP Agent operation was cancelled" { return .cancelled }
        if localization?.type == "modelNotConfigured" { return .modelNotConfigured }
        switch code {
        case "cancelled": return .cancelled
        case "timeout": return .timeout
        case "providerAuthenticationRequired": return .authentication
        case "providerUnavailable", "serviceUnavailable": return .unavailable
        case "permissionDenied": return .permission
        case "sessionBudgetExceeded", "usageLimitExceeded": return .limit
        case "contextWindowExceeded": return .context
        case "fileInputRejected", "unsupportedAttachment", "unsupportedMediaType": return .attachment
        case "invalidRequest", nil:
            switch message {
            case "The Agent ended without a decision.": return .missingDecision
            case "The Agent decision exceeded the size limit.": return .decisionTooLong
            case "The Agent selected an unavailable attachment.": return .attachment
            case "The Agent could not complete this request due to an invalid decision.",
                 "The Agent returned an invalid decision.": return .invalidDecision
            case "The Agent decision is no longer valid.": return .staleDecision
            default: return code == nil ? .unknown : .invalidRequest
            }
        default: return .unknown
        }
    }
}
