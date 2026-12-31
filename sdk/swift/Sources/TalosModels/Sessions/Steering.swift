public enum SteeringStatus: Equatable, Codable, Sendable {
    case pending(messageID: String)
    case undelivered
}

public enum WithdrawalOutcome: String, Decodable, Sendable {
    case withdrawn, alreadyWithdrawn, alreadyDelivered, turnEnded
}

public protocol SteeringServing: Sendable {
    func withdrawInput(sessionID: String, turnID: String, messageID: String,
                       requestID: String) async throws -> WithdrawalOutcome
}
