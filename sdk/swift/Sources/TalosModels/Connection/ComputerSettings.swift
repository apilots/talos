import Foundation

public enum SessionMessageSendPolicy: String, CaseIterable, Sendable {
    case queue, steer
}

public protocol ComputerSettingsServing: Sendable {
    func profileUsage() async throws -> ProfileUsage
    func sessionMessageSendPolicy() async throws -> SessionMessageSendPolicy
    func updateMessagePolicy(_ policy: SessionMessageSendPolicy, replacing previous: SessionMessageSendPolicy) async throws
    func workspaceIdentity() async throws -> WorkspaceIdentity
}

public struct WorkspaceIdentity: Sendable {
    public let path: String
    public let content: String?

    public init(path: String, content: String?) {
        self.path = path
        self.content = content
    }
}

public struct ProfileUsage: Sendable {
    public struct Model: Sendable {
        public let provider: String
        public let name: String
        public let tokens: UInt32?

        public init(provider: String, name: String, tokens: UInt32?) {
            self.provider = provider
            self.name = name
            self.tokens = tokens
        }
    }

    public struct Day: Sendable {
        public let date: String
        public let tokens: UInt32?

        public init(date: String, tokens: UInt32?) {
            self.date = date
            self.tokens = tokens
        }
    }

    public let days: [Day]
    public let models: [Model]
    public let cacheReads: UInt32?

    /// Interpret date labels in a fixed calendar to avoid skew from the phone's timezone and DST.
    public init(asOf: String, daily: [Day], models: [Model], cacheReads: UInt32?) throws {
        let format = DateFormatter()
        format.locale = Locale(identifier: "en_US_POSIX")
        format.calendar = Calendar(identifier: .gregorian)
        format.timeZone = TimeZone(secondsFromGMT: 0)
        format.dateFormat = "yyyy-MM-dd"
        guard let end = format.date(from: asOf), format.string(from: end) == asOf else {
            throw ServiceError.invalidResponse
        }
        var indexed: [String: Day] = [:]
        for day in daily {
            guard indexed.updateValue(day, forKey: day.date) == nil else { throw ServiceError.invalidResponse }
        }
        days = (0..<28).reversed().map { offset in
            let date = format.string(from: end.addingTimeInterval(-Double(offset) * 86400))
            return indexed[date] ?? Day(date: date, tokens: nil)
        }
        self.models = models
        self.cacheReads = cacheReads
    }
}
