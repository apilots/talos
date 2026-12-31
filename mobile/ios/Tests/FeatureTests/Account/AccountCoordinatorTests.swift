import TalosModels
@testable import AccountFeature
import Foundation
import Testing

private let owner = Credential(account: Account(id: "u1", username: "Mina"), token: "fixture")
private let online = Computer(id: "a", name: "Laptop", available: true)
private let offline = Computer(id: "b", name: "Desktop", available: false)

@MainActor
private final class MemoryVault: CredentialVault {
    var saved: Credential?
    var locked = false
    var removed: [String] = []

    func read() throws -> Credential? {
        guard !locked else { throw ServiceError.unavailable }
        return saved
    }

    func save(_ credential: Credential) throws {
        guard !locked else { throw ServiceError.unavailable }
        saved = credential
    }

    func clear() throws {
        guard !locked else { throw ServiceError.unavailable }
        saved = nil
    }
}

@MainActor
private final class Directory: ConnectionService {
    var results: [LoginResult] = [.pending(interval: 2), .authenticated(owner)]
    var devices = [online, offline]
    var verified = owner
    var unavailable = false
    var expired = false
    var verificationCount = 0
    var gate: CheckedContinuation<Void, Never>?
    var suspendPoll = false
    var cancelled = false
    var loggedOut: [Credential] = []

    var healthUnavailable = false
    func checkService() async throws {
        if healthUnavailable { throw ServiceError.network }
    }
    func startLogin() async throws -> LoginAttempt {
        LoginAttempt(id: "one", url: URL(string: "https://cloud.example.invalid/login")!,
                     userCode: "TEST", expiresAt: Date(timeIntervalSince1970: expired ? 1 : 100), interval: 1)
    }
    func pollLogin(id: String) async throws -> LoginResult {
        if suspendPoll { await withCheckedContinuation { gate = $0 } }
        guard !results.isEmpty else { throw ServiceError.invalidResponse }
        return results.removeFirst()
    }
    func cancelLogin(id: String) async throws { cancelled = id == "one" }
    func verify(_ credential: Credential) async throws -> Credential {
        verificationCount += 1
        return verified
    }
    func computers(_ credential: Credential) async throws -> [Computer] {
        guard !unavailable else { throw ServiceError.network }
        return devices
    }
    func logout(_ credential: Credential) async throws {
        loggedOut.append(credential)
        if unavailable { throw ServiceError.network }
    }
}

@MainActor
struct AccountCoordinatorTests {
    private let service = Directory()
    private let vault = MemoryVault()
    private var coordinator: AccountCoordinator {
        AccountCoordinator(service: service, vault: vault, clearDrafts: { [vault] in vault.removed.append($0) },
                           now: { Date(timeIntervalSince1970: 2) }, wait: { _ in })
    }

    private func until(_ ready: () -> Bool) async throws {
        let deadline = ContinuousClock.now.advanced(by: .seconds(3))
        while !ready(), ContinuousClock.now < deadline { await Task.yield() }
        try #require(ready())
    }

    @Test func hostRefreshFailurePreservesTheChatAndBlocksStaleSwitches() async throws {
        vault.saved = owner
        let account = coordinator
        account.restore()
        try await until { account.phase == .directory }
        account.select(online)
        let epoch = account.sessionEpoch
        let second = Computer(id: "other", name: "Studio", available: true)
        service.devices = [online, second]
        service.unavailable = true
        account.refreshHosts()
        try await until { !account.isRefreshing }
        #expect(account.phase == .home)
        #expect(account.directoryError)
        account.switchHost(second)
        #expect(account.sessionEpoch == epoch)
        #expect(account.selected == online)
        service.unavailable = false
        account.refreshHosts()
        try await until { !account.isRefreshing }
        #expect(!account.directoryError)
        account.switchHost(second)
        #expect(account.selected == second)
        #expect(account.sessionEpoch != epoch)
    }

    @Test func checkingServiceDoesNotChangeTheActiveSession() async throws {
        vault.saved = owner
        let account = coordinator
        account.restore()
        try await until { account.phase == .directory }
        account.select(online)
        let scope = account.sessionEpoch
        service.healthUnavailable = true
        await #expect(throws: ServiceError.network) { try await account.checkConnection() }
        #expect(account.sessionReady)
        service.healthUnavailable = false
        try await account.checkConnection()
        #expect(account.sessionEpoch == scope)
        #expect(account.selected == online)
        #expect(account.credential == owner)
        #expect(service.verificationCount == 1)
    }

    @Test func browserReturnAndSelection() async throws {
        let account = coordinator
        account.restore()
        #expect(account.phase == .signedOut)
        account.signIn { url in
            #expect(url.host == "cloud.example.invalid")
            account.setForeground(false)
            return true
        }
        try await until { account.phase == .waiting }
        #expect(vault.saved == nil)
        account.setForeground(true)
        try await until { account.phase == .directory }
        #expect(vault.saved == owner)
        #expect(service.results.isEmpty)
        account.select(offline)
        account.select(Computer(id: "x", name: "Missing", available: true))
        #expect(account.selected == nil)
        account.select(online)
        #expect(account.sessionReady)
        let scope = account.sessionEpoch
        account.showDirectory()
        try await until { !account.isRefreshing }
        #expect(account.sessionEpoch != scope)
        #expect(account.phase == .directory)
        account.select(online)
        account.setForeground(false)
        service.devices = [offline]
        account.setForeground(true)
        #expect(!account.sessionReady)
        try await until { account.phase == .directory }
        #expect(account.selected == nil)
        #expect(service.verificationCount == 2)
    }

