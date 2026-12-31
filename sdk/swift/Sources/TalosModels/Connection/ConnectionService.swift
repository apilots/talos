import Foundation

public protocol ConnectionService: Sendable {
    func checkService() async throws
    func startLogin() async throws -> LoginAttempt
    func pollLogin(id: String) async throws -> LoginResult
    func cancelLogin(id: String) async throws
    func verify(_ credential: Credential) async throws -> Credential
    func computers(_ credential: Credential) async throws -> [Computer]
    func logout(_ credential: Credential) async throws
}

public struct Account: Equatable, Codable, Sendable {
    public let id: String
    public let username: String

    public init(id: String, username: String) {
        self.id = id
        self.username = username
    }
}

public struct Credential: Equatable, Codable, Sendable, CustomStringConvertible, CustomDebugStringConvertible {
    public let account: Account
    public let token: String

    public init(account: Account, token: String) {
        self.account = account
        self.token = token
    }

    public var description: String { "Credential(redacted)" }
    public var debugDescription: String { description }
}

public struct Computer: Identifiable, Hashable, Sendable {
    public let id: String
    public let name: String
    public let available: Bool

    public init(id: String, name: String, available: Bool) {
        self.id = id
        self.name = name
        self.available = available
    }
}

public struct LoginAttempt: Equatable, Sendable {
    public let id: String
    public let url: URL
    public let userCode: String
    public let expiresAt: Date
    public let interval: TimeInterval

    public init(id: String, url: URL, userCode: String, expiresAt: Date, interval: TimeInterval) {
        self.id = id
        self.url = url
        self.userCode = userCode
        self.expiresAt = expiresAt
        self.interval = interval
    }
}

public enum LoginResult: Equatable, Sendable {
    case pending(interval: TimeInterval)
    /// The browser has approved the grant. Verify it with the service before persisting or opening the directory.
    case authenticated(Credential)
    case denied
    case expired
}

public enum ServiceError: Error, Equatable, Sendable {
    case unauthorized
    case forbidden
    case unavailable
    case invalidRequest
    case invalidResponse
    case server(code: String)
    case network
}
