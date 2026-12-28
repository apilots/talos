import TalosModels

/// Account credentials belong to one service origin and never to a Computer.
@MainActor
public protocol CredentialVault {
    func read() throws -> Credential?
    func save(_ credential: Credential) throws
    func clear() throws
}
