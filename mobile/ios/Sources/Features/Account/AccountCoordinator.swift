import TalosModels
import Foundation
import Observation

/// Every operation captures its account epoch. Cancellation alone cannot exclude a late HTTP result.
@MainActor @Observable
public final class AccountCoordinator {
    public enum Phase: Equatable {
        case starting, signedOut, connecting, waiting, directory, home
        case failure(Failure)
    }

    public enum Failure: Equatable {
        case service, denied, expired, access, storage, cleanup, invalidSession
    }

    public private(set) var phase: Phase = .starting
    public private(set) var computers: [Computer] = []
    public private(set) var selected: Computer?
    public private(set) var credential: Credential?
    public private(set) var attempt: LoginAttempt?
    public private(set) var isRefreshing = false
    public private(set) var browserFailed = false
    public private(set) var directoryError = false
    public private(set) var localLogoutOnly = false
    public private(set) var verifying = false
    var sessionReady: Bool { foreground && !verifying && phase == .home }
    public private(set) var sessionEpoch = UUID()

    private let service: any ConnectionService
    private let vault: any CredentialVault
    private let clearDrafts: (String) throws -> Void
    private let now: () -> Date
    private let wait: (TimeInterval) async throws -> Void
    private var epoch = UUID()
    @ObservationIgnored private var candidate: Credential?
    private var cleanupID: String?
    private var foreground = true
    @ObservationIgnored private var operation: Task<Void, Never>?
    @ObservationIgnored private var polling: Task<Void, Never>?

    public init(service: any ConnectionService, vault: any CredentialVault,
                clearDrafts: @escaping (String) throws -> Void,
                now: @escaping () -> Date = Date.init,
                wait: @escaping (TimeInterval) async throws -> Void = { delay in
                    try await Task.sleep(for: .seconds(delay))
                }) {
        self.service = service
        self.vault = vault
        self.clearDrafts = clearDrafts
        self.now = now
        self.wait = wait
    }

    private func invalidate() {
        epoch = UUID()
        operation?.cancel()
        polling?.cancel()
        polling = nil
        isRefreshing = false
        verifying = false
    }

    public func restore() {
        invalidate()
        let key = epoch
        phase = .connecting
        do {
            let saved = try vault.read()
            // A retry can find a different Keychain owner. Never carry a
            // Computer selection or a callback scope across that boundary.
            if let credential, credential.account.id != saved?.account.id {
                discardAccountState()
            }
            try clearPendingDrafts()
            guard let saved else {
                phase = .signedOut
                return
            }
            credential = saved
            operation = Task { await connect(saved, key: key) }
        } catch {
            phase = .failure(.storage)
        }
    }

    public func signIn(open: @escaping (URL) async -> Bool) {
        invalidate()
        let key = epoch
        phase = .connecting
        localLogoutOnly = false
        browserFailed = false
        operation = Task {
            do {
                try await service.checkService()
                guard key == epoch else { return }
                let login = try await service.startLogin()
                guard key == epoch else { return }
                attempt = login
                phase = .waiting
                let opened = await open(login.url)
                guard key == epoch, attempt == login else { return }
                browserFailed = !opened
                if polling == nil { startPolling() }
            } catch {
                if key == epoch { phase = .failure(.service) }
            }
        }
    }

    public func reopen(open: @escaping (URL) async -> Bool) async {
        guard let attempt, phase == .waiting else { return }
        let opened = await open(attempt.url)
        if self.attempt == attempt { browserFailed = !opened }
    }

    private func startPolling() {
        polling?.cancel()
        guard foreground, let login = attempt, phase == .waiting else { return }
        let key = epoch
        polling = Task {
            var interval = login.interval
            do {
                while key == epoch, !Task.isCancelled {
                    let remaining = login.expiresAt.timeIntervalSince(now())
                    if remaining > 0 { try await wait(min(max(1, interval), remaining)) }
                    guard key == epoch, !Task.isCancelled else { return }
                    guard login.expiresAt > now() else {
                        attempt = nil
                        phase = .failure(.expired)
                        return
                    }
                    let response = try await service.pollLogin(id: login.id)
                    guard key == epoch else {
                        // Cancellation may race the server consuming a grant.
                        if case .authenticated(let issued) = response {
                            Task { [service] in try? await service.logout(issued) }
                        }
                        return
                    }
                    guard !Task.isCancelled else { return }
                    switch response {
                    case .pending(let next):
                        interval = next
                    case .expired, .denied:
                        attempt = nil
                        phase = .failure(response == .denied ? .denied : .expired)
                        return
                    case .authenticated(let issued):
                        attempt = nil
                        candidate = issued
                        phase = .connecting
                        await connect(issued, key: key)
                        return
                    }
                }
            } catch {
                guard key == epoch, !Task.isCancelled else { return }
                switch error as? ServiceError {
                case .unauthorized: attempt = nil; phase = .failure(.expired)
                case .forbidden: attempt = nil; phase = .failure(.denied)
                default: phase = .failure(.service)
                }
            }
        }
    }

