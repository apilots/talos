import AccountFeature
import TalosModels
import Foundation
import Security

@MainActor
struct KeychainVault: CredentialVault {
    struct Failure: Error { let status: OSStatus }
    private let query: [String: Any]

    private let onChange: (Credential?) -> Void

    init(origin: URL, onChange: @escaping (Credential?) -> Void = { _ in }) {
        self.onChange = onChange
        query = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: origin.absoluteString,
            kSecAttrAccount as String: "talos.current-user",
            kSecAttrSynchronizable as String: false
        ]
    }

    func read() throws -> Credential? {
        var lookup = query
        lookup[kSecReturnData as String] = true
        lookup[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        let status = SecItemCopyMatching(lookup as CFDictionary, &result)
        if status == errSecItemNotFound { onChange(nil); return nil }
        guard status == errSecSuccess, let data = result as? Data else { throw Failure(status: status) }
        let credential = try JSONDecoder().decode(Credential.self, from: data)
        onChange(credential)
        return credential
    }

    func save(_ credential: Credential) throws {
        let values: [String: Any] = [
            kSecAttrAccessible as String: kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
            kSecValueData as String: try JSONEncoder().encode(credential)
        ]
        var status = SecItemUpdate(query as CFDictionary, values as CFDictionary)
        if status == errSecItemNotFound {
            status = SecItemAdd(query.merging(values) { _, value in value } as CFDictionary, nil)
        }
        guard status == errSecSuccess else { throw Failure(status: status) }
        onChange(credential)
    }

    func clear() throws {
        onChange(nil)
        let status = SecItemDelete(query as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw Failure(status: status) }
    }
}