    @Test func lateGrantAfterCancellation() async throws {
        let account = coordinator
        service.results = [.authenticated(owner)]
        service.suspendPoll = true
        account.signIn { _ in false }
        try await until { service.gate != nil }
        #expect(account.browserFailed)
        account.cancelLogin()
        service.gate?.resume()
        try await until { service.cancelled && service.results.isEmpty && service.loggedOut == [owner] }
        #expect(account.phase == .signedOut)
        #expect(vault.saved == nil)
        #expect(service.verificationCount == 0)
    }

    @Test func deniedThenExpired() async throws {
        let account = coordinator
        service.results = [.denied]
        account.signIn { _ in true }
        try await until { account.phase == .failure(.denied) }
        service.expired = true
        account.retry { _ in true }
        try await until { account.phase == .failure(.expired) }
        #expect(account.attempt == nil)
        #expect(vault.saved == nil)
    }

    @Test func changedIdentityCannotOpenDirectory() async throws {
        vault.saved = owner
        service.verified = Credential(account: Account(id: "another", username: "Other"), token: "fixture")
        let account = coordinator
        account.restore()
        try await until { account.phase == .failure(.invalidSession) }
        #expect(account.computers.isEmpty)
        #expect(vault.saved == nil)
        #expect(vault.removed == [owner.account.id])
    }

    @Test func foregroundRetryRestoresTheSameComputerOnlyAfterVerification() async throws {
        vault.saved = owner
        let account = coordinator
        account.restore()
        try await until { account.phase == .directory }
        account.select(online)
        let scope = account.sessionEpoch

        account.setForeground(false)
        service.healthUnavailable = true
        account.setForeground(true)
        try await until { account.phase == .failure(.service) }
        #expect(!account.sessionReady)
        #expect(service.verificationCount == 1)

        service.healthUnavailable = false
        account.retry { _ in false }
        #expect(!account.sessionReady)
        try await until { account.sessionReady }
        #expect(service.verificationCount == 2)
        #expect(account.selected == online)
        #expect(account.sessionEpoch == scope)
        #expect(vault.removed.isEmpty)
    }

    @Test func foregroundRetryAfterKeychainChange() async throws {
        vault.saved = owner
        let account = coordinator
        account.restore()
        try await until { account.phase == .directory }
        account.select(online)
        let scope = account.sessionEpoch
        service.healthUnavailable = true
        account.setForeground(false)
        account.setForeground(true)
        #expect(!account.sessionReady)
        try await until { account.phase == .failure(.service) }
        #expect(account.selected == online)
        #expect(account.credential == owner)

        vault.locked = true
        account.retry { _ in false }
        #expect(account.phase == .failure(.storage))
        #expect(vault.removed.isEmpty)

        let other = Credential(account: Account(id: "u2", username: "Lin"), token: "fixture2")
        vault.locked = false
        vault.saved = other
        service.verified = other
        service.healthUnavailable = false
        account.retry { _ in false }
        try await until { account.phase != .connecting }
        #expect(account.phase == .directory)
        #expect(account.credential == other)
        #expect(vault.saved == other)
        #expect(account.selected == nil)
        #expect(account.sessionEpoch != scope)
        #expect(vault.removed == [owner.account.id])
    }

    @Test func missingKeychainEntryClearsThePreviousScope() async throws {
        vault.saved = owner
        let account = coordinator
        account.restore()
        try await until { account.phase == .directory }
        account.select(online)
        let scope = account.sessionEpoch
        vault.saved = nil
        account.restore()
        #expect(account.phase == .signedOut)
        #expect(account.credential == nil)
        #expect(account.selected == nil)
        #expect(account.computers.isEmpty)
        #expect(account.sessionEpoch != scope)
        #expect(vault.removed == [owner.account.id])
    }

    @Test func lockedVaultAndOfflineLogout() async throws {
        vault.saved = owner
        vault.locked = true
        let account = coordinator
        account.restore()
        #expect(account.phase == .failure(.storage))
        #expect(vault.saved == owner)
        vault.locked = false
        account.retry { _ in false }
        try await until { account.phase == .directory }
        service.unavailable = true
        account.refresh()
        try await until { account.directoryError }
        account.select(online)
        #expect(account.selected == nil)
        vault.locked = true
        account.signOut()
        #expect(account.phase == .failure(.cleanup))
        #expect(account.credential == nil)
        try await until { account.localLogoutOnly }
        vault.locked = false
        account.retry { _ in false }
        #expect(account.phase == .signedOut)
        #expect(vault.saved == nil)
        #expect(vault.removed == ["u1"])
    }

    @Test func noComputersAndRecovery() async throws {
        service.devices = []
        let account = coordinator
        vault.locked = true
        account.signIn { _ in true }
        try await until { account.phase == .failure(.storage) }
        #expect(account.credential == nil)
        vault.locked = false
        account.retry { _ in false }
        try await until { account.phase == .directory }
        #expect(account.computers.isEmpty)
        service.devices = [online]
        account.refresh()
        try await until { account.computers == [online] }
        account.select(online)
        #expect(account.phase == .home)
    }
}