    public func cancelLogin() {
        let pending = attempt
        if let candidate { Task { [service] in try? await service.logout(candidate) } }
        invalidate()
        attempt = nil
        candidate = nil
        phase = .signedOut
        if let pending { Task { [service] in try? await service.cancelLogin(id: pending.id) } }
    }

    public func retry(open: @escaping (URL) async -> Bool) {
        if phase == .failure(.cleanup) { clearAccount(); return }
        if let candidate {
            invalidate()
            phase = .connecting
            let key = epoch
            operation = Task { await connect(candidate, key: key) }
        } else if credential != nil || phase == .failure(.storage) {
            restore()
        } else if attempt != nil {
            phase = .waiting
            startPolling()
        } else {
            signIn(open: open)
        }
    }

    public func setForeground(_ active: Bool) {
        guard foreground != active else { return }
        foreground = active
        if !active {
            if phase == .waiting { polling?.cancel() }
        } else if phase == .waiting {
            startPolling()
        } else if let credential, phase == .home || phase == .directory {
            invalidate()
            verifying = true
            let key = epoch
            operation = Task { await connect(credential, key: key) }
        }
    }

    private func connect(_ saved: Credential, key: UUID) async {
        do {
            try await service.checkService()
            guard key == epoch else { return }
            let verified = try await service.verify(saved)
            guard key == epoch else { return }
            guard verified.account.id == saved.account.id else { expireSession(); return }
            if candidate != nil {
                do { try vault.save(verified) }
                catch { phase = .failure(.storage); return }
                candidate = nil
            }
            credential = verified
            await loadDirectory(verified, key: key)
        } catch {
            if key == epoch { handleFailure(error) }
        }
    }

    /// Service availability is independent of the verified account and selected Computer.
    func checkConnection() async throws {
        try await service.checkService()
    }

    public func refresh() {
        guard phase == .directory, let credential, !isRefreshing, !verifying else { return }
        invalidate()
        let key = epoch
        isRefreshing = true
        operation = Task { await loadDirectory(credential, key: key) }
    }

    private func loadDirectory(_ user: Credential, key: UUID) async {
        do {
            let list = try await service.computers(user)
            guard key == epoch else { return }
            computers = list
            directoryError = false
            isRefreshing = false
            verifying = false
            if let selected, let match = list.first(where: { $0.id == selected.id && $0.available }) {
                self.selected = match
                phase = .home
            } else {
                selected = nil
                phase = .directory
            }
        } catch {
            guard key == epoch else { return }
            handleFailure(error)
        }
    }

    private func handleFailure(_ error: Error) {
        let refreshInPlace = phase == .home && isRefreshing && !verifying
        isRefreshing = false
        verifying = false
        switch error as? ServiceError {
        case .unauthorized: expireSession()
        case .forbidden: phase = .failure(.access)
        default:
            if phase == .directory || refreshInPlace { directoryError = true }
            else { phase = .failure(.service) }
        }
    }

    public func select(_ computer: Computer) {
        guard phase == .directory, !isRefreshing, !verifying, !directoryError,
              computer.available, computers.contains(computer) else { return }
        selected = computer
        sessionEpoch = UUID()
        phase = .home
    }

    /// Refresh the switcher in place. Dismissing it must keep the current draft and navigation.
    public func refreshHosts() {
        guard phase == .home, let credential, !isRefreshing, !verifying else { return }
        invalidate()
        let key = epoch
        isRefreshing = true
        operation = Task { await loadDirectory(credential, key: key) }
    }

    public func switchHost(_ computer: Computer) {
        guard phase == .home, sessionReady, !isRefreshing, !directoryError,
              computer.available, computers.contains(computer), selected?.id != computer.id else { return }
        invalidate()
        selected = computer
        sessionEpoch = UUID()
    }

    public func showDirectory() {
        guard phase == .home else { return }
        invalidate()
        selected = nil
        sessionEpoch = UUID()
        phase = .directory
        refresh()
    }

    public func expireSession() {
        clearAccount(next: .failure(.invalidSession))
    }

    public func signOut() {
        let previous = credential ?? candidate
        clearAccount()
        let key = epoch
        guard let previous else { return }
        Task {
            do { try await service.logout(previous) }
            catch { if key == epoch { localLogoutOnly = true } }
        }
    }

    private func discardAccountState() {
        sessionEpoch = UUID()
        cleanupID = credential?.account.id ?? cleanupID
        selected = nil
        credential = nil
        candidate = nil
        computers = []
        attempt = nil
        directoryError = false
    }

    private func clearPendingDrafts() throws {
        if let cleanupID {
            try clearDrafts(cleanupID)
            self.cleanupID = nil
        }
    }

    private func clearAccount(next: Phase = .signedOut) {
        invalidate()
        discardAccountState()
        var failed = false
        do { try vault.clear() } catch { failed = true }
        do { try clearPendingDrafts() } catch { failed = true }
        phase = failed ? .failure(.cleanup) : next
    }
}
