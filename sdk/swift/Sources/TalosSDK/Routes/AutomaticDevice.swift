import CryptoKit
import Foundation
import Network
import Security
import TalosModels

/// Reject stale bindings synchronously, including gateways re-created by an old view.
final class DeviceLogin: @unchecked Sendable {
    private struct Owner: Equatable {
        let account: String
        let digest: SHA256.Digest

        init(_ account: String, _ token: String) {
            self.account = account
            digest = SHA256.hash(data: Data(token.utf8))
        }
    }

    private let lock = NSLock()
    private var active: Owner?
    private var managed = false

    func replace(_ credential: Credential?) {
        lock.withLock {
            managed = true
            active = credential.map { Owner($0.account.id, $0.token) }
        }
    }

    func end(_ account: String, _ token: String) {
        lock.withLock {
            if active == Owner(account, token) { active = nil }
        }
    }

    func guardFor(_ credential: Credential) -> @Sendable () -> Bool {
        let owner = Owner(credential.account.id, credential.token)
        return { [self] in lock.withLock { !managed || active == owner } }
    }
}

/// A missing item is the only enrollment signal. Logout and revocation retain the key.
struct AutomaticDeviceKey: Sendable {
    let origin: URL
    let accountID: String

    func load() throws -> Curve25519.Signing.PrivateKey {
        guard origin.scheme == "https", let host = origin.host?.lowercased(), !accountID.isEmpty else {
            throw RouteError(.platformVerificationUnavailable)
        }
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: "talos.route.device.https://\(host):\(origin.port ?? 443)",
            kSecAttrAccount as String: accountID,
            kSecAttrSynchronizable as String: false,
            kSecUseDataProtectionKeychain as String: true
        ]
        func read() throws -> Curve25519.Signing.PrivateKey? {
            var lookup = query
            lookup[kSecReturnData as String] = true
            lookup[kSecMatchLimit as String] = kSecMatchLimitOne
            var result: CFTypeRef?
            let status = SecItemCopyMatching(lookup as CFDictionary, &result)
            if status == errSecItemNotFound { return nil }
            guard status == errSecSuccess, let data = result as? Data,
                  let key = try? Curve25519.Signing.PrivateKey(rawRepresentation: data) else {
                throw RouteError(.platformVerificationUnavailable)
            }
            return key
        }
        if let existing = try read() { return existing }
        let key = Curve25519.Signing.PrivateKey()
        var item = query
        item[kSecValueData as String] = key.rawRepresentation
        item[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        let status = SecItemAdd(item as CFDictionary, nil)
        if status == errSecDuplicateItem, let winner = try read() { return winner }
        guard status == errSecSuccess else { throw RouteError(.platformVerificationUnavailable) }
        return key
    }
}

/// Eligibility only. The OS enforces local-network access on the descriptor's HTTPS
/// request itself. No Bonjour browse, address scan or independent probe is needed.
final class DeviceNetwork: @unchecked Sendable {
    private let monitor = NWPathMonitor()
    private let lock = NSLock()
    private var revision: UInt64 = 0
    var generation: UInt64 { lock.withLock { revision } }

    init(managers: BoundRouteManagers) {
        monitor.pathUpdateHandler = { [weak self, weak managers] _ in
            guard let self else { return }
            let next = lock.withLock { self.revision &+= 1; return self.revision }
            managers?.networkChanged(next)
        }
        monitor.start(queue: DispatchQueue(label: "talos.routes.network"))
    }

    var permission: LocalNetworkPermissionState {
        let path = monitor.currentPath
        if path.unsatisfiedReason == .localNetworkDenied { return .denied }
        guard path.status == .satisfied,
              path.usesInterfaceType(.wifi) || path.usesInterfaceType(.wiredEthernet) else {
            return .verificationUnavailable
        }
        return .allowed
    }

    deinit { monitor.cancel() }
}
